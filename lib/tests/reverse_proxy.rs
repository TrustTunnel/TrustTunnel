use bytes::Bytes;
use futures::stream;
use http::{Request, Response};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, StreamBody};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use log::info;
use once_cell::sync::Lazy;
use ring::digest::{digest, SHA256};
use std::convert::Infallible;
use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::net::TcpListener;
use trusttunnel::net_utils;
use trusttunnel::rules::{Rule, RuleAction, RulesConfig, RulesEngine};
use trusttunnel::settings::{
    Http1Settings, Http2Settings, ListenProtocolSettings, QuicSettings, ReverseProxySettings,
    Settings, TlsHostInfo, TlsHostsSettings,
};

#[allow(dead_code)]
mod common;

// Use a larger body to catch partial responses without flooding logs.
static RESPONSE_BODY: Lazy<Bytes> = Lazy::new(|| Bytes::from(vec![b'x'; 1024 * 1024]));

macro_rules! reverse_proxy_tests {
    ($($name:ident: $client_fn:expr,)*) => {
    $(
        #[tokio::test]
        async fn $name() {
            common::set_up_logger();
            let endpoint_address = common::make_endpoint_address();
            let (proxy_address, proxy_task) = run_proxy();

            let client_task = async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let (response, body) = $client_fn(&endpoint_address).await;
                assert_eq!(response.status, http::StatusCode::OK);
                assert_body_matches(&body);
            };
            let endpoint_task = run_endpoint(&endpoint_address, &proxy_address, true, None);

            // Pin tasks so they can be polled across multiple select! invocations
            // without being dropped (dropping run_endpoint mid-transfer would tear
            // down the QuicMultiplexer and abort in-flight H3 streams).
            tokio::pin!(client_task);
            tokio::pin!(proxy_task);
            tokio::pin!(endpoint_task);

            tokio::select! {
                _ = &mut endpoint_task => unreachable!(),
                _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Timed out"),
                // Wait for client_task first; if proxy_task completes, continue waiting for client
                _ = &mut client_task => (),
                _ = &mut proxy_task => {
                    // Proxy completed (expected after handling request); keep endpoint
                    // alive while we wait for the client to finish draining the response.
                    tokio::select! {
                        _ = client_task => (),
                        _ = &mut endpoint_task => unreachable!(),
                        _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("Client timed out after proxy completed"),
                    }
                },
            }
        }
    )*
    }
}

reverse_proxy_tests! {
    sni_h1: sni_h1_client,
    sni_h3: sni_h3_client,
    path_h1: path_h1_client,
    path_h2: path_h2_client,
    path_h3: path_h3_client,
}

#[tokio::test]
async fn sni_h1_with_deny_all_rules() {
    common::set_up_logger();
    let endpoint_address = common::make_endpoint_address();
    let (proxy_address, proxy_task) = run_proxy();

    let client_task = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let (response, body) = sni_h1_client(&endpoint_address).await;
        assert_eq!(response.status, http::StatusCode::OK);
        assert_body_matches(&body);

        let result = tokio::time::timeout(
            Duration::from_secs(3),
            common::try_establish_tls_connection(common::MAIN_DOMAIN_NAME, &endpoint_address, None),
        )
        .await;
        if let Ok(Ok(_)) = result {
            panic!("Main host handshake unexpectedly completed");
        }
    };
    let endpoint_task = run_endpoint(
        &endpoint_address,
        &proxy_address,
        true,
        Some(deny_all_rules_engine()),
    );

    tokio::pin!(client_task);
    tokio::pin!(proxy_task);
    tokio::pin!(endpoint_task);

    tokio::select! {
        _ = &mut endpoint_task => unreachable!(),
        _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Timed out"),
        _ = &mut client_task => (),
        _ = &mut proxy_task => {
            tokio::select! {
                _ = client_task => (),
                _ = &mut endpoint_task => unreachable!(),
                _ = tokio::time::sleep(Duration::from_secs(5)) => {
                    panic!("Client timed out after proxy completed")
                }
            }
        },
    }
}

fn deny_all_rules_engine() -> RulesEngine {
    RulesEngine::from_config(RulesConfig {
        rule: vec![Rule {
            cidr: None,
            client_random_prefix: None,
            client_random_auth_key: None,
            action: RuleAction::Deny,
        }],
    })
}

