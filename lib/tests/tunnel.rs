use bytes::BufMut;
use futures::{future, FutureExt, StreamExt};
use http::Request;
use log::info;
use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use trusttunnel::net_utils;
use trusttunnel::settings::{
    ForwardProtocolSettings, Http2Settings, ListenProtocolSettings, Settings,
    Socks5ForwarderSettings, TlsHostInfo, TlsHostsSettings,
};

#[allow(dead_code)]
mod common;

const TCP_CONTENT_SIZE: usize = 2 * 1024 * 1024;
const UDP_CHUNK_SIZE: usize = 1024;
const UDP_CONTENT_SIZE: usize = 8 * UDP_CHUNK_SIZE;
const MANGLED_UDP_HEADER_LENGTH: usize = 4 + 2 * (16 + 2);
const EXPECTED_MANGLED_UDP_LENGTH: usize =
    UDP_CONTENT_SIZE + (UDP_CONTENT_SIZE / UDP_CHUNK_SIZE) * MANGLED_UDP_HEADER_LENGTH;

macro_rules! tcp_download_tests {
    ($($name:ident: $make_tunnel_fn:expr,)*) => {
    $(
        #[tokio::test]
        async fn $name() {
            common::set_up_logger();
            let endpoint_address = common::make_endpoint_address();

            let client_task = async {
                let server_address = run_tcp_server(true);
                tokio::time::sleep(Duration::from_secs(1)).await;

                let (conn_driver, io) = $make_tunnel_fn(endpoint_address, server_address.to_string()).await;

                let exchange = async {
                    let mut io = io.await;
                    let mut total = 0;
                    let mut buf = [0; 64 * 1024];
                    while total < TCP_CONTENT_SIZE {
                        match io.read(&mut buf).await.unwrap() {
                            0 => break,
                            n => total += n,
                        }
                    }
                    assert_eq!(total, TCP_CONTENT_SIZE);
                };

                futures::pin_mut!(exchange);
                match future::select(conn_driver, exchange).await {
                    future::Either::Left((r, exchange)) => {
                        info!("HTTP connection closed with result: {:?}", r);
                        exchange.await
                    }
                    future::Either::Right(_) => (),
                }
            };

            tokio::select! {
                _ = common::run_endpoint(&endpoint_address) => unreachable!(),
                _ = client_task => (),
                _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Timed out"),
            }
        }
    )*
    }
}

macro_rules! tcp_upload_tests {
    ($($name:ident: $make_tunnel_fn:expr,)*) => {
    $(
        #[tokio::test]
        async fn $name() {
            common::set_up_logger();
            let endpoint_address = common::make_endpoint_address();

            let client_task = async {
                let server_address = run_tcp_server(false);
                tokio::time::sleep(Duration::from_secs(1)).await;

                let (conn_driver, io) = $make_tunnel_fn(endpoint_address, server_address.to_string()).await;

                let exchange = async {
                    let mut io = io.await;
                    let mut content = common::make_stream_of_chunks(TCP_CONTENT_SIZE, None);
                    while let Some(chunk) = content.next().await {
                        io.write_all(chunk).await.unwrap();
                    }
                    io.flush().await.unwrap();

                    let mut ack = [0; 1];
                    assert_eq!(io.read(&mut ack).await.unwrap(), 1);
                };

                futures::pin_mut!(exchange);
                match future::select(conn_driver, exchange).await {
                    future::Either::Left((r, exchange)) => {
                        info!("HTTP connection closed with result: {:?}", r);
                        exchange.await
                    }
                    future::Either::Right(_) => (),
                }
            };

            tokio::select! {
                _ = common::run_endpoint(&endpoint_address) => unreachable!(),
                _ = client_task => (),
                _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Timed out"),
            }
        }
    )*
    }
}

tcp_download_tests! {
    h1_tcp_download: make_h1_tunnel,
    h2_tcp_download: make_h2_tunnel,
}

tcp_upload_tests! {
    h1_tcp_upload: make_h1_tunnel,
    h2_tcp_upload: make_h2_tunnel,
}

