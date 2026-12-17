use crate::forwarder::TcpConnector;
use crate::http_codec::HttpCodec;
use crate::net_utils::TcpDestination;
use crate::pipe::DuplexPipe;
use crate::tcp_forwarder::TcpForwarder;
use crate::tls_demultiplexer::Protocol;
use crate::{core, forwarder, http1_codec, http_codec, log_id, log_utils, pipe, tunnel};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use http::{header, Method, StatusCode};
use std::io;
use std::io::ErrorKind;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;

static ORIGINAL_PROTOCOL_HEADER: http::HeaderName =
    http::HeaderName::from_static("x-original-protocol");
const H3_BUFFERED_BODY_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Default)]
struct SessionManager {
    active_streams_num: AtomicUsize,
}

pub(crate) async fn listen(
    context: Arc<core::Context>,
    mut codec: Box<dyn HttpCodec>,
    sni: String,
    log_id: log_utils::IdChain<u64>,
) {
    let (mut shutdown_notification, _shutdown_completion) = {
        let shutdown = context.shutdown.lock().unwrap();
        (shutdown.notification_handler(), shutdown.completion_guard())
    };

    tokio::select! {
        x = shutdown_notification.wait() => {
            match x {
                Ok(_) => (),
                Err(e) => log_id!(debug, log_id, "Shutdown notification failure: {}", e),
            }
        },
        _ = listen_inner(context, codec.as_mut(), sni, &log_id) => (),
    }

    if let Err(e) = codec.graceful_shutdown().await {
        log_id!(debug, log_id, "Failed to shutdown HTTP session: {}", e);
    }
}

async fn listen_inner(
    context: Arc<core::Context>,
    codec: &mut dyn HttpCodec,
    sni: String,
    log_id: &log_utils::IdChain<u64>,
) {
    let manager = Arc::new(SessionManager::default());
    let timeout = context.settings.connection_establishment_timeout;
    loop {
        match tokio::time::timeout(timeout, codec.listen()).await {
            Ok(Ok(Some(x))) => {
                tokio::spawn({
                    let context = context.clone();
                    let manager = manager.clone();
                    let protocol = codec.protocol();
                    let sni = sni.clone();
                    let log_id = log_id.clone();
                    async move {
                        manager.active_streams_num.fetch_add(1, Ordering::AcqRel);
                        if let Err(e) = handle_stream(context, x, protocol, sni, &log_id).await {
                            log_id!(debug, log_id, "Request failed: {}", e);
                        }
                        manager.active_streams_num.fetch_sub(1, Ordering::AcqRel);
                    }
                });
            }
            Ok(Ok(None)) => {
                log_id!(trace, log_id, "Connection closed");
                break;
            }
            Ok(Err(ref e)) if e.kind() == ErrorKind::UnexpectedEof => {
                log_id!(trace, log_id, "Connection closed");
                break;
            }
            Ok(Err(e)) => {
                log_id!(debug, log_id, "Session error: {}", e);
                break;
            }
            Err(_elapsed) if manager.active_streams_num.load(Ordering::Acquire) > 0 => log_id!(
                trace,
                log_id,
                "Ignoring timeout due to there are some active streams"
            ),
            Err(_elapsed) => {
                log_id!(debug, log_id, "Closing due to timeout");
                if let Err(e) = codec.graceful_shutdown().await {
                    log_id!(debug, log_id, "Failed to shut down session: {}", e);
                }
                break;
            }
        }
    }
}

