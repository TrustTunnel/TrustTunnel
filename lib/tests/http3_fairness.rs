use quiche::h3;
use quiche::h3::NameValue;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

#[allow(dead_code)]
mod common;

const MAX_QUIC_UDP_PAYLOAD_SIZE: usize = 1350;
const CONNECTION_FLOW_CONTROL_WINDOW: u64 = 4 * 1024 * 1024;
const STREAM_FLOW_CONTROL_WINDOW: u64 = 2 * 1024 * 1024;

#[derive(Default)]
struct StreamState {
    headers: Option<http::response::Parts>,
}

struct TestH3Client {
    socket: UdpSocket,
    quic_conn: quiche::Connection,
    h3_conn: h3::Connection,
    streams: HashMap<u64, StreamState>,
}

impl TestH3Client {
    async fn connect(peer: &SocketAddr, server_name: &str) -> Self {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();

        let mut scid = [0; quiche::MAX_CONN_ID_LEN];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut scid).unwrap();

        let mut config = quiche::Config::new(quiche::PROTOCOL_VERSION).unwrap();
        config.verify_peer(false);
        config.set_max_idle_timeout(60_000);
        config.set_max_recv_udp_payload_size(MAX_QUIC_UDP_PAYLOAD_SIZE);
        config.set_max_send_udp_payload_size(MAX_QUIC_UDP_PAYLOAD_SIZE);
        config.set_initial_max_data(CONNECTION_FLOW_CONTROL_WINDOW);
        config.set_initial_max_stream_data_bidi_local(STREAM_FLOW_CONTROL_WINDOW);
        config.set_initial_max_stream_data_bidi_remote(STREAM_FLOW_CONTROL_WINDOW);
        config.set_initial_max_stream_data_uni(CONNECTION_FLOW_CONTROL_WINDOW);
        config.set_initial_max_streams_bidi(100);
        config.set_initial_max_streams_uni(100);
        config
            .set_application_protos(h3::APPLICATION_PROTOCOL)
            .unwrap();

        let mut quic_conn = quiche::connect(
            Some(server_name),
            &quiche::ConnectionId::from_ref(&scid),
            socket.local_addr().unwrap(),
            *peer,
            &mut config,
        )
        .unwrap();

        tokio::time::sleep(Duration::from_millis(100)).await;
        Self::flush_quic_data(&socket, &mut quic_conn);

        while !quic_conn.is_established() {
            if tokio::time::timeout(quic_conn.timeout().unwrap(), socket.readable())
                .await
                .is_err()
            {
                quic_conn.on_timeout();
            }

            Self::read_out_socket(&socket, &mut quic_conn);
            Self::flush_quic_data(&socket, &mut quic_conn);
            assert!(!quic_conn.is_closed(), "Connection closed during handshake");
        }

        let h3_conn =
            h3::Connection::with_transport(&mut quic_conn, &h3::Config::new().unwrap()).unwrap();
        Self::flush_quic_data(&socket, &mut quic_conn);