#[tokio::test]
async fn h2_udp_download() {
    common::set_up_logger();
    let endpoint_address = common::make_endpoint_address();

    let client_task = async {
        let server_address = run_udp_server(true);
        tokio::time::sleep(Duration::from_secs(1)).await;

        let (conn_driver, io) = make_h2_tunnel(endpoint_address, "_udp2".to_string()).await;

        let exchange = async {
            let mut io = io.await;
            let hole_puncher = encode_udp_chunk(&server_address, &[1]);
            io.write_all(&hole_puncher).await.unwrap();

            let mut total = 0;
            let mut buf = [0; 64 * 1024];
            while total < EXPECTED_MANGLED_UDP_LENGTH {
                match io.read(&mut buf).await.unwrap() {
                    0 => break,
                    n => total += n,
                }
            }
            assert_eq!(total, EXPECTED_MANGLED_UDP_LENGTH);
        };

        futures::pin_mut!(exchange);
        match future::select(conn_driver, exchange).await {
            future::Either::Left((r, exchange)) => {
                info!("HTTP connection closed with result: {:?}", r);
                exchange.await
            }
            future::Either::Right(_) => (),
        }
    };

    tokio::select! {
        _ = common::run_endpoint(&endpoint_address) => unreachable!(),
        _ = client_task => (),
        _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Timed out"),
    }
}

#[tokio::test]
async fn h2_udp_upload() {
    common::set_up_logger();
    let endpoint_address = common::make_endpoint_address();

    let client_task = async {
        let server_address = run_udp_server(false);
        tokio::time::sleep(Duration::from_secs(1)).await;

        let (conn_driver, io) = make_h2_tunnel(endpoint_address, "_udp2".to_string()).await;

        let exchange = async {
            let mut io = io.await;

            let mut content = common::make_stream_of_chunks(UDP_CONTENT_SIZE, Some(UDP_CHUNK_SIZE))
                .map(|x| encode_udp_chunk(&server_address, x));
            while let Some(chunk) = content.next().await {
                io.write_all(&chunk).await.unwrap();
            }

            let mut ack = [0; UDP_CHUNK_SIZE];
            assert_eq!(
                io.read(&mut ack).await.unwrap(),
                MANGLED_UDP_HEADER_LENGTH + 1
            );
        };

        futures::pin_mut!(exchange);
        match future::select(conn_driver, exchange).await {
            future::Either::Left((r, exchange)) => {
                info!("HTTP connection closed with result: {:?}", r);
                exchange.await
            }
            future::Either::Right(_) => (),
        }
    };

    tokio::select! {
        _ = common::run_endpoint(&endpoint_address) => unreachable!(),
        _ = client_task => (),
        _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Timed out"),
    }
}