#[tokio::test]
async fn path_h2_chunked() {
    common::set_up_logger();
    let endpoint_address = common::make_endpoint_address();
    let (proxy_address, proxy_task) = run_proxy_chunked();

    let client_task = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let (response, body) = path_h2_client(&endpoint_address).await;
        assert_eq!(response.status, http::StatusCode::OK);
        assert_body_matches(&body);
    };
    let endpoint_task = run_endpoint(&endpoint_address, &proxy_address, true, None);

    tokio::pin!(client_task);
    tokio::pin!(proxy_task);
    tokio::pin!(endpoint_task);

    tokio::select! {
        _ = &mut endpoint_task => unreachable!(),
        _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Timed out"),
        _ = &mut client_task => (),
        _ = &mut proxy_task => {
            tokio::select! {
                _ = client_task => (),
                _ = &mut endpoint_task => unreachable!(),
                _ = tokio::time::sleep(Duration::from_secs(5)) => {
                    panic!("Client timed out after proxy completed")
                }
            }
        },
    }
}

#[tokio::test]
async fn path_h3_chunked() {
    common::set_up_logger();
    let endpoint_address = common::make_endpoint_address();
    let (proxy_address, proxy_task) = run_proxy_chunked();

    let client_task = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let (response, body) = path_h3_client(&endpoint_address).await;
        assert_eq!(response.status, http::StatusCode::OK);
        assert_body_matches(&body);
    };
    let endpoint_task = run_endpoint(&endpoint_address, &proxy_address, true, None);

    tokio::pin!(client_task);
    tokio::pin!(proxy_task);
    tokio::pin!(endpoint_task);

    tokio::select! {
        _ = &mut endpoint_task => unreachable!(),
        _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Timed out"),
        _ = &mut client_task => (),
        _ = &mut proxy_task => {
            tokio::select! {
                _ = client_task => (),
                _ = &mut endpoint_task => unreachable!(),
                _ = tokio::time::sleep(Duration::from_secs(5)) => {
                    panic!("Client timed out after proxy completed")
                }
            }
        },
    }
}

// The reverse proxy server address comes from the endpoint configuration, so it must be
// reachable even if it belongs to a private network and client connections to private
// networks are forbidden.
#[tokio::test]
async fn path_h1_private_network_disallowed() {
    common::set_up_logger();
    let endpoint_address = common::make_endpoint_address();
    let (proxy_address, proxy_task) = run_proxy();

    let client_task = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let (response, body) = path_h1_client(&endpoint_address).await;
        assert_eq!(response.status, http::StatusCode::OK);
        assert_body_matches(&body);
    };
    let endpoint_task = run_endpoint(&endpoint_address, &proxy_address, false, None);

    tokio::pin!(client_task);
    tokio::pin!(proxy_task);
    tokio::pin!(endpoint_task);

    tokio::select! {
        _ = &mut endpoint_task => unreachable!(),
        _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Timed out"),
        _ = &mut client_task => (),
        _ = &mut proxy_task => {
            tokio::select! {
                _ = client_task => (),
                _ = &mut endpoint_task => unreachable!(),
                _ = tokio::time::sleep(Duration::from_secs(5)) => {
                    panic!("Client timed out after proxy completed")
                }
            }
        },
    }
}

fn assert_body_matches(body: &Bytes) {
    assert_eq!(body.len(), RESPONSE_BODY.len(), "response length mismatch");
    let expected_hash = digest(&SHA256, RESPONSE_BODY.as_ref());
    let actual_hash = digest(&SHA256, body.as_ref());
    assert_eq!(
        actual_hash.as_ref(),
        expected_hash.as_ref(),
        "response hash mismatch"
    );
}

async fn sni_h1_client(endpoint_address: &SocketAddr) -> (http::response::Parts, Bytes) {
    let stream = common::establish_tls_connection(
        &format!("hello.{}", common::MAIN_DOMAIN_NAME),
        endpoint_address,
        None,
    )
    .await;

    common::do_get_request(
        stream,
        http::Version::HTTP_11,
        &format!(
            "https://hello.{}:{}",
            common::MAIN_DOMAIN_NAME,
            endpoint_address.port()
        ),
        &[],
    )
    .await
}

async fn sni_h3_client(endpoint_address: &SocketAddr) -> (http::response::Parts, Bytes) {
    let mut conn = common::Http3Session::connect(
        endpoint_address,
        &format!("hello.{}", common::MAIN_DOMAIN_NAME),
        None,
    )
    .await;

    conn.exchange(
        Request::get(format!(
            "https://hello.{}:{}",
            common::MAIN_DOMAIN_NAME,
            endpoint_address.port()
        ))
        .body(common::EmptyBody::new())
        .unwrap(),
    )
    .await
}