        Self {
            socket,
            quic_conn,
            h3_conn,
            streams: HashMap::new(),
        }
    }

    fn send_get(&mut self, peer: &SocketAddr, server_name: &str, path: &str) -> u64 {
        let headers = [
            h3::Header::new(b":method", b"GET"),
            h3::Header::new(b":scheme", b"https"),
            h3::Header::new(
                b":authority",
                format!("{server_name}:{}", peer.port()).as_bytes(),
            ),
            h3::Header::new(b":path", path.as_bytes()),
        ];

        self.send_headers(&headers)
    }

    fn send_connect(&mut self, target: &str) -> u64 {
        let headers = [
            h3::Header::new(b":method", b"CONNECT"),
            h3::Header::new(b":authority", target.as_bytes()),
        ];

        self.send_headers(&headers)
    }

    fn send_headers(&mut self, headers: &[h3::Header]) -> u64 {
        let stream_id = self
            .h3_conn
            .send_request(&mut self.quic_conn, headers, true)
            .unwrap();
        self.streams.insert(stream_id, StreamState::default());
        Self::flush_quic_data(&self.socket, &mut self.quic_conn);
        stream_id
    }

    fn poll_events(&mut self) {
        loop {
            match self.h3_conn.poll(&mut self.quic_conn) {
                Ok((stream_id, h3::Event::Headers { list, .. })) => {
                    let mut response = http::Response::builder().version(http::Version::HTTP_3);
                    for h in list {
                        match h.name() {
                            b":status" => response = response.status(h.value()),
                            _ => response = response.header(h.name(), h.value()),
                        }
                    }
                    let response = response.body(()).unwrap().into_parts().0;
                    self.streams
                        .entry(stream_id)
                        .or_default()
                        .headers
                        .get_or_insert(response);
                }
                Ok((_, h3::Event::Data)) => (),
                Ok((_, h3::Event::Finished | h3::Event::Reset(_))) => (),
                Ok((_, h3::Event::PriorityUpdate)) => (),
                Ok((_, h3::Event::GoAway)) => (),
                Err(h3::Error::Done) => break,
                Err(e) => panic!("Unexpected HTTP/3 poll error: {e}"),
            }
        }
    }

    fn read_and_poll(&mut self) {
        Self::read_out_socket(&self.socket, &mut self.quic_conn);
        self.poll_events();
    }

    fn recv_body(&mut self, stream_id: u64, limit: usize) -> usize {
        let mut buf = [0; 16 * 1024];
        let mut total = 0;
        while total < limit {
            let len = (limit - total).min(buf.len());
            match self
                .h3_conn
                .recv_body(&mut self.quic_conn, stream_id, &mut buf[..len])
            {
                Ok(n) if n > 0 => {
                    total += n;
                    self.poll_events();
                }
                Ok(_) | Err(h3::Error::Done) => break,
                Err(e) => panic!("Failed to receive response body: {e}"),
            }
        }
        total
    }

    fn flush(&mut self) {
        Self::flush_quic_data(&self.socket, &mut self.quic_conn);
    }

    fn headers(&self, stream_id: u64) -> Option<&http::response::Parts> {
        self.streams.get(&stream_id)?.headers.as_ref()
    }

    fn read_out_socket(socket: &UdpSocket, quic_conn: &mut quiche::Connection) {
        let mut buffer = [0; MAX_QUIC_UDP_PAYLOAD_SIZE];
        loop {
            match socket.try_recv_from(&mut buffer) {
                Ok((n, peer)) => {
                    let recv_info = quiche::RecvInfo {
                        from: peer,
                        to: socket.local_addr().unwrap(),
                    };
                    let x = quic_conn.recv(&mut buffer[..n], recv_info).unwrap();
                    assert_eq!(n, x);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => panic!("{e}"),
            }
        }
    }

    fn flush_quic_data(socket: &UdpSocket, quic_conn: &mut quiche::Connection) {
        let mut buffer = [0; MAX_QUIC_UDP_PAYLOAD_SIZE];
        loop {
            match quic_conn.send(&mut buffer) {
                Ok((n, send_info)) => match socket.try_send_to(&buffer[..n], send_info.to) {
                    Ok(_) => (),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) => panic!("{e}"),
                },
                Err(quiche::Error::Done) => break,
                Err(e) => panic!("{e}"),
            }
        }
    }
}

#[tokio::test]
async fn h3_connect_response_is_not_starved_by_download() {
    common::set_up_logger();
    let endpoint_address = common::make_endpoint_address();
    let tcp_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let tcp_server_address = tcp_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let mut accepted = Vec::new();
        while let Ok((stream, _)) = tcp_listener.accept().await {
            accepted.push(stream);
        }
    });

    let client_task = async {
        let server_name = common::MAIN_DOMAIN_NAME;
        let mut client = TestH3Client::connect(&endpoint_address, server_name).await;

        let download_id = client.send_get(&endpoint_address, server_name, "/speed/5mb.bin");

        let start = Instant::now();
        while client.headers(download_id).is_none() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "Timed out waiting for download response headers"
            );
            client.read_and_poll();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            client.headers(download_id).unwrap().status,
            http::StatusCode::OK
        );

        let _ = client.recv_body(download_id, 1024 * 1024);

        let connect_id = client.send_connect(&tcp_server_address.to_string());

        const MAX_STARVED_BODY_BYTES: usize = 80 * 1024;
        let start = Instant::now();
        let mut body_bytes = 0;
        while client.headers(connect_id).is_none() {
            assert!(
                body_bytes < MAX_STARVED_BODY_BYTES,
                "New CONNECT response is starved by the download after {body_bytes} body bytes"
            );
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "Timed out waiting for CONNECT response headers"
            );

            client.read_and_poll();
            body_bytes += client.recv_body(download_id, 16 * 1024);
            client.flush();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        assert_eq!(
            client.headers(connect_id).unwrap().status,
            http::StatusCode::OK
        );
        assert!(
            body_bytes < MAX_STARVED_BODY_BYTES,
            "New CONNECT response is starved by the download after {body_bytes} body bytes"
        );
    };

    tokio::select! {
        _ = common::run_endpoint(&endpoint_address) => unreachable!(),
        _ = client_task => (),
        _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Timed out"),
    }
}