#[tokio::test]
async fn h2_udp_socks5_multiple_associations() {
    common::set_up_logger();
    let endpoint_address = common::make_endpoint_address();
    let destinations = [run_udp_echo_server(), run_udp_echo_server()];
    let socks_address = run_mock_socks5_udp_server(MockSocks5UdpServerConfig {
        destinations: destinations.to_vec(),
        flooding_destination: None,
        delayed_destination: None,
    });

    let sources = [
        SocketAddr::from((Ipv4Addr::LOCALHOST, 1234)),
        SocketAddr::from((Ipv4Addr::LOCALHOST, 1235)),
        SocketAddr::from((Ipv4Addr::new(127, 0, 0, 2), 1234)),
    ];

    let mut requests = Vec::new();
    let mut next_id = 0_u32;
    for _round in 0..2 {
        for source in sources {
            for destination in destinations {
                for _copy in 0..2 {
                    let id = next_id;
                    next_id += 1;
                    let mut payload = id.to_be_bytes().to_vec();
                    payload.extend(std::iter::repeat(id as u8).take((id as usize) % 23));
                    requests.push((id, source, destination, payload));
                }
            }
        }
    }

    let client_task = async {
        tokio::time::sleep(Duration::from_secs(1)).await;

        let (conn_driver, io) = make_h2_tunnel(endpoint_address, "_udp2".to_string()).await;

        let exchange = async {
            let mut io = io.await;
            for (_, source, destination, payload) in &requests {
                let chunk = encode_udp_chunk_from(*source, destination, payload);
                io.write_all(&chunk).await.unwrap();
            }

            let mut replies = HashMap::new();
            for _ in 0..requests.len() {
                let reply = read_udp_reply(&mut io).await;
                let id = u32::from_be_bytes(reply.payload[..4].try_into().unwrap());
                assert!(
                    replies.insert(id, reply).is_none(),
                    "Duplicate reply for request {id}"
                );
            }

            for (id, source, destination, payload) in requests {
                let reply = replies
                    .remove(&id)
                    .unwrap_or_else(|| panic!("No reply for request {id}"));
                assert_eq!(reply.source, destination);
                assert_eq!(reply.destination, source);
                assert_eq!(reply.payload, payload);
            }
        };

        futures::pin_mut!(exchange);
        match future::select(conn_driver, exchange).await {
            future::Either::Left((r, exchange)) => {
                info!("HTTP connection closed with result: {:?}", r);
                exchange.await
            }
            future::Either::Right(_) => (),
        }
    };

    tokio::select! {
        _ = run_endpoint_with_socks5_forwarder(&endpoint_address, socks_address) => unreachable!(),
        _ = client_task => (),
        _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Timed out"),
    }
}

#[tokio::test]
async fn h2_udp_socks5_association_is_not_starved_by_another() {
    common::set_up_logger();
    let endpoint_address = common::make_endpoint_address();
    let calm_destination = SocketAddr::from((Ipv4Addr::LOCALHOST, 5354));
    let hot_destination = SocketAddr::from((Ipv4Addr::LOCALHOST, 5353));
    let socks_address = run_mock_socks5_udp_server(MockSocks5UdpServerConfig {
        destinations: vec![],
        flooding_destination: Some(hot_destination),
        delayed_destination: Some(calm_destination),
    });

    let hot_source = SocketAddr::from((Ipv4Addr::LOCALHOST, 1234));
    let calm_source = SocketAddr::from((Ipv4Addr::LOCALHOST, 1235));

    let client_task = async {
        tokio::time::sleep(Duration::from_secs(1)).await;

        let (conn_driver, io) = make_h2_tunnel(endpoint_address, "_udp2".to_string()).await;

        let exchange = async {
            let mut io = io.await;

            let chunk = encode_udp_chunk_from(calm_source, &calm_destination, b"calm");
            io.write_all(&chunk).await.unwrap();
            let chunk = encode_udp_chunk_from(hot_source, &hot_destination, b"start");
            io.write_all(&chunk).await.unwrap();

            let calm_reply = tokio::time::timeout(Duration::from_secs(5), async {
                let mut hot_replies = 0;
                loop {
                    let reply = read_udp_reply(&mut io).await;
                    if reply.source == calm_destination {
                        assert_eq!(reply.destination, calm_source);
                        assert_eq!(reply.payload, b"calm");
                        break;
                    }
                    hot_replies += 1;
                    assert!(
                        hot_replies < 512,
                        "The calm association was starved for {hot_replies} hot replies"
                    );
                    tokio::task::yield_now().await;
                }
            })
            .await;

            assert!(
                calm_reply.is_ok(),
                "The calm association was starved by the hot one"
            );
        };

        futures::pin_mut!(exchange);
        match future::select(conn_driver, exchange).await {
            future::Either::Left((r, exchange)) => {
                info!("HTTP connection closed with result: {:?}", r);
                exchange.await
            }
            future::Either::Right(_) => (),
        }
    };

    tokio::select! {
        _ = run_endpoint_with_socks5_forwarder(&endpoint_address, socks_address) => unreachable!(),
        _ = client_task => (),
        _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Timed out"),
    }
}