async fn path_h1_client(endpoint_address: &SocketAddr) -> (http::response::Parts, Bytes) {
    let stream =
        common::establish_tls_connection(common::MAIN_DOMAIN_NAME, endpoint_address, None).await;

    common::do_get_request(
        stream,
        http::Version::HTTP_11,
        &format!(
            "https://{}:{}/hello/haha",
            common::MAIN_DOMAIN_NAME,
            endpoint_address.port()
        ),
        &[(http::header::UPGRADE.as_str(), "1")],
    )
    .await
}

async fn path_h2_client(endpoint_address: &SocketAddr) -> (http::response::Parts, Bytes) {
    let stream = common::establish_tls_connection(
        common::MAIN_DOMAIN_NAME,
        endpoint_address,
        Some(net_utils::HTTP2_ALPN.as_bytes()),
    )
    .await;

    common::do_get_request(
        stream,
        http::Version::HTTP_2,
        &format!(
            "https://{}:{}/hello/haha",
            common::MAIN_DOMAIN_NAME,
            endpoint_address.port()
        ),
        &[],
    )
    .await
}

async fn path_h3_client(endpoint_address: &SocketAddr) -> (http::response::Parts, Bytes) {
    let mut conn =
        common::Http3Session::connect(endpoint_address, common::MAIN_DOMAIN_NAME, None).await;

    conn.exchange(
        Request::get(format!(
            "https://{}:{}/hello/haha",
            common::MAIN_DOMAIN_NAME,
            endpoint_address.port()
        ))
        .body(common::EmptyBody::new())
        .unwrap(),
    )
    .await
}

async fn run_endpoint(
    endpoint_address: &SocketAddr,
    proxy_address: &SocketAddr,
    allow_private_network_connections: bool,
    rules_engine: Option<RulesEngine>,
) {
    run_endpoint_with_compatibility(
        endpoint_address,
        proxy_address,
        allow_private_network_connections,
        rules_engine,
        false,
    )
    .await;
}

async fn run_endpoint_with_compatibility(
    endpoint_address: &SocketAddr,
    proxy_address: &SocketAddr,
    allow_private_network_connections: bool,
    rules_engine: Option<RulesEngine>,
    compatibility: bool,
) {
    let mut builder = Settings::builder()
        .listen_address(endpoint_address)
        .unwrap()
        .listen_protocols(ListenProtocolSettings {
            http1: Some(Http1Settings::builder().build()),
            http2: Some(Http2Settings::builder().build()),
            quic: Some(QuicSettings::builder().build()),
        })
        .reverse_proxy(
            ReverseProxySettings::builder()
                .server_address(proxy_address)
                .unwrap()
                .h3_backward_compatibility(compatibility)
                .path_mask("/hello".to_string())
                .build()
                .unwrap(),
        )
        .allow_private_network_connections(allow_private_network_connections);
    if let Some(rules_engine) = rules_engine {
        builder = builder.rules_engine(rules_engine);
    }
    let settings = builder.build().unwrap();

    let cert_key_file = common::make_cert_key_file();
    let cert_key_path = cert_key_file.path.to_str().unwrap();
    let hosts_settings = TlsHostsSettings::builder()
        .main_hosts(vec![TlsHostInfo {
            hostname: common::MAIN_DOMAIN_NAME.to_string(),
            cert_chain_path: cert_key_path.to_string(),
            private_key_path: cert_key_path.to_string(),
            allowed_sni: vec![],
        }])
        .reverse_proxy_hosts(vec![TlsHostInfo {
            hostname: format!("hello.{}", common::MAIN_DOMAIN_NAME),
            cert_chain_path: cert_key_path.to_string(),
            private_key_path: cert_key_path.to_string(),
            allowed_sni: vec![],
        }])
        .build()
        .unwrap();

    common::run_endpoint_with_settings(settings, hosts_settings).await;
}

fn run_proxy() -> (SocketAddr, impl Future<Output = ()>) {
    let server = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let _ = server.set_nonblocking(true);
    let server_addr = server.local_addr().unwrap();
    (server_addr, async move {
        let (socket, peer) = TcpListener::from_std(server)
            .unwrap()
            .accept()
            .await
            .unwrap();
        info!("New connection from {}", peer);
        hyper::server::conn::http1::Builder::new()
            .serve_connection(
                TokioIo::new(socket),
                hyper::service::service_fn(request_handler),
            )
            .await
            .unwrap();
    })
}