async fn handle_stream(
    context: Arc<core::Context>,
    stream: Box<dyn http_codec::Stream>,
    protocol: Protocol,
    sni: String,
    log_id: &log_utils::IdChain<u64>,
) -> io::Result<()> {
    let (request, mut respond) = stream.split();
    log_id!(trace, log_id, "Received request: {:?}", request.request());

    let settings = context.settings.reverse_proxy.as_ref().unwrap();
    let mut request_headers = request.clone_request();
    let original_version = request_headers.version;
    match protocol {
        Protocol::Http1 => (),
        Protocol::Http2 => {
            request_headers.version = http::Version::HTTP_11;
        }
        Protocol::Http3 => {
            request_headers.version = http::Version::HTTP_11;
            if settings.h3_backward_compatibility
                && request_headers.method == http::Method::GET
                && request_headers.uri.path() == "/"
            {
                request_headers.method = http::Method::CONNECT;
            }
        }
    }
    request_headers.headers.insert(
        &ORIGINAL_PROTOCOL_HEADER,
        http::HeaderValue::from_static(protocol.as_str()),
    );

    let idle = context.settings.tcp_connections_timeout;
    let Some(framing) = prepare_request(&mut request_headers, protocol, request.is_end_stream())
    else {
        return send_error(respond, original_version, StatusCode::BAD_REQUEST, idle).await;
    };
    let mut request = if request_headers.method == Method::CONNECT {
        request.finalize()
    } else {
        request.into_request_body()
    };
    let forwarder = Box::new(TcpForwarder::new_for_configured_destination(
        context.clone(),
    ));
    let (mut server_source, mut server_sink) = forwarder
        .connect(
            log_id.clone(),
            forwarder::TcpConnectionMeta {
                client_address: Ipv4Addr::UNSPECIFIED.into(),
                destination: TcpDestination::Address(settings.server_address),
                auth: None,
                tls_domain: sni,
                user_agent: None,
            },
        )
        .await
        .map_err(|e| match e {
            tunnel::ConnectionError::Io(e) => e,
            _ => io::Error::other(format!("{}", e)),
        })?;

    let encoded = http1_codec::encode_request(&request_headers);
    log_id!(
        trace,
        log_id,
        "Sending translated request: {:?}",
        request_headers
    );
    timeout(idle, server_sink.write_all(encoded)).await??;

    let result = {
        let response = read_response(
            &mut *server_source,
            &mut *respond,
            original_version,
            protocol,
            &request_headers.method,
            idle,
        );
        tokio::pin!(response);
        tokio::select! {
            result = &mut response => result,
            result = upload(&mut *request, &mut *server_sink, framing, idle) => {
                result?;
                timeout(idle, response).await?
            }
        }
    };
    let Some((mut response, chunk, is_chunked)) = result? else {
        return send_error(respond, original_version, StatusCode::BAD_GATEWAY, idle).await;
    };

    let tunnel = request_headers.method == Method::CONNECT && response.status.is_success();
    let upgrade = protocol == Protocol::Http1
        && response.status == StatusCode::SWITCHING_PROTOCOLS
        && request_headers.headers.contains_key(header::UPGRADE)
        && response.headers.contains_key(header::UPGRADE);
    if tunnel || upgrade {
        response.headers.remove(header::CONTENT_LENGTH);
        response.headers.remove(header::TRANSFER_ENCODING);
        let mut client_sink = send_headers(respond, response, false, idle).await?;
        client_sink.write_all(chunk).await?;
        return exchange(request, server_sink, server_source, client_sink, idle).await;
    }
    if response.status == StatusCode::SWITCHING_PROTOCOLS {
        return send_error(respond, original_version, StatusCode::BAD_GATEWAY, idle).await;
    }
    if http_codec::response_has_no_body(&request_headers.method, Some(response.status.as_u16())) {
        return send_headers(respond, response, true, idle).await.map(drop);
    }

    let content_length = response
        .headers
        .get(http::header::CONTENT_LENGTH)
        .and_then(|x| x.to_str().ok())
        .and_then(|x| x.parse::<usize>().ok());
    if content_length.is_some_and(|len| chunk.len() > len) {
        return send_error(respond, original_version, StatusCode::BAD_GATEWAY, idle).await;
    }
    // H3 streaming is fragile in practice; buffer reasonably small bodies to avoid truncation.
    if matches!(protocol, Protocol::Http3)
        && content_length.is_some_and(|x| x <= H3_BUFFERED_BODY_LIMIT)
    {
        let total = content_length.unwrap();
        let mut body = BytesMut::with_capacity(total);
        let chunk_len = chunk.len();
        body.put(chunk);

        let mut remaining = total.saturating_sub(chunk_len);
        while remaining > 0 {
            match server_source.read().await? {
                pipe::Data::Chunk(chunk) => {
                    server_source.consume(chunk.len())?;
                    let to_take = std::cmp::min(chunk.len(), remaining);
                    body.put(chunk.slice(..to_take));
                    remaining -= to_take;
                }
                pipe::Data::Eof => {
                    return Err(ErrorKind::UnexpectedEof.into());
                }
            }
        }

        let mut client_sink = send_headers(respond, response, false, idle).await?;
        client_sink.write_all(body.freeze()).await?;
        client_sink.eof()?;
        return Ok(());
    }

    if is_chunked && !matches!(protocol, Protocol::Http1) {
        async fn need_more(
            buffer: &mut BytesMut,
            server_source: &mut Box<dyn pipe::Source>,
            _log_id: &log_utils::IdChain<u64>,
        ) -> io::Result<bool> {
            match server_source.read().await? {
                pipe::Data::Chunk(chunk) => {
                    server_source.consume(chunk.len())?;
                    buffer.put(chunk);
                    Ok(false)
                }
                pipe::Data::Eof => Ok(true),
            }
        }

        // Decode chunked HTTP/1 body and stream raw bytes to the client.
        // For HTTP/2 and HTTP/3, buffer reasonably small responses so we can
        // set Content-Length and avoid relying on connection teardown signals.
        let buffer_for_length = !matches!(protocol, Protocol::Http1);
        let mut buffered_body = BytesMut::new();
        let mut respond_opt = Some(respond);
        let mut response_opt = Some(response);
        let mut client_sink: Option<Box<dyn pipe::Sink>> = None;
        async fn ensure_client_sink(
            response_opt: &mut Option<http_codec::ResponseHeaders>,
            respond_opt: &mut Option<Box<dyn http_codec::PendingRespond>>,
            client_sink: &mut Option<Box<dyn pipe::Sink>>,
            idle: Duration,
        ) -> io::Result<()> {
            if client_sink.is_some() {
                return Ok(());
            }
            let response = response_opt
                .take()
                .ok_or_else(|| io::Error::other("missing response"))?;
            let respond = respond_opt
                .take()
                .ok_or_else(|| io::Error::other("missing respond"))?;
            *client_sink = Some(send_headers(respond, response, false, idle).await?);
            Ok(())
        }

        let mut buffer = BytesMut::new();
        buffer.put(chunk);

        loop {
            // Ensure we have a full chunk size line.
            let line_end = loop {
                if let Some(pos) = buffer.windows(2).position(|w| w == b"\r\n").map(|p| p + 2) {
                    break pos;
                }
                let eof = need_more(&mut buffer, &mut server_source, log_id).await?;
                if eof {
                    return Err(ErrorKind::UnexpectedEof.into());
                }
            };

            let mut line = buffer.split_to(line_end);
            line.truncate(line.len().saturating_sub(2));
            let line = std::str::from_utf8(&line)
                .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
            let size_hex = line.split(';').next().unwrap_or_default().trim();
            let chunk_size = usize::from_str_radix(size_hex, 16)
                .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
            if chunk_size == 0 {
                // If there are no trailers, the stream ends with a single CRLF.
                if buffer.len() >= 2 && &buffer[..2] == b"\r\n" {
                    buffer.advance(2);
                } else {
                    // Consume trailers until CRLFCRLF or upstream EOF.
                    loop {
                        if buffer.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                        let eof = need_more(&mut buffer, &mut server_source, log_id).await?;
                        if eof {
                            break;
                        }
                    }
                }
                if buffer_for_length && client_sink.is_none() {
                    if let Some(resp) = response_opt.as_mut() {
                        resp.headers
                            .insert(http::header::CONTENT_LENGTH, buffered_body.len().into());
                    }
                    ensure_client_sink(&mut response_opt, &mut respond_opt, &mut client_sink, idle)
                        .await?;
                    if let Some(sink) = client_sink.as_mut() {
                        sink.write_all(buffered_body.split().freeze()).await?;
                    }
                }
                ensure_client_sink(&mut response_opt, &mut respond_opt, &mut client_sink, idle)
                    .await?;
                if let Some(sink) = client_sink.as_mut() {
                    sink.eof()?;
                }
                return Ok(());
            }

            // Ensure we have the full chunk plus its trailing CRLF.
            while buffer.len() < chunk_size + 2 {
                let eof = need_more(&mut buffer, &mut server_source, log_id).await?;
                if eof {
                    return Err(ErrorKind::UnexpectedEof.into());
                }
            }

            let data = buffer.split_to(chunk_size).freeze();
            let _ = buffer.split_to(2);

            if buffer_for_length && client_sink.is_none() {
                buffered_body.put(data.clone());
                if buffered_body.len() > H3_BUFFERED_BODY_LIMIT {
                    // Fall back to streaming without a known length.
                    ensure_client_sink(&mut response_opt, &mut respond_opt, &mut client_sink, idle)
                        .await?;
                    if let Some(sink) = client_sink.as_mut() {
                        sink.write_all(buffered_body.split().freeze()).await?;
                    }
                }
                continue;
            }

            ensure_client_sink(&mut response_opt, &mut respond_opt, &mut client_sink, idle).await?;
            if let Some(sink) = client_sink.as_mut() {
                sink.write_all(data).await?;
            }
        }
    }

    let chunk_len = chunk.len();
    let mut client_sink = send_headers(respond, response, false, idle).await?;
    client_sink.write_all(chunk).await?;

    if let Some(mut remaining) = content_length.and_then(|x| x.checked_sub(chunk_len)) {
        log_id!(
            debug,
            log_id,
            "Reverse proxy fixed-size body: remaining={} bytes after initial send",
            remaining
        );
        while remaining > 0 {
            match server_source.read().await? {
                pipe::Data::Chunk(chunk) => {
                    server_source.consume(chunk.len())?;
                    let to_send = std::cmp::min(chunk.len(), remaining);
                    client_sink.write_all(chunk.slice(..to_send)).await?;
                    remaining -= to_send;
                }
                pipe::Data::Eof => break,
            }
        }
        if let Err(e) = client_sink.eof() {
            log_id!(debug, log_id, "Failed to close client stream: {}", e);
        } else {
            log_id!(debug, log_id, "Reverse proxy client stream closed");
        }
        return Ok(());
    }

    let mut incoming = pipe::SimplexPipe::new(
        server_source,
        client_sink,
        |_, _| (),
        pipe::SimplexDirection::Incoming,
    );
    incoming.exchange((), idle).await.map_err(|e| e.io)?;
    Ok(())
}