#[tokio::test]
async fn h3_tcp_download() {
    common::set_up_logger();
    let endpoint_address = common::make_endpoint_address();

    let client_task = async {
        let server_address = run_tcp_server(true);
        tokio::time::sleep(Duration::from_secs(1)).await;

        let mut conn =
            common::Http3Session::connect(&endpoint_address, common::MAIN_DOMAIN_NAME, None).await;

        let (response, _) = conn
            .exchange(
                Request::connect(server_address.to_string())
                    .body(hyper::Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(response.status, http::StatusCode::OK);

        let mut total = 0;
        let mut buf = [0; 64 * 1024];
        while total < TCP_CONTENT_SIZE {
            match conn.recv(&mut buf).await {
                0 => break,
                n => total += n,
            }
        }
        assert_eq!(total, TCP_CONTENT_SIZE);
    };

    tokio::select! {
        _ = common::run_endpoint(&endpoint_address) => unreachable!(),
        _ = client_task => (),
        _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Timed out"),
    }
}

#[tokio::test]
async fn h3_tcp_upload() {
    common::set_up_logger();
    let endpoint_address = common::make_endpoint_address();

    let client_task = async {
        let server_address = run_tcp_server(false);
        tokio::time::sleep(Duration::from_secs(1)).await;

        let mut conn =
            common::Http3Session::connect(&endpoint_address, common::MAIN_DOMAIN_NAME, None).await;

        let (response, _) = conn
            .exchange(
                Request::connect(server_address.to_string())
                    .body(hyper::Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(response.status, http::StatusCode::OK);

        conn.send(common::make_stream_of_chunks(TCP_CONTENT_SIZE, None))
            .await;
        let mut ack = [0; 1];
        assert_eq!(conn.recv(&mut ack).await, 1);
    };

    tokio::select! {
        _ = common::run_endpoint(&endpoint_address) => unreachable!(),
        _ = client_task => (),
        _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Timed out"),
    }
}

#[tokio::test]
async fn h3_udp_download() {
    common::set_up_logger();
    let endpoint_address = common::make_endpoint_address();

    let client_task = async {
        let server_address = run_udp_server(true);
        tokio::time::sleep(Duration::from_secs(1)).await;

        let mut conn =
            common::Http3Session::connect(&endpoint_address, common::MAIN_DOMAIN_NAME, None).await;

        let (response, _) = conn
            .exchange(
                Request::connect("_udp2")
                    .body(hyper::Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(response.status, http::StatusCode::OK);

        let hole_puncher = encode_udp_chunk(&server_address, &[1]);
        conn.send(futures::stream::iter(std::iter::once(hole_puncher)))
            .await;

        let mut total = 0;
        let mut buf = [0; 64 * 1024];
        while total < EXPECTED_MANGLED_UDP_LENGTH {
            match conn.recv(&mut buf).await {
                0 => break,
                n => total += n,
            }
        }
        assert_eq!(total, EXPECTED_MANGLED_UDP_LENGTH);
    };

    tokio::select! {
        _ = common::run_endpoint(&endpoint_address) => unreachable!(),
        _ = client_task => (),
        _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Timed out"),
    }
}

#[tokio::test]
async fn h3_udp_upload() {
    common::set_up_logger();
    let endpoint_address = common::make_endpoint_address();

    let client_task = async {
        let server_address = run_udp_server(false);
        tokio::time::sleep(Duration::from_secs(1)).await;

        let mut conn =
            common::Http3Session::connect(&endpoint_address, common::MAIN_DOMAIN_NAME, None).await;

        let (response, _) = conn
            .exchange(
                Request::connect("_udp2")
                    .body(hyper::Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(response.status, http::StatusCode::OK);

        conn.send(
            common::make_stream_of_chunks(UDP_CONTENT_SIZE, Some(UDP_CHUNK_SIZE))
                .map(|x| encode_udp_chunk(&server_address, x)),
        )
        .await;

        let mut ack = [0; UDP_CHUNK_SIZE];
        assert_eq!(conn.recv(&mut ack).await, MANGLED_UDP_HEADER_LENGTH + 1);
    };

    tokio::select! {
        _ = common::run_endpoint(&endpoint_address) => unreachable!(),
        _ = client_task => (),
        _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Timed out"),
    }
}

async fn make_h1_tunnel(
    endpoint_address: SocketAddr,
    server_address: String,
) -> (
    Pin<Box<dyn Future<Output = ()>>>,
    Pin<Box<dyn Future<Output = impl AsyncRead + AsyncWrite + Unpin + Send>>>,
) {
    let stream =
        common::establish_tls_connection(common::MAIN_DOMAIN_NAME, &endpoint_address, None).await;

    let (mut request, conn) = hyper::client::conn::Builder::new()
        .handshake(stream)
        .await
        .unwrap();

    let conn_driver = async move { conn.await.unwrap() }.boxed();

    let exchange = async move {
        let rr = Request::builder()
            .version(http::Version::HTTP_11)
            .method(http::Method::CONNECT)
            .uri(server_address)
            .body(hyper::Body::empty())
            .unwrap();
        let response = request.send_request(rr).await.unwrap();
        info!("CONNECT response: {:?}", response);
        assert_eq!(response.status(), http::StatusCode::OK);

        hyper::upgrade::on(response).await.unwrap()
    }
    .boxed();

    (conn_driver, exchange)
}

async fn make_h2_tunnel(
    endpoint_address: SocketAddr,
    server_address: String,
) -> (
    Pin<Box<dyn Future<Output = ()>>>,
    Pin<Box<dyn Future<Output = impl AsyncRead + AsyncWrite + Unpin + Send>>>,
) {
    let stream = common::establish_tls_connection(
        common::MAIN_DOMAIN_NAME,
        &endpoint_address,
        Some(net_utils::HTTP2_ALPN.as_bytes()),
    )
    .await;

    let (mut request, conn) = hyper::client::conn::Builder::new()
        .http2_only(true)
        .handshake(stream)
        .await
        .unwrap();

    let conn_driver = async move { conn.await.unwrap() }.boxed();

    let exchange = async move {
        let rr = Request::builder()
            .version(http::Version::HTTP_2)
            .method(http::Method::CONNECT)
            .uri(server_address)
            .body(hyper::Body::empty())
            .unwrap();
        let response = request.send_request(rr).await.unwrap();
        info!("CONNECT response: {:?}", response);
        assert_eq!(response.status(), http::StatusCode::OK);

        hyper::upgrade::on(response).await.unwrap()
    }
    .boxed();

    (conn_driver, exchange)
}

fn run_tcp_server(is_download: bool) -> SocketAddr {
    let server = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let _ = server.set_nonblocking(true);
    let server_addr = server.local_addr().unwrap();

    thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let server = TcpListener::from_std(server).unwrap();
            let (mut socket, peer) = server.accept().await.unwrap();
            info!("New connection from {}", peer);

            if is_download {
                let mut content = common::make_stream_of_chunks(TCP_CONTENT_SIZE, None);
                while let Some(chunk) = content.next().await {
                    socket.write_all(chunk).await.unwrap();
                }
            } else {
                let mut total = 0;
                let mut buf = [0; 64 * 1024];
                while total < TCP_CONTENT_SIZE {
                    match socket.read(&mut buf).await.unwrap() {
                        0 => break,
                        n => total += n,
                    }
                }

                assert_eq!(total, TCP_CONTENT_SIZE);
                let ack = 1_u8;
                socket.write_all(&[ack]).await.unwrap();
            }

            socket.flush().await.unwrap();
        });
    });

    server_addr
}

fn run_udp_server(is_download: bool) -> SocketAddr {
    let server = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let _ = server.set_nonblocking(true);
    let server_addr = server.local_addr().unwrap();

    thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let server = UdpSocket::from_std(server).unwrap();
            if is_download {
                let mut buf = [0; UDP_CHUNK_SIZE];
                let (n, peer) = server.recv_from(&mut buf).await.unwrap();
                assert_eq!(n, 1);

                let mut content =
                    common::make_stream_of_chunks(UDP_CONTENT_SIZE, Some(UDP_CHUNK_SIZE));
                while let Some(chunk) = content.next().await {
                    server.send_to(chunk, peer).await.unwrap();
                }
            } else {
                let mut peer = None;
                let mut total = 0;
                let mut buf = [0; UDP_CHUNK_SIZE];
                while total < UDP_CONTENT_SIZE {
                    let (n, p) = server.recv_from(&mut buf).await.unwrap();
                    assert_eq!(*peer.get_or_insert(p), p);
                    total += n;
                }

                assert_eq!(total, UDP_CONTENT_SIZE);
                let ack = 1_u8;
                server.send_to(&[ack], peer.unwrap()).await.unwrap();
            }
        });
    });

    server_addr
}