fn run_proxy_chunked() -> (SocketAddr, impl Future<Output = ()>) {
    let server = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let _ = server.set_nonblocking(true);
    let server_addr = server.local_addr().unwrap();
    (server_addr, async move {
        let (socket, peer) = TcpListener::from_std(server)
            .unwrap()
            .accept()
            .await
            .unwrap();
        info!("New connection from {}", peer);
        hyper::server::conn::http1::Builder::new()
            .serve_connection(
                TokioIo::new(socket),
                hyper::service::service_fn(request_handler_chunked),
            )
            .await
            .unwrap();
    })
}

fn box_body<B>(body: B) -> BoxBody<Bytes, Infallible>
where
    B: http_body::Body<Data = Bytes, Error = Infallible> + Send + Sync + 'static,
{
    body.boxed()
}

async fn request_handler(
    request: Request<Incoming>,
) -> Result<Response<BoxBody<Bytes, Infallible>>, hyper::Error> {
    info!("Received request: {:?}", request);
    Ok(Response::builder()
        .body(box_body(http_body_util::Full::from(RESPONSE_BODY.clone())))
        .unwrap())
}

async fn request_handler_chunked(
    request: Request<Incoming>,
) -> Result<Response<BoxBody<Bytes, Infallible>>, hyper::Error> {
    info!("Received request: {:?}", request);
    let chunk_size = 16 * 1024;
    let chunks = RESPONSE_BODY
        .chunks(chunk_size)
        .map(|c| Ok::<_, Infallible>(http_body::Frame::data(Bytes::copy_from_slice(c))))
        .collect::<Vec<_>>();

    Ok(Response::builder()
        .body(box_body(StreamBody::new(stream::iter(chunks))))
        .unwrap())
}

async fn check_upload(version: http::Version, known_length: bool) {
    let endpoint = common::make_endpoint_address();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let backend = async {
        let (socket, _) = listener.accept().await.unwrap();
        let service = hyper::service::service_fn(|request: Request<Incoming>| async move {
            let headers = request.headers();
            if known_length {
                assert_eq!(headers["content-length"], "11");
                assert!(!headers.contains_key("transfer-encoding"));
            } else {
                assert_eq!(headers["transfer-encoding"], "chunked");
                assert!(!headers.contains_key("content-length"));
            }
            let body = request.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(body, "hello world");
            Ok::<_, Infallible>(Response::new(http_body_util::Full::new(body)))
        });
        hyper::server::conn::http1::Builder::new()
            .serve_connection(TokioIo::new(socket), service)
            .await
            .unwrap();
    };
    let client = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut request = Request::post(format!(
            "https://{}:{}/hello/upload",
            common::MAIN_DOMAIN_NAME,
            endpoint.port()
        ));
        if known_length {
            request = request.header("content-length", "11");
        }
        let frames = ["hello ", "world"]
            .map(|s| Ok::<_, Infallible>(http_body::Frame::data(Bytes::from_static(s.as_bytes()))));
        let request = request.body(StreamBody::new(stream::iter(frames))).unwrap();
        if version == http::Version::HTTP_3 {
            let mut conn =
                common::Http3Session::connect(&endpoint, common::MAIN_DOMAIN_NAME, None).await;
            conn.send_request(request).await;
            conn.send(stream::empty::<Bytes>()).await;
            assert_eq!(conn.recv_response().await.status, http::StatusCode::OK);
            let mut buf = [0; 32];
            let n = conn.recv(&mut buf).await;
            assert_eq!(&buf[..n], b"hello world");
        } else {
            let stream = common::establish_tls_connection(
                common::MAIN_DOMAIN_NAME,
                &endpoint,
                Some(net_utils::HTTP2_ALPN.as_bytes()),
            )
            .await;
            let (mut sender, conn) = hyper::client::conn::http2::handshake(
                hyper_util::rt::TokioExecutor::new(),
                TokioIo::new(stream),
            )
            .await
            .unwrap();
            tokio::spawn(conn);
            let response = sender.send_request(request).await.unwrap();
            assert_eq!(
                response.into_body().collect().await.unwrap().to_bytes(),
                "hello world"
            );
        }
    };
    tokio::select! {
        _ = run_endpoint(&endpoint, &address, true, None) => unreachable!(),
        _ = async { tokio::join!(backend, client); } => (),
        _ = tokio::time::sleep(Duration::from_secs(8)) => panic!("upload timed out"),
    }
}