async fn exchange(
    request: Box<dyn pipe::Source>,
    server_sink: Box<dyn pipe::Sink>,
    server_source: Box<dyn pipe::Source>,
    client_sink: Box<dyn pipe::Sink>,
    idle: Duration,
) -> io::Result<()> {
    let mut pipe = DuplexPipe::new(
        (pipe::SimplexDirection::Outgoing, request, server_sink),
        (pipe::SimplexDirection::Incoming, server_source, client_sink),
        |_, _| (),
    );

    match pipe.exchange(idle).await {
        Ok(()) => Ok(()),
        // HTTP/2 (and sometimes HTTP/3) can surface graceful stream closure
        // as UnexpectedEof once the response has already been delivered.
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => Ok(()),
        Err(e) => Err(e),
    }
}

async fn send_headers(
    respond: Box<dyn http_codec::PendingRespond>,
    response: http_codec::ResponseHeaders,
    eof: bool,
    idle: Duration,
) -> io::Result<Box<dyn pipe::Sink>> {
    let mut sink = respond.send_response(response, eof)?.into_pipe_sink();
    timeout(idle, sink.flush()).await??;
    Ok(sink)
}

async fn send_error(
    respond: Box<dyn http_codec::PendingRespond>,
    version: http::Version,
    status: StatusCode,
    idle: Duration,
) -> io::Result<()> {
    let response = http::Response::builder()
        .status(status)
        .header(header::CONTENT_LENGTH, "0")
        .version(version)
        .body(())
        .map_err(io::Error::other)?;
    let (parts, _) = response.into_parts();
    send_headers(respond, parts, true, idle).await.map(drop)
}