fn encode_udp_chunk(destination: &SocketAddr, payload: &[u8]) -> Vec<u8> {
    encode_udp_chunk_from(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 1234)),
        destination,
        payload,
    )
}

fn encode_udp_chunk_from(source: SocketAddr, destination: &SocketAddr, payload: &[u8]) -> Vec<u8> {
    const APP_NAME: &str = "test";

    let mut buffer = vec![];
    buffer.put_u32((2 * (16 + 2) + 1 + APP_NAME.len() + payload.len()) as u32);
    put_fixed_size_ip(&mut buffer, source.ip());
    buffer.put_u16(source.port());
    put_fixed_size_ip(&mut buffer, destination.ip());
    buffer.put_u16(destination.port());
    buffer.put_u8(APP_NAME.len() as u8);
    buffer.put_slice(APP_NAME.as_bytes());
    buffer.put_slice(payload);

    buffer
}

fn put_fixed_size_ip(buffer: &mut impl BufMut, ip: IpAddr) {
    match ip {
        IpAddr::V4(ip) => {
            buffer.put_slice(&[0; 12]);
            buffer.put_slice(&ip.octets());
        }
        IpAddr::V6(ip) => buffer.put_slice(&ip.octets()),
    }
}

struct UdpReply {
    source: SocketAddr,
    destination: SocketAddr,
    payload: Vec<u8>,
}