#[tokio::test]
async fn h2_upload() {
    for known in [true, false] {
        check_upload(http::Version::HTTP_2, known).await;
    }
}

#[tokio::test]
async fn h3_upload() {
    for known in [true, false] {
        check_upload(http::Version::HTTP_3, known).await;
    }
}

#[tokio::test]
async fn h3_early_response_and_legacy_tunnel() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for tunnel in [false, true] {
        let endpoint = common::make_endpoint_address();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let backend = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                headers.push(socket.read_u8().await.unwrap());
            }
            let headers = String::from_utf8(headers).unwrap();
            if tunnel {
                assert!(headers.starts_with("CONNECT / HTTP/1.1"));
                assert!(!headers.contains("transfer-encoding"));
                socket.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
                let mut buf = [0; 4];
                socket.read_exact(&mut buf).await.unwrap();
                assert_eq!(&buf, b"ping");
                socket.write_all(b"pong").await.unwrap();
            } else {
                assert!(headers.contains("transfer-encoding: chunked"));
                socket
                    .write_all(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n")
                    .await
                    .unwrap();
                let mut buf = Vec::new();
                socket.read_to_end(&mut buf).await.unwrap();
                assert!(buf.is_empty());
            }
        };
        let client = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let name = format!("hello.{}", common::MAIN_DOMAIN_NAME);
            let mut conn = common::Http3Session::connect(&endpoint, &name, None).await;
            let url = format!("https://{name}:{}/", endpoint.port());
            let request = if tunnel {
                Request::get(url)
            } else {
                Request::post(url).header("expect", "100-continue")
            };
            conn.send_request(request.body(common::EmptyBody::new()).unwrap())
                .await;
            if tunnel {
                assert_eq!(
                    conn.recv_response_with_method(&http::Method::CONNECT)
                        .await
                        .status,
                    http::StatusCode::OK
                );
                conn.send(stream::iter([Bytes::from_static(b"ping")])).await;
                let mut buf = [0; 4];
                assert_eq!(conn.recv(&mut buf).await, 4);
                assert_eq!(&buf, b"pong");
            } else {
                assert_eq!(
                    conn.recv_response().await.status,
                    http::StatusCode::CONTINUE
                );
                assert_eq!(
                    conn.recv_response().await.status,
                    http::StatusCode::NO_CONTENT
                );
            }
        };
        tokio::select! {
            _ = run_endpoint_with_compatibility(&endpoint, &address, true, None, tunnel) => unreachable!(),
            _ = async { tokio::join!(backend, client); } => (),
            _ = tokio::time::sleep(Duration::from_secs(8)) => panic!("timed out, tunnel={tunnel}"),
        }
    }
}

#[tokio::test]
async fn cancelled_upload_does_not_finish_chunked_body() {
    use tokio::io::AsyncReadExt;
    for version in [http::Version::HTTP_2, http::Version::HTTP_3] {
        let endpoint = common::make_endpoint_address();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let sent = tokio::sync::Notify::new();
        let backend = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            while !buf.ends_with(b"\r\n\r\n3\r\nabc\r\n") {
                buf.push(socket.read_u8().await.unwrap());
            }
            sent.notify_one();
            buf.clear();
            socket.read_to_end(&mut buf).await.unwrap();
            assert!(buf.is_empty(), "{version:?} {buf:?}");
        };
        let client = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let request = Request::post(format!(
                "https://{}:{}/hello/upload",
                common::MAIN_DOMAIN_NAME,
                endpoint.port()
            ));
            let data = Bytes::from_static(b"abc");
            if version == http::Version::HTTP_3 {
                let mut conn =
                    common::Http3Session::connect(&endpoint, common::MAIN_DOMAIN_NAME, None).await;
                conn.send_request(request.body(http_body_util::Full::new(data)).unwrap())
                    .await;
                sent.notified().await;
                conn.reset_upload();
                std::future::pending::<()>().await;
            } else {
                let stream = common::establish_tls_connection(
                    common::MAIN_DOMAIN_NAME,
                    &endpoint,
                    Some(net_utils::HTTP2_ALPN.as_bytes()),
                )
                .await;
                let (mut sender, conn) = h2::client::handshake(stream).await.unwrap();
                tokio::spawn(conn);
                let (_response, mut upload) = sender
                    .send_request(request.body(()).unwrap(), false)
                    .unwrap();
                upload.send_data(data, false).unwrap();
                sent.notified().await;
                upload.send_reset(h2::Reason::NO_ERROR);
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            _ = run_endpoint(&endpoint, &address, true, None) => unreachable!(),
            _ = client => unreachable!(),
            _ = backend => (),
            _ = tokio::time::sleep(Duration::from_secs(8)) => panic!("cancel timed out for {version:?}"),
        }
    }
}