// HTTP/2 and HTTP/3 cannot carry residual transfer codings after dechunking.
fn supports_transfer_encoding(headers: &http::HeaderMap) -> bool {
    let mut codings = headers
        .get_all(header::TRANSFER_ENCODING)
        .iter()
        .flat_map(|v| v.as_bytes().split(|b| *b == b','))
        .map(<[u8]>::trim_ascii)
        .filter(|s| !s.is_empty());
    codings
        .next_back()
        .is_some_and(|s| s.eq_ignore_ascii_case(b"chunked"))
        && codings.next().is_none()
}

async fn read_response(
    source: &mut dyn pipe::Source,
    respond: &mut dyn http_codec::PendingRespond,
    original_version: http::Version,
    protocol: Protocol,
    method: &Method,
    idle: Duration,
) -> io::Result<Option<(http_codec::ResponseHeaders, Bytes, bool)>> {
    let mut buffer = BytesMut::new();
    loop {
        match http1_codec::decode_response(
            buffer,
            http1_codec::MAX_HEADERS_NUM,
            http1_codec::MAX_RAW_HEADERS_SIZE,
        )? {
            http1_codec::DecodeStatus::Partial(mut b) => match source.read().await? {
                pipe::Data::Chunk(chunk) => {
                    source.consume(chunk.len())?;
                    b.put(chunk);
                    buffer = b;
                }
                pipe::Data::Eof => return Ok(None),
            },
            http1_codec::DecodeStatus::Complete(mut h, tail) => {
                h.version = original_version; // restore the version in case it was not the same
                let mut is_chunked = false;
                if h.headers.contains_key(header::TRANSFER_ENCODING) {
                    h.headers.remove(header::CONTENT_LENGTH);
                    if protocol != Protocol::Http1
                        && !http_codec::response_has_no_body(method, Some(h.status.as_u16()))
                        && !(*method == Method::CONNECT && h.status.is_success())
                    {
                        if !supports_transfer_encoding(&h.headers) {
                            return Ok(None);
                        }
                        is_chunked = true;
                    }
                }
                if !matches!(protocol, Protocol::Http1) {
                    // Strip hop-by-hop headers that are invalid in HTTP/2 and HTTP/3.
                    h.headers.remove(http::header::CONNECTION);
                    h.headers.remove(http::header::TRANSFER_ENCODING);
                    h.headers.remove(http::header::UPGRADE);
                    h.headers.remove(http::header::TE);
                    h.headers.remove(http::header::TRAILER);
                    h.headers
                        .remove(http::HeaderName::from_static("keep-alive"));
                    h.headers
                        .remove(http::HeaderName::from_static("proxy-connection"));
                }

                if h.status.is_informational() && h.status != StatusCode::SWITCHING_PROTOCOLS {
                    respond.send_intermediate_response(h)?;
                    timeout(idle, respond.flush_intermediate_response()).await??;
                    buffer = tail;
                    continue;
                }
                return Ok(Some((h, tail.freeze(), is_chunked)));
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Framing {
    Empty,
    Length(u64),
    Chunked,
    Http1Transfer,
}

fn prepare_request(
    request: &mut http_codec::RequestHeaders,
    protocol: Protocol,
    ended: bool,
) -> Option<Framing> {
    let headers = &mut request.headers;
    let translated = protocol != Protocol::Http1;
    if let Some(value) = headers
        .get_all(header::TRANSFER_ENCODING)
        .iter()
        .next_back()
    {
        let chunked = value
            .to_str()
            .ok()?
            .rsplit(',')
            .next()?
            .trim()
            .eq_ignore_ascii_case("chunked");
        return (!translated
            && chunked
            && request.method != Method::CONNECT
            && !headers.contains_key(header::CONTENT_LENGTH))
        .then_some(Framing::Http1Transfer);
    }
    if translated {
        if let Some(authority) = request.uri.authority() {
            if headers.get_all(header::HOST).iter().any(|v| {
                !v.as_bytes()
                    .eq_ignore_ascii_case(authority.as_str().as_bytes())
            }) {
                return None;
            }
            headers.remove(header::HOST);
        }
        if [
            header::CONNECTION,
            header::UPGRADE,
            header::HeaderName::from_static("keep-alive"),
            header::HeaderName::from_static("proxy-connection"),
        ]
        .iter()
        .any(|name| headers.contains_key(name))
        {
            return None;
        }
        for te in headers.get_all(header::TE) {
            if !te.as_bytes().eq_ignore_ascii_case(b"trailers") {
                return None;
            }
        }
        headers.remove(header::TE);
        headers.remove(header::TRAILER);
    }

    let mut length = None;
    for value in headers.get_all(header::CONTENT_LENGTH) {
        for field in value.to_str().ok()?.split(',') {
            let field = field.trim_matches([' ', '\t']);
            if !field.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let n = field.parse::<u64>().ok()?;
            if length.is_some_and(|prev| prev != n) {
                return None;
            }
            length = Some(n);
        }
    }
    if request.method == Method::CONNECT {
        if length.is_some_and(|n| n != 0) {
            return None;
        }
        headers.remove(header::CONTENT_LENGTH);
        return Some(Framing::Empty);
    }
    if let Some(n) = length {
        if ended && n != 0 {
            return None;
        }
        headers.insert(header::CONTENT_LENGTH, n.into());
        return Some(Framing::Length(n));
    }
    if ended || !translated {
        return Some(Framing::Empty);
    }
    headers.insert(
        header::TRANSFER_ENCODING,
        http::HeaderValue::from_static("chunked"),
    );
    Some(Framing::Chunked)
}

async fn upload(
    source: &mut dyn pipe::Source,
    sink: &mut dyn pipe::Sink,
    mut framing: Framing,
    idle: Duration,
) -> io::Result<()> {
    if framing == Framing::Http1Transfer {
        return forward_http1_chunks(source, sink, idle).await;
    }
    if framing == Framing::Empty {
        return Ok(());
    }
    loop {
        match timeout(idle, source.read()).await?? {
            pipe::Data::Chunk(bytes) => {
                let size = bytes.len();
                if size == 0 {
                    continue;
                }
                timeout(idle, async {
                    match &mut framing {
                        Framing::Length(left) => {
                            *left = left
                                .checked_sub(size as u64)
                                .ok_or(ErrorKind::InvalidData)?;
                            sink.write_all(bytes).await
                        }
                        Framing::Chunked => {
                            sink.write_all(Bytes::from(format!("{size:x}\r\n"))).await?;
                            sink.write_all(bytes).await?;
                            sink.write_all(Bytes::from_static(b"\r\n")).await
                        }
                        _ => unreachable!(),
                    }
                })
                .await??;
                source.consume(size)?;
            }
            pipe::Data::Eof => {
                return match framing {
                    Framing::Chunked => {
                        timeout(idle, sink.write_all(Bytes::from_static(b"0\r\n\r\n"))).await?
                    }
                    Framing::Length(0) => Ok(()),
                    _ => Err(ErrorKind::InvalidData.into()),
                }
            }
        }
    }
}

async fn forward_http1_chunks(
    source: &mut dyn pipe::Source,
    sink: &mut dyn pipe::Sink,
    idle: Duration,
) -> io::Result<()> {
    let mut buffer = BytesMut::new();
    let mut remaining = 0;
    let mut trailers = false;
    let mut suffix = false;
    loop {
        if remaining > 0 && !buffer.is_empty() {
            let n = remaining.min(buffer.len() as u64) as usize;
            timeout(idle, sink.write_all(buffer.split_to(n).freeze())).await??;
            remaining -= n as u64;
            suffix = remaining == 0;
            continue;
        }
        if suffix && buffer.len() >= 2 {
            if &buffer[..2] != b"\r\n" {
                return Err(ErrorKind::InvalidData.into());
            }
            timeout(idle, sink.write_all(buffer.split_to(2).freeze())).await??;
            suffix = false;
            continue;
        }
        if trailers {
            let mut headers = [httparse::EMPTY_HEADER; http1_codec::MAX_HEADERS_NUM];
            if let httparse::Status::Complete((len, _)) =
                httparse::parse_headers(&buffer, &mut headers)
                    .map_err(|_| ErrorKind::InvalidData)?
            {
                return timeout(idle, sink.write_all(buffer.split_to(len).freeze())).await?;
            }
        } else if remaining == 0 && !suffix {
            if let httparse::Status::Complete((len, size)) =
                httparse::parse_chunk_size(&buffer).map_err(|_| ErrorKind::InvalidData)?
            {
                timeout(idle, sink.write_all(buffer.split_to(len).freeze())).await??;
                remaining = size;
                trailers = size == 0;
                continue;
            }
        }
        if buffer.len() >= http1_codec::MAX_RAW_HEADERS_SIZE {
            return Err(ErrorKind::InvalidData.into());
        }
        let pipe::Data::Chunk(bytes) = timeout(idle, source.read()).await?? else {
            return Err(ErrorKind::UnexpectedEof.into());
        };
        source.consume(bytes.len())?;
        buffer.put(bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::collections::VecDeque;

    #[test]
    fn checks_all_transfer_codings() {
        for (fields, supported) in [
            (vec!["ChUnKeD"], true),
            (vec![",", " chunked , "], true),
            (vec!["gzip, chunked"], false),
            (vec!["gzip", "chunked"], false),
            (vec!["chunked", "gzip"], false),
            (vec!["chunked, chunked"], false),
            (vec!["x-chunked"], false),
            (vec![""], false),
        ] {
            let mut headers = http::HeaderMap::new();
            for value in fields {
                headers.append(header::TRANSFER_ENCODING, value.parse().unwrap());
            }
            assert_eq!(
                supports_transfer_encoding(&headers),
                supported,
                "{headers:?}"
            );
        }
    }

    #[test]
    fn normalizes_framing() {
        for protocol in [Protocol::Http2, Protocol::Http3] {
            let mut request = http::Request::get("https://example.test/")
                .header("host", "example.test")
                .header("te", "trailers")
                .body(())
                .unwrap()
                .into_parts()
                .0;
            assert_eq!(
                prepare_request(&mut request, protocol, true),
                Some(Framing::Empty)
            );
            assert!(request.headers.is_empty());
            assert_eq!(
                prepare_request(&mut request, protocol, false),
                Some(Framing::Chunked)
            );
            assert_eq!(request.headers[header::TRANSFER_ENCODING], "chunked");
            request.headers.clear();
            request
                .headers
                .append(header::CONTENT_LENGTH, "03, 3".parse().unwrap());
            request
                .headers
                .append(header::CONTENT_LENGTH, "3".parse().unwrap());
            assert_eq!(
                prepare_request(&mut request, protocol, false),
                Some(Framing::Length(3))
            );
            assert_eq!(request.headers.len(), 1);
            assert_eq!(request.headers[header::CONTENT_LENGTH], "3");
            assert_eq!(prepare_request(&mut request, protocol, true), None);
        }
    }

    #[test]
    fn rejects_invalid_framing() {
        for protocol in [Protocol::Http1, Protocol::Http2, Protocol::Http3] {
            for length in ["", "+1", "-1", "3,4", "18446744073709551616"] {
                let mut request = http::Request::post("/")
                    .header("content-length", length)
                    .body(())
                    .unwrap()
                    .into_parts()
                    .0;
                assert_eq!(prepare_request(&mut request, protocol, false), None);
            }
            let mut request = http::Request::post("/")
                .header("transfer-encoding", "chunked")
                .header("content-length", "1")
                .body(())
                .unwrap()
                .into_parts()
                .0;
            assert_eq!(prepare_request(&mut request, protocol, false), None);
            request.headers.remove(header::CONTENT_LENGTH);
            assert_eq!(
                prepare_request(&mut request, protocol, false),
                (protocol == Protocol::Http1).then_some(Framing::Http1Transfer)
            );
        }
    }

    #[test]
    fn connect_has_no_http_body() {
        for target in ["example.test:443", "https://example.test/"] {
            let mut request = http::Request::connect(target)
                .body(())
                .unwrap()
                .into_parts()
                .0;
            assert_eq!(
                prepare_request(&mut request, Protocol::Http3, false),
                Some(Framing::Empty)
            );
            let wire = http1_codec::encode_request(&request);
            let path = if target.starts_with("https") {
                "/"
            } else {
                target
            };
            assert!(wire.starts_with(format!("CONNECT {path} HTTP/1.1\r\n").as_bytes()));
            assert!(request.headers.is_empty());
        }
    }

    struct Source(VecDeque<Bytes>);
    #[async_trait]
    impl pipe::Source for Source {
        fn id(&self) -> log_utils::IdChain<u64> {
            log_utils::IdChain::empty()
        }
        async fn read(&mut self) -> io::Result<pipe::Data> {
            Ok(self
                .0
                .pop_front()
                .map_or(pipe::Data::Eof, pipe::Data::Chunk))
        }
        fn consume(&mut self, _: usize) -> io::Result<()> {
            Ok(())
        }
    }
    struct Sink(BytesMut);
    #[async_trait]
    impl pipe::Sink for Sink {
        fn id(&self) -> log_utils::IdChain<u64> {
            log_utils::IdChain::empty()
        }
        fn write(&mut self, bytes: Bytes) -> io::Result<Bytes> {
            self.0.put(bytes);
            Ok(Bytes::new())
        }
        fn eof(&mut self) -> io::Result<()> {
            unreachable!()
        }
        async fn wait_writable(&mut self) -> io::Result<()> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn enforces_upload_boundaries() {
        for (framing, input, expected, success) in [
            (Framing::Length(3), "abc", "abc", true),
            (Framing::Length(4), "abc", "abc", false),
            (Framing::Length(2), "abc", "ab", false),
            (Framing::Empty, "abc", "", true),
            (
                Framing::Chunked,
                "ab",
                "1\r\na\r\n1\r\nb\r\n0\r\n\r\n",
                true,
            ),
            (
                Framing::Http1Transfer,
                "2\r\nab\r\n0\r\n\r\nextra",
                "2\r\nab\r\n0\r\n\r\n",
                true,
            ),
            (Framing::Http1Transfer, "2\r\nab", "2\r\nab", false),
        ] {
            let mut source = Source(
                input
                    .as_bytes()
                    .chunks(1)
                    .map(Bytes::copy_from_slice)
                    .collect(),
            );
            let mut sink = Sink(BytesMut::new());
            let result = upload(&mut source, &mut sink, framing, Duration::from_secs(1)).await;
            assert_eq!(result.is_ok(), success, "{framing:?} {result:?}");
            assert_eq!(sink.0, expected);
        }
    }
}