async fn read_udp_reply(io: &mut (impl AsyncRead + Unpin)) -> UdpReply {
    let mut length = [0; 4];
    io.read_exact(&mut length).await.unwrap();
    let mut reply = vec![0; 4 + u32::from_be_bytes(length) as usize];
    reply[..4].copy_from_slice(&length);
    io.read_exact(&mut reply[4..]).await.unwrap();

    assert!(reply.len() >= MANGLED_UDP_HEADER_LENGTH);
    UdpReply {
        source: parse_fixed_size_socket_addr(&reply[4..22]),
        destination: parse_fixed_size_socket_addr(&reply[22..40]),
        payload: reply[MANGLED_UDP_HEADER_LENGTH..].to_vec(),
    }
}

fn parse_fixed_size_socket_addr(bytes: &[u8]) -> SocketAddr {
    assert_eq!(bytes.len(), 18);
    let ip = if bytes[..12].iter().all(|x| *x == 0) {
        IpAddr::V4(Ipv4Addr::new(bytes[12], bytes[13], bytes[14], bytes[15]))
    } else {
        let mut octets = [0; 16];
        octets.copy_from_slice(&bytes[..16]);
        IpAddr::V6(octets.into())
    };
    SocketAddr::new(ip, u16::from_be_bytes([bytes[16], bytes[17]]))
}

async fn run_endpoint_with_socks5_forwarder(listen_address: &SocketAddr, socks: SocketAddr) {
    let settings = Settings::builder()
        .listen_address(listen_address)
        .unwrap()
        .listen_protocols(ListenProtocolSettings {
            http2: Some(Http2Settings::builder().build()),
            ..Default::default()
        })
        .allow_private_network_connections(true)
        .forwarder_settings(ForwardProtocolSettings::Socks5(
            Socks5ForwarderSettings::builder()
                .server_address(socks)
                .unwrap()
                .build()
                .unwrap(),
        ))
        .build()
        .unwrap();

    let cert_key_file = common::make_cert_key_file();
    let cert_key_path = cert_key_file.path.to_str().unwrap();
    let hosts_settings = TlsHostsSettings::builder()
        .main_hosts(vec![TlsHostInfo {
            hostname: common::MAIN_DOMAIN_NAME.to_string(),
            cert_chain_path: cert_key_path.to_string(),
            private_key_path: cert_key_path.to_string(),
            allowed_sni: vec![],
        }])
        .build()
        .unwrap();

    common::run_endpoint_with_settings(settings, hosts_settings).await;
}