async fn with_backend_response<F: Future<Output = ()>>(
    response: &str,
    client: impl FnOnce(SocketAddr) -> F,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let endpoint = common::make_endpoint_address();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let backend = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            headers.push(socket.read_u8().await.unwrap());
        }
        socket.write_all(response.as_bytes()).await.unwrap();
        std::future::pending::<()>().await;
    };
    tokio::select! {
        _ = run_endpoint(&endpoint, &address, true, None) => unreachable!(),
        _ = backend => unreachable!(),
        _ = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            client(endpoint).await;
        } => (),
        _ = tokio::time::sleep(Duration::from_secs(8)) => panic!("response timed out"),
    }
}

#[tokio::test]
async fn h1_consecutive_informational_headers() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let response = concat!(
        "HTTP/1.1 100 Continue\r\n\r\n",
        "HTTP/1.1 103 Early Hints\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
    );
    with_backend_response(response, |endpoint| async move {
        let mut stream =
            common::establish_tls_connection(common::MAIN_DOMAIN_NAME, &endpoint, None).await;
        stream
            .write_all(b"GET /hello HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut bytes = String::new();
        stream.read_to_string(&mut bytes).await.unwrap();
        let parts: Vec<_> = bytes.split("\r\n\r\n").collect();
        assert_eq!(parts.len(), 4, "{bytes}");
        for (headers, code) in parts.iter().zip([100, 103, 200]) {
            assert!(
                headers.starts_with(&format!("HTTP/1.1 {code}")),
                "{headers}"
            );
        }
        assert_eq!(parts[3], "ok");
    })
    .await;
}

#[tokio::test]
async fn h3_informational_headers_wait_for_flow_control() {
    let padding = "x".repeat(165);
    let response: String = [103, 103, 204]
        .iter()
        .enumerate()
        .map(|(i, status)| {
            format!("HTTP/1.1 {status} Status\r\nX-Sequence: {i}\r\nX-Pad: {padding}\r\n\r\n")
        })
        .collect();
    with_backend_response(&response, |endpoint| async move {
        let name = common::MAIN_DOMAIN_NAME;
        let mut conn = common::Http3Session::connect_with_window(&endpoint, name, None, 256).await;
        conn.send_request(
            Request::get(format!("https://{name}:{}/hello", endpoint.port()))
                .body(common::EmptyBody::new())
                .unwrap(),
        )
        .await;
        for (i, code) in [103, 103, 204].iter().enumerate() {
            let response = conn.recv_response().await;
            assert_eq!(response.status.as_u16(), *code);
            assert_eq!(response.headers["x-sequence"], i.to_string());
        }
    })
    .await;
}

#[tokio::test]
async fn h2_rejects_unsupported_transfer_codings() {
    for coding in ["gzip, chunked", "gzip\r\nTransfer-Encoding: chunked"] {
        let response = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: {coding}\r\n\r\n0\r\n\r\n");
        with_backend_response(&response, |endpoint| async move {
            let (response, body) = path_h2_client(&endpoint).await;
            assert_eq!(response.status, http::StatusCode::BAD_GATEWAY);
            assert!(body.is_empty());
        })
        .await;
    }
}

#[tokio::test]
async fn h3_dechunks_repeated_transfer_encoding_fields() {
    let response = concat!(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: ,\r\n",
        "Transfer-Encoding: ChUnKeD\r\n\r\n2\r\nok\r\n0\r\n\r\n",
    );
    with_backend_response(response, |endpoint| async move {
        let (response, body) = path_h3_client(&endpoint).await;
        assert_eq!(response.status, http::StatusCode::OK);
        assert!(!response.headers.contains_key("transfer-encoding"));
        assert_eq!(body, "ok");
    })
    .await;
}