struct MockSocks5UdpServerConfig {
    destinations: Vec<SocketAddr>,
    flooding_destination: Option<SocketAddr>,
    delayed_destination: Option<SocketAddr>,
}

struct DelayedReply {
    relay: Arc<UdpSocket>,
    client: SocketAddr,
    destination: SocketAddr,
    payload: Vec<u8>,
}

/// SOCKS5 server that accepts only UDP ASSOCIATE without authentication. Requests to
/// `flooding_destination` make the server continuously send replies back to the association,
/// and releases replies to `delayed_destination` once flooding starts. Requests to other
/// destinations are relayed to the corresponding echo servers.
fn run_mock_socks5_udp_server(config: MockSocks5UdpServerConfig) -> SocketAddr {
    let MockSocks5UdpServerConfig {
        destinations,
        flooding_destination,
        delayed_destination,
    } = config;
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let destinations = Arc::new(destinations);
    let delayed_reply = Arc::new(Mutex::new(None));

    thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = TcpListener::from_std(listener).unwrap();
            loop {
                let (control, _) = listener.accept().await.unwrap();
                tokio::spawn(serve_socks5_udp_associate(
                    control,
                    destinations.clone(),
                    flooding_destination,
                    delayed_destination,
                    delayed_reply.clone(),
                ));
            }
        });
    });

    address
}

fn run_udp_echo_server() -> SocketAddr {
    let socket = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    socket.set_nonblocking(true).unwrap();
    let address = socket.local_addr().unwrap();

    thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let socket = UdpSocket::from_std(socket).unwrap();
            let mut buf = [0; 64 * 1024];
            loop {
                let (n, peer) = socket.recv_from(&mut buf).await.unwrap();
                socket.send_to(&buf[..n], peer).await.unwrap();
            }
        });
    });

    address
}

async fn serve_socks5_udp_associate(
    mut control: TcpStream,
    destinations: Arc<Vec<SocketAddr>>,
    flooding_destination: Option<SocketAddr>,
    delayed_destination: Option<SocketAddr>,
    delayed_reply: Arc<Mutex<Option<DelayedReply>>>,
) {
    let mut buf = [0; 64 * 1024];
    control.read_exact(&mut buf[..2]).await.unwrap();
    assert_eq!(buf[0], 0x05);
    let methods_num = buf[1] as usize;
    control.read_exact(&mut buf[..methods_num]).await.unwrap();
    assert!(
        buf[..methods_num].contains(&0x00),
        "{:?}",
        &buf[..methods_num]
    );
    control.write_all(&[0x05, 0x00]).await.unwrap();

    control.read_exact(&mut buf[..10]).await.unwrap();
    assert_eq!(
        &buf[..4],
        &[0x05, 0x03, 0x00, 0x01],
        "UDP ASSOCIATE expected"
    );

    let relay = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap());
    let mut reply = vec![0x05, 0x00, 0x00, 0x01];
    reply.extend_from_slice(&Ipv4Addr::LOCALHOST.octets());
    reply.extend_from_slice(&relay.local_addr().unwrap().port().to_be_bytes());
    control.write_all(&reply).await.unwrap();

    let stop_flood = Arc::new(AtomicBool::new(false));
    let mut flood_scheduled = false;
    let mut client = None;
    let mut probe = [0; 1];
    loop {
        tokio::select! {
            r = relay.recv_from(&mut buf) => {
                let (n, peer) = r.unwrap();
                if destinations.contains(&peer) {
                    if let Some(client) = client {
                        let reply = encode_socks5_udp_reply(peer, &buf[..n]);
                        relay.send_to(&reply, client).await.unwrap();
                    }
                } else {
                    let (destination, payload) = parse_socks5_udp_request(&buf[..n]);
                    client = Some(peer);

                    if Some(destination) == flooding_destination {
                        if !flood_scheduled {
                            flood_scheduled = true;
                            let delayed_reply = delayed_reply.lock().unwrap().take();
                            tokio::spawn(flood_udp_replies(
                                relay.clone(),
                                peer,
                                destination,
                                stop_flood.clone(),
                                delayed_reply,
                            ));
                        }
                    } else if Some(destination) == delayed_destination {
                        *delayed_reply.lock().unwrap() = Some(DelayedReply {
                            relay: relay.clone(),
                            client: peer,
                            destination,
                            payload: payload.to_vec(),
                        });
                    } else {
                        assert!(
                            destinations.contains(&destination),
                            "Unexpected destination {destination}"
                        );
                        relay.send_to(payload, destination).await.unwrap();
                    }
                }
            }
            r = control.read(&mut probe) => match r {
                Ok(0) | Err(_) => {
                    stop_flood.store(true, Ordering::Relaxed);
                    break;
                }
                Ok(_) => (),
            },
        }
    }
}

async fn flood_udp_replies(
    relay: Arc<UdpSocket>,
    client: SocketAddr,
    destination: SocketAddr,
    stop: Arc<AtomicBool>,
    delayed_reply: Option<DelayedReply>,
) {
    const BATCH_SIZE: u64 = 64;
    const TOTAL_REPLIES: u64 = 4096;

    let mut sequence = 0_u64;
    let mut delayed_reply = delayed_reply;
    while !stop.load(Ordering::Relaxed) && sequence < TOTAL_REPLIES {
        for _ in 0..BATCH_SIZE {
            if stop.load(Ordering::Relaxed) || sequence >= TOTAL_REPLIES {
                break;
            }
            let reply = encode_socks5_udp_reply(destination, &sequence.to_be_bytes());
            if relay.send_to(&reply, client).await.is_err() {
                return;
            }
            sequence = sequence.wrapping_add(1);
        }

        if let Some(delayed) = delayed_reply.take() {
            let reply = encode_socks5_udp_reply(delayed.destination, &delayed.payload);
            delayed.relay.send_to(&reply, delayed.client).await.unwrap();
        }
        tokio::task::yield_now().await;
    }
}

fn parse_socks5_udp_request(packet: &[u8]) -> (SocketAddr, &[u8]) {
    assert!(packet.len() >= 10);
    assert_eq!(&packet[..3], &[0x00, 0x00, 0x00]);
    let address_size = match packet[3] {
        0x01 => 4,
        0x04 => 16,
        x => panic!("Unexpected address type: {x}"),
    };
    let port_offset = 4 + address_size;
    assert!(packet.len() >= port_offset + 2);

    let ip = if address_size == 4 {
        IpAddr::V4(Ipv4Addr::new(packet[4], packet[5], packet[6], packet[7]))
    } else {
        let mut octets = [0; 16];
        octets.copy_from_slice(&packet[4..20]);
        IpAddr::V6(octets.into())
    };
    let port = u16::from_be_bytes([packet[port_offset], packet[port_offset + 1]]);
    (SocketAddr::new(ip, port), &packet[port_offset + 2..])
}

fn encode_socks5_udp_reply(source: SocketAddr, payload: &[u8]) -> Vec<u8> {
    let mut reply = vec![0x00, 0x00, 0x00];
    match source.ip() {
        IpAddr::V4(ip) => {
            reply.push(0x01);
            reply.extend_from_slice(&ip.octets());
        }
        IpAddr::V6(ip) => {
            reply.push(0x04);
            reply.extend_from_slice(&ip.octets());
        }
    }
    reply.extend_from_slice(&source.port().to_be_bytes());
    reply.extend_from_slice(payload);
    reply
}
