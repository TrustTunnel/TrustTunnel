use std::collections::HashSet;
use std::fmt::{Debug, Formatter};
use std::io::{self, Read};
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

use crate::subscription::SubscriptionSettings;
use crate::{authentication, rules, utils};
use authentication::registry_based::Client;
#[cfg(feature = "rt_doc")]
use macros::{Getter, RuntimeDoc};
use serde::{Deserialize, Serialize};
use toml_edit::{Document, Item};

pub type Socks5BuilderResult<T> = Result<T, Socks5Error>;

pub enum ValidationError {
    /// [`Settings.listen_address`] is not set
    ListenAddressNotSet,
    /// Invalid [`TlsHostsSettings.main_hosts`]
    MainTlsHostInfo(String),
    /// Invalid [`TlsHostsSettings.ping_hosts`]
    PingTlsHostInfo(String),
    /// Invalid [`TlsHostsSettings.speedtest_hosts`]
    SpeedTlsHostInfo(String),
    /// Invalid [`Settings.reverse_proxy`]
    ReverseProxy(String),
    /// Invalid [`Settings.subscription`] or
    /// [`TlsHostsSettings.subscription_hosts`]
    Subscription(String),
    /// Invalid [`Settings.listen_protocols`]
    ListenProtocols(String),
    /// Invalid request path configuration
    InvalidPath(String),
    /// Invalid rules file
    RulesFile(String),
    /// No credentials configured while listening on a public address
    NoCredentialsOnPublicAddress,
    /// Invalid auth failure status code
    InvalidAuthFailureStatusCode(u16),
}

impl Debug for ValidationError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ListenAddressNotSet => write!(f, "Listen address is not set"),
            Self::MainTlsHostInfo(x) => write!(f, "Invalid main TLS hosts: {}", x),
            Self::PingTlsHostInfo(x) => write!(f, "Invalid ping TLS hosts: {}", x),
            Self::SpeedTlsHostInfo(x) => write!(f, "Invalid speedtest TLS hosts: {}", x),
            Self::ReverseProxy(x) => write!(f, "Invalid reverse proxy settings: {}", x),
            Self::Subscription(x) => write!(f, "Invalid subscription settings: {}", x),
            Self::ListenProtocols(x) => write!(f, "Invalid listen protocols settings: {}", x),
            Self::InvalidPath(x) => write!(f, "Invalid request path: {}", x),
            Self::RulesFile(x) => write!(f, "Invalid rules file: {}", x),
            Self::NoCredentialsOnPublicAddress => write!(
                f,
                "No credentials configured (credentials_file is missing) while listening on a public address. \
                This is a security risk. Either configure credentials or use a loopback address (127.0.0.1 or ::1)"
            ),
            Self::InvalidAuthFailureStatusCode(code) => write!(
                f,
                "Invalid auth_failure_status_code: {}. Supported values: 407, 405, 404, 403",
                code
            ),
        }
    }
}

pub enum Socks5Error {
    /// [`Socks5ForwarderSettings.address`] is not set
    AddressNotSet,
}

impl Debug for Socks5Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AddressNotSet => write!(f, "Server address is not set"),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[cfg_attr(feature = "rt_doc", derive(Getter, RuntimeDoc))]
pub struct Settings {
    /// The address to listen on
    #[serde(default = "Settings::default_listen_address")]
    pub(crate) listen_address: SocketAddr,
    /// Whether IPv6 connections can be routed or rejected with unreachable status
    #[serde(default = "Settings::default_ipv6_available")]
    pub(crate) ipv6_available: bool,
    /// Whether connections to private network of the endpoint are allowed.
    /// Applies to the traffic tunneled by clients only: destinations taken from
    /// the endpoint configuration, such as [`ReverseProxySettings::server_address`],
    /// are always allowed.
    #[serde(default = "Settings::default_allow_private_network_connections")]
    pub(crate) allow_private_network_connections: bool,
    /// Timeout of an incoming TLS handshake
    #[serde(default = "Settings::default_tls_handshake_timeout")]
    #[serde(rename = "tls_handshake_timeout_secs")]
    #[serde(
        deserialize_with = "deserialize_duration_secs",
        serialize_with = "serialize_duration_secs"
    )]
    pub(crate) tls_handshake_timeout: Duration,
    /// Timeout of a client listener
    #[serde(default = "Settings::default_client_listener_timeout")]
    #[serde(rename = "client_listener_timeout_secs")]
    #[serde(
        deserialize_with = "deserialize_duration_secs",
        serialize_with = "serialize_duration_secs"
    )]
    pub(crate) client_listener_timeout: Duration,
    /// Timeout of outgoing connection establishment.
    /// For example, it is related to client's connection requests.
    #[serde(default = "Settings::default_connection_establishment_timeout")]
    #[serde(rename = "connection_establishment_timeout_secs")]
    #[serde(
        deserialize_with = "deserialize_duration_secs",
        serialize_with = "serialize_duration_secs"
    )]
    pub(crate) connection_establishment_timeout: Duration,
    /// Idle timeout of tunneled TCP connections
    #[serde(default = "Settings::default_tcp_connections_timeout")]
    #[serde(rename = "tcp_connections_timeout_secs")]
    #[serde(
        deserialize_with = "deserialize_duration_secs",
        serialize_with = "serialize_duration_secs"
    )]
    pub(crate) tcp_connections_timeout: Duration,
    /// Timeout of tunneled UDP "connections"
    #[serde(default = "Settings::default_udp_connections_timeout")]
    #[serde(rename = "udp_connections_timeout_secs")]
    #[serde(
        deserialize_with = "deserialize_duration_secs",
        serialize_with = "serialize_duration_secs"
    )]
    pub(crate) udp_connections_timeout: Duration,
    /// The set of connection forwarder settings
    #[serde(default)]
    pub(crate) forward_protocol: ForwardProtocolSettings,
    /// The set of enabled client listener codecs
    pub(crate) listen_protocols: ListenProtocolSettings,
    // TODO (ayakushin): fix docs
    /// The client authenticator.
    ///
    /// If [forward_protocol](Settings.forward_protocol) is set to
    /// [SOCKS5](ForwardProtocolSettings::Socks5), the endpoint will advertise authentication
    /// to the SOCKS5 server even if the [`Settings::authenticator`] is [`None`].
    ///
    /// In case the [`Settings`] are deserialized from a file, the authenticator
    /// is specified as the `credentials_file` field, which contains the path to the TOML
    /// file in the form shown below, and the resulting type of the authenticator is
    /// [`RegistryBasedAuthenticator`].
    ///
    /// The credentials file format:
    ///
    /// ```text
    /// [[client]]
    /// username = "a"
    /// password = "b"
    ///
    /// [[client]]
    /// ...
    /// ```
    #[serde(default)]
    #[serde(skip_serializing)]
    #[serde(rename(deserialize = "credentials_file"))]
    #[serde(deserialize_with = "deserialize_clients")]
    pub(crate) clients: Vec<Client>,
    /// The reverse proxy settings.
    /// With this one set up the endpoint does TLS termination on such connections and
    /// translates HTTP/x traffic into HTTP/1.1 protocol towards the server and back
    /// into original HTTP/x towards the client. Like this:
    ///
    /// ```(client) TLS(HTTP/x) <--(endpoint)--> (server) HTTP/1.1```
    ///
    /// The translated HTTP/1.1 requests have the custom header `X-Original-Protocol`
    /// appended. For now, its value can be either `HTTP1`, or `HTTP3`.
    /// TLS hosts for the reverse proxy channel are configured through [`TlsHostsSettings`].
    pub(crate) reverse_proxy: Option<ReverseProxySettings>,
    /// The subscription endpoint settings.
    /// When enabled, the endpoint serves a per-user JSON configuration over an
    /// existing main TLS host or a dedicated host from
    /// [`TlsHostsSettings::subscription_hosts`]. Hot-reloaded on `SIGHUP` (see
    /// [`crate::core::Core::reload_tls_hosts_and_subscription_settings`]).
    #[serde(default)]
    pub(crate) subscription: Option<SubscriptionSettings>,
    /// The ICMP forwarding settings.
    /// Setting up this feature requires superuser rights on some systems.
    pub(crate) icmp: Option<IcmpSettings>,
    /// The metrics gathering request handler settings
    pub(crate) metrics: Option<MetricsSettings>,
    /// Path to the rules file for connection filtering.
    /// If not specified, all connections are allowed by default.
    /// If specified, the file must exist and contain valid rules, otherwise
    /// settings loading fails.
    #[serde(default)]
    #[serde(skip_serializing)]
    #[serde(rename(deserialize = "rules_file"))]
    #[serde(deserialize_with = "deserialize_rules")]
    pub(crate) rules_engine: Option<rules::RulesEngine>,

    /// Whether speedtest is available on the main hosts.
    #[serde(default = "Settings::default_speedtest_enable")]
    pub(crate) speedtest_enable: bool,
    /// Whether ping is available on the main hosts.
    #[serde(default = "Settings::default_ping_enable")]
    pub(crate) ping_enable: bool,
    /// Optional path prefix for ping requests on main hosts.
    #[serde(default = "Settings::default_ping_path")]
    pub(crate) ping_path: Option<String>,
    /// Optional path prefix for speedtest requests on main hosts.
    #[serde(default = "Settings::default_speedtest_path")]
    pub(crate) speedtest_path: Option<String>,

    /// HTTP status code returned on authentication failure for CONNECT requests.
    /// Supported values: 407 (Proxy Authentication Required), 405 (Method Not Allowed),
    /// 404 (Not Found), 403 (Forbidden).
    /// Warning: using a value other than 407 breaks proxy authentication in Chrome,
    /// as Chrome relies on 407 to trigger its proxy authentication logic.
    #[serde(default = "Settings::default_auth_failure_status_code")]
    pub(crate) auth_failure_status_code: u16,

    /// HTTP status code returned on authentication failure for non-CONNECT requests.
    /// Supported values: 407 (Proxy Authentication Required), 405 (Method Not Allowed),
    /// 404 (Not Found), 403 (Forbidden).
    /// If absent, falls back to `auth_failure_status_code`.
    #[serde(default)]
    pub(crate) non_connect_auth_failure_status_code: Option<u16>,

    /// Default maximum number of simultaneous HTTP/1 and HTTP/2 connections per client credentials.
    /// TrustTunnel clients open 8 HTTP/2 connections by default, so set this to
    /// `8 * <max_devices>` to limit the number of simultaneously connected devices.
    /// Can be overridden per-client with `max_http2_conns` in the credentials file.
    /// If absent, HTTP/2 connections are unlimited.
    #[serde(default)]
    pub(crate) default_max_http2_conns_per_client: Option<u32>,

    /// Default maximum number of simultaneous HTTP/3 (QUIC) connections per client credentials.
    /// TrustTunnel clients open 1 HTTP/3 connection by default.
    /// Can be overridden per-client with `max_http3_conns` in the credentials file.
    /// If absent, HTTP/3 connections are unlimited.
    #[serde(default)]
    pub(crate) default_max_http3_conns_per_client: Option<u32>,

    /// Whether an instance was built through a [`SettingsBuilder`].
    /// This flag is a workaround for absence of the ability to validate
    /// the deserialized structure.
    /// https://github.com/serde-rs/serde/issues/642
    #[serde(skip)]
    built: bool,
}

#[derive(Default, Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "rt_doc", derive(RuntimeDoc))]
pub struct TlsHostInfo {
    /// Used as a key for selecting a certificate chain in TLS handshake.
    /// MUST be unique.
    pub hostname: String,
    /// Path to a file containing the certificate chain.
    /// MUST remain valid until [`crate::core::Core::listen()`] or
    /// [`crate::core::Core::listen_async()`] is running, or
    /// until the next
    /// [`crate::core::Core::reload_tls_hosts_and_subscription_settings()`] call.
    #[serde(deserialize_with = "deserialize_file_path")]
    pub cert_chain_path: String,
    /// Path to a file containing the private key.
    /// May be equal to `cert_chain_path` if it contains both of them.
    /// MUST remain valid until [`crate::core::Core::listen()`] or
    /// [`crate::core::Core::listen_async()`] is running, or
    /// until the next
    /// [`crate::core::Core::reload_tls_hosts_and_subscription_settings()`] call.
    #[serde(deserialize_with = "deserialize_file_path")]
    pub private_key_path: String,
    /// List of alternative SNIs that should be accepted for this host.
    /// When a client sends one of these SNIs, the connection will use this host's certificate.
    #[serde(default)]
    pub allowed_sni: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone)]
#[cfg_attr(test, derive(Default))]
#[cfg_attr(feature = "rt_doc", derive(RuntimeDoc))]
pub struct TlsHostsSettings {
    /// Еhe main TLS hosts.
    /// Used for traffic tunneling and service requests handling.
    pub(crate) main_hosts: Vec<TlsHostInfo>,
    /// The TLS hosts for HTTPS pinging.
    /// With this one set up the endpoint responds with `200 OK` to HTTPS `GET` requests
    /// to the specified domains.
    #[serde(default)]
    pub(crate) ping_hosts: Vec<TlsHostInfo>,
    /// The TLS hosts for speed testing.
    /// With this one set up the endpoint accepts connections to the specified hosts and
    /// handles HTTP requests in the following way:
    ///     * `GET` requests with `/Nmb.bin` path (where `N` is 1 to 100, e.g. `/100mb.bin`)
    ///       are considered as download speedtest transferring `N` megabytes to a client
    ///     * `POST` requests with `/upload.html` path and `Content-Length: N`
    ///       are considered as upload speedtest receiving `N` bytes from a client,
    ///       where `N` is up to 120 * 1024 * 1024 bytes
    #[serde(default)]
    pub(crate) speedtest_hosts: Vec<TlsHostInfo>,
    /// The TLS hosts for the connections must be forwarded to the reverse proxy
    /// (see [`Settings::reverse_proxy`]).
    /// Only makes sense if the reverse proxy is set up, otherwise it is ignored.
    #[serde(default)]
    pub(crate) reverse_proxy_hosts: Vec<TlsHostInfo>,
    /// The TLS hosts for serving the subscription JSON
    /// (see [`Settings::subscription`]).
    /// Only makes sense if the subscription is set up, otherwise it is ignored.
    #[serde(default)]
    pub(crate) subscription_hosts: Vec<TlsHostInfo>,

    /// Whether an instance was built through a [`TlsSettingsBuilder`].
    /// This flag is a workaround for absence of the ability to validate
    /// the deserialized structure.
    /// https://github.com/serde-rs/serde/issues/642
    #[serde(skip)]
    built: bool,
}

#[derive(Serialize, Deserialize)]
#[cfg_attr(feature = "rt_doc", derive(RuntimeDoc))]
pub struct ReverseProxySettings {
    /// The origin server address. It is reachable regardless of
    /// [`Settings::allow_private_network_connections`].
    pub(crate) server_address: SocketAddr,
    /// Connections to [the main hosts](TlsHostsSettings.main_hosts) with
    /// paths starting with this mask are routed to the reverse proxy server.
    /// MUST start with slash.
    pub(crate) path_mask: String,
    /// With this one set to `true` the endpoint overrides the HTTP method while
    /// translating an HTTP3 request to HTTP1 in case the request has the `GET` method
    /// and its path is `/` or matches [`ReverseProxySettings.path_mask`]
    #[serde(default)]
    pub(crate) h3_backward_compatibility: bool,
}

/// The set of connection forwarder settings
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "rt_doc", derive(RuntimeDoc))]
pub enum ForwardProtocolSettings {
    /// A direct forwarder routes a connection directly to its target host
    Direct(DirectForwarderSettings),
    /// A SOCKS5 forwarder routes a connection though a SOCKS5 proxy
    Socks5(Socks5ForwarderSettings),
}

#[derive(Serialize, Deserialize)]
pub struct DirectForwarderSettings {}

#[derive(Serialize, Deserialize)]
#[cfg_attr(feature = "rt_doc", derive(Getter, RuntimeDoc))]
pub struct Socks5ForwarderSettings {
    /// The address of a proxy
    pub(crate) address: SocketAddr,
    /// Whether the extended authentication is enabled
    #[serde(default)]
    pub(crate) extended_auth: bool,
}

pub struct Socks5ForwarderSettingsBuilder {
    settings: Socks5ForwarderSettings,
}

/// The set of enabled client listener codecs
#[derive(Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "rt_doc", derive(RuntimeDoc))]
pub struct ListenProtocolSettings {
    /// HTTP/1.1 listener settings
    #[serde(default)]
    pub http1: Option<Http1Settings>,
    /// HTTP/2 listener settings
    #[serde(default)]
    pub http2: Option<Http2Settings>,
    #[serde(default)]
    /// QUIC / HTTP/3 listener settings
    pub quic: Option<QuicSettings>,
}

/// The ICMP forwarding settings.
/// Setting up this feature requires superuser rights on some systems.
#[derive(Serialize, Deserialize)]
#[cfg_attr(feature = "rt_doc", derive(Getter, RuntimeDoc))]
pub struct IcmpSettings {
    /// The name of a network interface to bind the outbound ICMP socket to
    #[serde(default = "IcmpSettings::default_interface_name")]
    pub(crate) interface_name: String,
    /// Timeout of tunneled ICMP requests
    #[serde(default = "IcmpSettings::default_request_timeout")]
    #[serde(rename = "request_timeout_secs")]
    #[serde(
        deserialize_with = "deserialize_duration_secs",
        serialize_with = "serialize_duration_secs"
    )]
    pub(crate) request_timeout: Duration,
    /// The capacity of the ICMP multiplexer received messages queue.
    /// Decreasing it may cause packet dropping in case the multiplexer cannot keep up the pace.
    /// Increasing it may lead to high memory consumption.
    /// Each client has its own queue.
    #[serde(default = "IcmpSettings::default_message_queue_capacity")]
    pub(crate) recv_message_queue_capacity: usize,
}

/// The metrics gathering request handler settings
#[derive(Serialize, Deserialize)]
#[cfg_attr(feature = "rt_doc", derive(Getter, RuntimeDoc))]
pub struct MetricsSettings {
    /// The address to listen on for settings export requests
    #[serde(default = "MetricsSettings::default_listen_address")]
    pub(crate) address: SocketAddr,
    /// Timeout of a metrics request
    #[serde(default = "MetricsSettings::default_request_timeout")]
    #[serde(rename = "request_timeout_secs")]
    #[serde(
        deserialize_with = "deserialize_duration_secs",
        serialize_with = "serialize_duration_secs"
    )]
    pub(crate) request_timeout: Duration,
    /// Whether to expose per-client metrics labelled with the client username.
    ///
    /// When disabled (the default), only aggregate metrics are exported. When enabled,
    /// additional `*_per_user` series labelled with the authenticated `username` and the
    /// `/clients` endpoint are exposed. Enabling this exposes usernames and client IPs,
    /// so it should only be turned on when the metrics endpoint is adequately protected.
    #[serde(default = "MetricsSettings::default_per_client_metrics")]
    pub(crate) per_client_metrics: bool,
}

/// The set of HTTP/1.1 listener codec settings
#[derive(Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "rt_doc", derive(Getter, RuntimeDoc))]
pub struct Http1Settings {
    /// Buffer size for outgoing traffic
    #[serde(default = "Http1Settings::default_upload_buffer_size")]
    pub(crate) upload_buffer_size: usize,
}

/// The set of HTTP/2 listener codec settings
#[derive(Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "rt_doc", derive(Getter, RuntimeDoc))]
pub struct Http2Settings {
    /// The initial window size (in octets) for connection-level flow control for received data
    #[serde(default = "Http2Settings::default_initial_connection_window_size")]
    pub(crate) initial_connection_window_size: u32,
    /// The initial window size (in octets) for stream-level flow control for received data
    #[serde(default = "Http2Settings::default_initial_stream_window_size")]
    pub(crate) initial_stream_window_size: u32,
    /// The number of streams that the sender permits the receiver to create
    #[serde(default = "Http2Settings::default_max_concurrent_streams")]
    pub(crate) max_concurrent_streams: u32,
    /// The size (in octets) of the largest HTTP/2 frame payload that we are able to accept
    #[serde(default = "Http2Settings::default_max_frame_size")]
    pub(crate) max_frame_size: u32,
    /// The max size of received header frames
    #[serde(default = "Http2Settings::default_header_table_size")]
    pub(crate) header_table_size: u32,
}

/// The set of QUIC listener codec settings
#[derive(Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "rt_doc", derive(Getter, RuntimeDoc))]
pub struct QuicSettings {
    /// The size of UDP payloads that the endpoint is willing to receive. UDP datagrams with
    /// payloads larger than this limit are not likely to be processed.
    #[serde(default = "QuicSettings::default_recv_udp_payload_size")]
    pub(crate) recv_udp_payload_size: usize,
    /// The size of UDP payloads that the endpoint is willing to send
    #[serde(default = "QuicSettings::default_send_udp_payload_size")]
    pub(crate) send_udp_payload_size: usize,
    /// The initial value for the maximum amount of data that can be sent on the connection
    #[serde(default = "QuicSettings::default_initial_max_data")]
    pub(crate) initial_max_data: u64,
    /// The initial flow control limit for locally initiated bidirectional streams
    #[serde(default = "QuicSettings::default_initial_max_stream_data_bidi_local")]
    #[serde(alias = "max_stream_data_bidi_local")]
    pub(crate) initial_max_stream_data_bidi_local: u64,
    /// The initial flow control limit for peer-initiated bidirectional streams
    #[serde(default = "QuicSettings::default_initial_max_stream_data_bidi_remote")]
    #[serde(alias = "max_stream_data_bidi_remote")]
    pub(crate) initial_max_stream_data_bidi_remote: u64,
    /// The initial flow control limit for unidirectional streams
    #[serde(default = "QuicSettings::default_initial_max_stream_data_uni")]
    #[serde(alias = "max_stream_data_uni")]
    pub(crate) initial_max_stream_data_uni: u64,
    /// The initial maximum number of bidirectional streams the endpoint that receives this
    /// transport parameter is permitted to initiate
    #[serde(default = "QuicSettings::default_initial_max_streams_bidi")]
    #[serde(alias = "max_streams_bidi")]
    pub(crate) initial_max_streams_bidi: u64,
    /// The initial maximum number of unidirectional streams the endpoint that receives this
    /// transport parameter is permitted to initiate
    #[serde(default = "QuicSettings::default_initial_max_streams_uni")]
    #[serde(alias = "max_streams_uni")]
    pub(crate) initial_max_streams_uni: u64,
    /// The maximum size of the connection window
    #[serde(default = "QuicSettings::default_max_connection_window")]
    pub(crate) max_connection_window: u64,
    /// The maximum size of the stream window
    #[serde(default = "QuicSettings::default_max_stream_window")]
    pub(crate) max_stream_window: u64,
    /// Disable active connection migration on the address being used during the handshake
    #[serde(default = "QuicSettings::default_disable_active_migration")]
    pub(crate) disable_active_migration: bool,
    /// Enable sending or receiving early data
    #[serde(default = "QuicSettings::default_enable_early_data")]
    pub(crate) enable_early_data: bool,
    /// The capacity of the QUIC multiplexer message queue.
    /// Decreasing it may cause packet dropping in case the multiplexer cannot keep up the pace.
    /// Increasing it may lead to high memory consumption.
    // @todo: separate values for incoming and outgoing?
    #[serde(default = "QuicSettings::default_message_queue_capacity")]
    pub(crate) message_queue_capacity: usize,
}

pub struct SettingsBuilder {
    settings: Settings,
}

pub struct TlsSettingsBuilder {
    settings: TlsHostsSettings,
}

pub struct Http1SettingsBuilder {
    settings: Http1Settings,
}

pub struct Http2SettingsBuilder {
    settings: Http2Settings,
}

pub struct QuicSettingsBuilder {
    settings: QuicSettings,
}

pub struct ReverseProxySettingsBuilder {
    settings: ReverseProxySettings,
}

pub struct IcmpSettingsBuilder {
    settings: IcmpSettings,
}

pub struct MetricsSettingsBuilder {
    settings: MetricsSettings,
}

impl Settings {
    pub fn builder() -> SettingsBuilder {
        SettingsBuilder::new()
    }

    /// Set the engine for connection filtering.
    pub fn with_rules_engine(mut self, rules_engine: rules::RulesEngine) -> Self {
        self.rules_engine = Some(rules_engine);
        self.built = false;
        self
    }

    pub(crate) fn is_built(&self) -> bool {
        self.built
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        if self.listen_address.ip().is_unspecified() && self.listen_address.port() == 0 {
            return Err(ValidationError::ListenAddressNotSet);
        }

        self.reverse_proxy
            .as_ref()
            .map(ReverseProxySettings::validate)
            .transpose()?;

        Self::validate_request_path("ping_path", &self.ping_path)?;
        Self::validate_request_path("speedtest_path", &self.speedtest_path)?;
        Self::validate_request_path_overlaps(&self.ping_path, &self.speedtest_path)?;

        if let Some(subscription) = self.subscription.as_ref() {
            crate::subscription::validate(subscription, self)?;
        }

        if self.listen_protocols.http1.is_none()
            && self.listen_protocols.http2.is_none()
            && self.listen_protocols.quic.is_none()
        {
            return Err(ValidationError::ListenProtocols("Not set".into()));
        }

        // Do not start the endpoint without credentials on a public address
        if self.clients.is_empty() && !self.listen_address.ip().is_loopback() {
            return Err(ValidationError::NoCredentialsOnPublicAddress);
        }

        if !Self::is_valid_auth_failure_status_code(self.auth_failure_status_code) {
            return Err(ValidationError::InvalidAuthFailureStatusCode(
                self.auth_failure_status_code,
            ));
        }

        if let Some(code) = self.non_connect_auth_failure_status_code {
            if !Self::is_valid_auth_failure_status_code(code) {
                return Err(ValidationError::InvalidAuthFailureStatusCode(code));
            }
        }

        Ok(())
    }

    pub fn default_listen_address() -> SocketAddr {
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, 443))
    }

    pub fn default_ipv6_available() -> bool {
        true
    }

    pub fn default_allow_private_network_connections() -> bool {
        false
    }

    pub fn default_tls_handshake_timeout() -> Duration {
        Duration::from_secs(10)
    }

    pub fn default_client_listener_timeout() -> Duration {
        Duration::from_secs(10 * 60)
    }

    pub fn default_connection_establishment_timeout() -> Duration {
        Duration::from_secs(30)
    }

    pub fn default_tcp_connections_timeout() -> Duration {
        Duration::from_secs(604800) // 1 week (match client tcpip module)
    }

    pub fn default_udp_connections_timeout() -> Duration {
        Duration::from_secs(300) // 5 minutes (match client tcpip module)
    }

    pub fn default_speedtest_enable() -> bool {
        false
    }

    pub fn default_speedtest_path() -> Option<String> {
        Some("/speedtest".to_string())
    }

    pub fn default_ping_enable() -> bool {
        false
    }

    pub fn default_ping_path() -> Option<String> {
        Some("/ping".to_string())
    }

    pub fn default_auth_failure_status_code() -> u16 {
        407
    }

    fn is_valid_auth_failure_status_code(code: u16) -> bool {
        matches!(code, 407 | 405 | 404 | 403)
    }

    fn validate_request_path(name: &str, path: &Option<String>) -> Result<(), ValidationError> {
        if let Some(path) = path {
            if path.is_empty() || !path.starts_with('/') {
                return Err(ValidationError::InvalidPath(format!("{name}: {path}")));
            }
        }
        Ok(())
    }

    fn validate_request_path_overlaps(
        left: &Option<String>,
        right: &Option<String>,
    ) -> Result<(), ValidationError> {
        let (Some(left), Some(right)) = (left.as_ref(), right.as_ref()) else {
            return Ok(());
        };
        if left == right || left.starts_with(right) || right.starts_with(left) {
            return Err(ValidationError::InvalidPath(format!(
                "path overlap: {left} vs {right}"
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
impl Default for Settings {
    fn default() -> Self {
        Self {
            listen_address: SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
            ipv6_available: false,
            allow_private_network_connections: true,
            tls_handshake_timeout: Settings::default_tls_handshake_timeout(),
            client_listener_timeout: Settings::default_client_listener_timeout(),
            connection_establishment_timeout: Settings::default_connection_establishment_timeout(),
            tcp_connections_timeout: Settings::default_tcp_connections_timeout(),
            udp_connections_timeout: Settings::default_udp_connections_timeout(),
            forward_protocol: Default::default(),
            clients: Default::default(),
            listen_protocols: ListenProtocolSettings {
                http1: Some(Http1Settings::builder().build()),
                http2: Some(Http2Settings::builder().build()),
                quic: Some(QuicSettings::builder().build()),
            },
            reverse_proxy: None,
            subscription: None,
            icmp: None,
            metrics: Default::default(),
            rules_engine: Some(rules::RulesEngine::default_allow()),
            speedtest_enable: false,
            ping_enable: Settings::default_ping_enable(),
            ping_path: None,
            speedtest_path: None,
            default_max_http2_conns_per_client: None,
            default_max_http3_conns_per_client: None,
            auth_failure_status_code: Settings::default_auth_failure_status_code(),
            non_connect_auth_failure_status_code: None,
            built: false,
        }
    }
}

impl TlsHostsSettings {
    pub fn builder() -> TlsSettingsBuilder {
        TlsSettingsBuilder::new()
    }

    pub fn get_main_hosts(&self) -> &[TlsHostInfo] {
        &self.main_hosts
    }

    pub(crate) fn is_built(&self) -> bool {
        self.built
    }

    fn validate_tls_hosts<'a, Iter>(
        hosts: Iter,
        mut unique_hosts: HashSet<&'a str>,
    ) -> Result<HashSet<&'a str>, String>
    where
        Iter: Iterator<Item = &'a TlsHostInfo>,
    {
        for h in hosts {
            utils::load_certs(&h.cert_chain_path).map_err(|e| {
                format!(
                    "Invalid cert chain: path='{}', error='{}'",
                    h.cert_chain_path, e
                )
            })?;

            utils::read_secret_file(&h.private_key_path)
                .and_then(|pem| utils::parse_private_key(&pem))
                .map_err(|e| {
                    format!("Invalid key: path='{}', error='{}'", h.private_key_path, e)
                })?;

            if !unique_hosts.insert(&h.hostname) {
                return Err(format!("Hostname must be unique: {}", h.hostname));
            }
        }

        Ok(unique_hosts)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        if self.main_hosts.is_empty() {
            return Err(ValidationError::MainTlsHostInfo("Not set".to_string()));
        }

        let hosts = Self::validate_tls_hosts(self.main_hosts.iter(), HashSet::new())
            .map_err(ValidationError::MainTlsHostInfo)?;
        let hosts = Self::validate_tls_hosts(self.ping_hosts.iter(), hosts)
            .map_err(ValidationError::PingTlsHostInfo)?;
        let hosts = Self::validate_tls_hosts(self.speedtest_hosts.iter(), hosts)
            .map_err(ValidationError::SpeedTlsHostInfo)?;
        let hosts = Self::validate_tls_hosts(self.reverse_proxy_hosts.iter(), hosts)
            .map_err(ValidationError::ReverseProxy)?;
        Self::validate_tls_hosts(self.subscription_hosts.iter(), hosts)
            .map_err(ValidationError::Subscription)?;

        Ok(())
    }
}

impl Socks5ForwarderSettings {
    pub fn builder() -> Socks5ForwarderSettingsBuilder {
        Socks5ForwarderSettingsBuilder::new()
    }
}

impl Http1Settings {
    pub fn builder() -> Http1SettingsBuilder {
        Http1SettingsBuilder::new()
    }

    pub fn default_upload_buffer_size() -> usize {
        32 * 1024
    }
}

impl Http2Settings {
    pub fn builder() -> Http2SettingsBuilder {
        Http2SettingsBuilder::new()
    }

    pub fn default_initial_connection_window_size() -> u32 {
        8 * 1024 * 1024
    }

    pub fn default_initial_stream_window_size() -> u32 {
        128 * 1024 // Chrome constant
    }

    pub fn default_max_concurrent_streams() -> u32 {
        1000 // Chrome constant
    }

    pub fn default_max_frame_size() -> u32 {
        1 << 14 // Firefox constant
    }

    pub fn default_header_table_size() -> u32 {
        65536
    }
}

impl QuicSettings {
    pub fn builder() -> QuicSettingsBuilder {
        QuicSettingsBuilder::new()
    }

    pub fn default_recv_udp_payload_size() -> usize {
        1350
    }

    pub fn default_send_udp_payload_size() -> usize {
        1350
    }

    pub fn default_initial_max_data() -> u64 {
        100 * 1024 * 1024
    }

    pub fn default_initial_max_stream_data_bidi_local() -> u64 {
        1024 * 1024
    }

    pub fn default_initial_max_stream_data_bidi_remote() -> u64 {
        1024 * 1024
    }

    pub fn default_initial_max_stream_data_uni() -> u64 {
        1024 * 1024
    }

    pub fn default_initial_max_streams_bidi() -> u64 {
        4 * 1024
    }

    pub fn default_initial_max_streams_uni() -> u64 {
        4 * 1024
    }

    pub fn default_max_connection_window() -> u64 {
        24 * 1024 * 1024
    }

    pub fn default_max_stream_window() -> u64 {
        16 * 1024 * 1024
    }

    pub fn default_disable_active_migration() -> bool {
        true
    }

    pub fn default_enable_early_data() -> bool {
        true
    }

    pub fn default_message_queue_capacity() -> usize {
        4 * 1024
    }
}

impl ReverseProxySettings {
    pub fn builder() -> ReverseProxySettingsBuilder {
        ReverseProxySettingsBuilder::new()
    }

    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.server_address.port() == 0 {
            return Err(ValidationError::ReverseProxy(
                "Server address is not set".to_string(),
            ));
        }

        if self.path_mask.is_empty() || !self.path_mask.starts_with('/') {
            return Err(ValidationError::ReverseProxy(format!(
                "Invalid path mask: {}",
                self.path_mask
            )));
        }

        Ok(())
    }
}

impl IcmpSettings {
    pub fn builder() -> IcmpSettingsBuilder {
        IcmpSettingsBuilder::new()
    }

    pub fn default_interface_name() -> String {
        if cfg!(target_os = "linux") {
            "eth0"
        } else {
            "en0"
        }
        .into()
    }

    pub fn default_request_timeout() -> Duration {
        Duration::from_secs(3)
    }

    pub fn default_message_queue_capacity() -> usize {
        256
    }
}

impl MetricsSettings {
    pub fn builder() -> MetricsSettingsBuilder {
        MetricsSettingsBuilder::new()
    }

    pub fn default_listen_address() -> SocketAddr {
        (Ipv4Addr::LOCALHOST, 1987).into()
    }

    pub fn default_request_timeout() -> Duration {
        Duration::from_secs(3)
    }

    pub fn default_per_client_metrics() -> bool {
        false
    }
}

impl Default for MetricsSettings {
    fn default() -> Self {
        Self {
            address: MetricsSettings::default_listen_address(),
            request_timeout: MetricsSettings::default_request_timeout(),
            per_client_metrics: MetricsSettings::default_per_client_metrics(),
        }
    }
}

impl SettingsBuilder {
    fn new() -> Self {
        Self {
            settings: Settings {
                listen_address: Settings::default_listen_address(),
                ipv6_available: Settings::default_ipv6_available(),
                allow_private_network_connections:
                    Settings::default_allow_private_network_connections(),
                tls_handshake_timeout: Settings::default_tls_handshake_timeout(),
                client_listener_timeout: Settings::default_client_listener_timeout(),
                connection_establishment_timeout:
                    Settings::default_connection_establishment_timeout(),
                tcp_connections_timeout: Settings::default_tcp_connections_timeout(),
                udp_connections_timeout: Settings::default_udp_connections_timeout(),
                forward_protocol: Default::default(),
                listen_protocols: Default::default(),
                clients: Default::default(),
                reverse_proxy: None,
                subscription: None,
                icmp: None,
                metrics: Default::default(),
                rules_engine: Some(rules::RulesEngine::default_allow()),
                speedtest_enable: Settings::default_speedtest_enable(),
                ping_enable: Settings::default_ping_enable(),
                ping_path: Settings::default_ping_path(),
                speedtest_path: Settings::default_speedtest_path(),
                default_max_http2_conns_per_client: None,
                default_max_http3_conns_per_client: None,
                auth_failure_status_code: Settings::default_auth_failure_status_code(),
                non_connect_auth_failure_status_code: None,
                built: true,
            },
        }
    }

    /// Finalize [`Settings`]
    pub fn build(self) -> Result<Settings, ValidationError> {
        self.settings.validate()?;

        Ok(self.settings)
    }

    /// Set the address to listen on
    pub fn listen_address<A: ToSocketAddrs>(mut self, addr: A) -> io::Result<Self> {
        self.settings.listen_address = addr
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| io::Error::other("Address is parsed to empty list"))?;
        Ok(self)
    }

    /// Set the reverse proxy settings.
    /// With this one set up the endpoint does TLS termination on such connections and
    /// translates HTTP/x traffic into HTTP/1.1 protocol towards the server and back
    /// into original HTTP/x towards the client. Like this:
    ///
    /// ```(client) TLS(HTTP/x) <--(endpoint)--> (server) HTTP/1.1```
    ///
    /// The translated HTTP/1.1 requests have the custom header `X-Original-Protocol`
    /// appended. For now, its value can be either `HTTP1`, or `HTTP3`.
    /// TLS hosts for the reverse proxy channel are configured through [`TlsHostsSettings`].
    pub fn reverse_proxy(mut self, settings: ReverseProxySettings) -> Self {
        self.settings.reverse_proxy = Some(settings);
        self
    }

    /// Set the subscription endpoint settings.
    pub fn subscription(mut self, settings: SubscriptionSettings) -> Self {
        self.settings.subscription = Some(settings);
        self
    }

    /// Set IPv6 availability
    pub fn ipv6_available(mut self, v: bool) -> Self {
        self.settings.ipv6_available = v;
        self
    }

    /// Allow/disallow connections to private network of the endpoint
    pub fn allow_private_network_connections(mut self, v: bool) -> Self {
        self.settings.allow_private_network_connections = v;
        self
    }

    /// Set timeout of TLS handshake
    pub fn tls_handshake_timeout(mut self, v: Duration) -> Self {
        self.settings.tls_handshake_timeout = v;
        self
    }

    /// Set timeout of client listener
    pub fn client_listener_timeout(mut self, v: Duration) -> Self {
        self.settings.client_listener_timeout = v;
        self
    }

    /// Set timeout of outgoing connection establishment.
    /// For example, it is related to client's connection requests.
    pub fn connection_establishment_timeout(mut self, v: Duration) -> Self {
        self.settings.connection_establishment_timeout = v;
        self
    }

    /// Set timeout of tunneled TCP connections
    pub fn tcp_connections_timeout(mut self, v: Duration) -> Self {
        self.settings.tcp_connections_timeout = v;
        self
    }

    /// Set timeout of tunneled UDP "connections"
    pub fn udp_connections_timeout(mut self, v: Duration) -> Self {
        self.settings.udp_connections_timeout = v;
        self
    }

    /// Set the forwarder codec settings
    pub fn forwarder_settings(mut self, settings: ForwardProtocolSettings) -> Self {
        self.settings.forward_protocol = settings;
        self
    }

    /// Set the listener codec settings
    pub fn listen_protocols(mut self, settings: ListenProtocolSettings) -> Self {
        self.settings.listen_protocols = settings;
        self
    }

    /// Set the client authenticator
    pub fn clients(mut self, x: Vec<Client>) -> Self {
        self.settings.clients = x;
        self
    }

    /// Set the ICMP forwarder settings
    pub fn icmp(mut self, x: IcmpSettings) -> Self {
        self.settings.icmp = Some(x);
        self
    }

    /// Set the metrics request listener settings
    pub fn metrics(mut self, x: MetricsSettings) -> Self {
        self.settings.metrics = Some(x);
        self
    }

    /// Set the rules engine for connection filtering
    pub fn rules_engine(mut self, x: rules::RulesEngine) -> Self {
        self.settings.rules_engine = Some(x);
        self
    }

    /// Set whether speedtest is available
    pub fn speedtest_enable(mut self, x: bool) -> Self {
        self.settings.speedtest_enable = x;
        self
    }

    /// Set the default maximum HTTP/2 connections per client credentials
    pub fn default_max_http2_conns_per_client(mut self, x: Option<u32>) -> Self {
        self.settings.default_max_http2_conns_per_client = x;
        self
    }

    /// Set the default maximum HTTP/3 connections per client credentials
    pub fn default_max_http3_conns_per_client(mut self, x: Option<u32>) -> Self {
        self.settings.default_max_http3_conns_per_client = x;
        self
    }

    /// Set the HTTP status code for authentication failures on CONNECT requests (407, 405, 404, or 403)
    pub fn auth_failure_status_code(mut self, x: u16) -> Self {
        self.settings.auth_failure_status_code = x;
        self
    }

    /// Set the HTTP status code for authentication failures on non-CONNECT requests (407, 405, 404, or 403)
    pub fn non_connect_auth_failure_status_code(mut self, x: Option<u16>) -> Self {
        self.settings.non_connect_auth_failure_status_code = x;
        self
    }

    /// Set whether ping is available
    pub fn ping_enable(mut self, x: bool) -> Self {
        self.settings.ping_enable = x;
        self
    }

    /// Set path prefix for ping requests on main hosts
    pub fn ping_path<S: Into<String>>(mut self, path: S) -> Self {
        self.settings.ping_path = Some(path.into());
        self
    }

    /// Set path prefix for speedtest requests on main hosts
    pub fn speedtest_path<S: Into<String>>(mut self, path: S) -> Self {
        self.settings.speedtest_path = Some(path.into());
        self
    }
}

impl TlsSettingsBuilder {
    fn new() -> Self {
        Self {
            settings: TlsHostsSettings {
                main_hosts: Default::default(),
                ping_hosts: Default::default(),
                speedtest_hosts: Default::default(),
                reverse_proxy_hosts: Default::default(),
                subscription_hosts: Default::default(),
                built: true,
            },
        }
    }

    /// Finalize [`TlsHostsSettings`]
    pub fn build(self) -> Result<TlsHostsSettings, ValidationError> {
        self.settings.validate()?;
        Ok(self.settings)
    }

    /// Set the main TLS hosts.
    /// Used for traffic tunneling and service requests handling.
    pub fn main_hosts(mut self, hosts: Vec<TlsHostInfo>) -> Self {
        self.settings.main_hosts = hosts;
        self
    }

    /// Set the TLS hosts for HTTPS pinging.
    /// With this one set up the endpoint responds with `200 OK` to HTTPS `GET` requests
    /// to the specified domains.
    pub fn ping_hosts(mut self, hosts: Vec<TlsHostInfo>) -> Self {
        self.settings.ping_hosts = hosts;
        self
    }

    /// Set the TLS hosts for speed testing.
    /// With this one set up the endpoint accepts connections to the specified hosts and
    /// handles HTTP requests in the following way:
    ///     * `GET` requests with `/Nmb.bin` path (where `N` is 1 to 100, e.g. `/100mb.bin`)
    ///       are considered as download speedtest transferring `N` megabytes to a client
    ///     * `POST` requests with `/upload.html` path and `Content-Length: N`
    ///       are considered as upload speedtest receiving `N` bytes from a client,
    ///       where `N` is up to 120 * 1024 * 1024 bytes
    pub fn speedtest_hosts(mut self, hosts: Vec<TlsHostInfo>) -> Self {
        self.settings.speedtest_hosts = hosts;
        self
    }

    /// The TLS hosts for the connections must be forwarded to the reverse proxy
    /// (see [`self::Settings::reverse_proxy`]). Only makes sense if the reverse proxy
    /// is set up, otherwise it is ignored.
    pub fn reverse_proxy_hosts(mut self, hosts: Vec<TlsHostInfo>) -> Self {
        self.settings.reverse_proxy_hosts = hosts;
        self
    }

    /// Set the TLS hosts for serving the subscription JSON.
    /// Only makes sense if the subscription is set up.
    pub fn subscription_hosts(mut self, hosts: Vec<TlsHostInfo>) -> Self {
        self.settings.subscription_hosts = hosts;
        self
    }
}

impl Socks5ForwarderSettingsBuilder {
    fn new() -> Self {
        Self {
            settings: Socks5ForwarderSettings {
                address: SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
                extended_auth: false,
            },
        }
    }

    /// Finalize [`Socks5ForwarderSettings`]
    pub fn build(self) -> Socks5BuilderResult<Socks5ForwarderSettings> {
        if self.settings.address.ip().is_unspecified() {
            return Err(Socks5Error::AddressNotSet);
        }

        Ok(self.settings)
    }

    /// Set the SOCKS proxy address
    pub fn server_address<A: ToSocketAddrs>(mut self, v: A) -> io::Result<Self> {
        self.settings.address = v
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| io::Error::other("Address is parsed to empty list"))?;
        Ok(self)
    }

    /// Enable/disable extended authentication.
    /// See README for details.
    pub fn extended_auth(mut self, v: bool) -> Self {
        self.settings.extended_auth = v;
        self
    }
}

impl Http1SettingsBuilder {
    fn new() -> Self {
        Self {
            settings: Http1Settings {
                upload_buffer_size: Http1Settings::default_upload_buffer_size(),
            },
        }
    }

    /// Finalize [`Http1Settings`]
    pub fn build(self) -> Http1Settings {
        self.settings
    }
}

impl Http2SettingsBuilder {
    fn new() -> Self {
        Self {
            settings: Http2Settings {
                initial_connection_window_size:
                    Http2Settings::default_initial_connection_window_size(),
                initial_stream_window_size: Http2Settings::default_initial_stream_window_size(),
                max_concurrent_streams: Http2Settings::default_max_concurrent_streams(),
                max_frame_size: Http2Settings::default_max_frame_size(),
                header_table_size: Http2Settings::default_header_table_size(),
            },
        }
    }

    /// Finalize [`Http2Settings`]
    pub fn build(self) -> Http2Settings {
        self.settings
    }

    /// Set the initial window size (in octets) for connection-level flow control for received data
    pub fn initial_connection_window_size(mut self, v: u32) -> Self {
        self.settings.initial_connection_window_size = v;
        self
    }

    /// Set the initial window size (in octets) for stream-level flow control for received data
    pub fn initial_stream_window_size(mut self, v: u32) -> Self {
        self.settings.initial_stream_window_size = v;
        self
    }

    /// Set the maximum number of concurrent streams
    pub fn max_concurrent_streams(mut self, v: u32) -> Self {
        self.settings.max_concurrent_streams = v;
        self
    }

    /// Set the size (in octets) of the largest HTTP/2 frame payload that we are able to accept
    pub fn max_frame_size(mut self, v: u32) -> Self {
        self.settings.max_frame_size = v;
        self
    }

    /// Set the max size of received header frames
    pub fn header_table_size(mut self, v: u32) -> Self {
        self.settings.header_table_size = v;
        self
    }
}

impl QuicSettingsBuilder {
    fn new() -> Self {
        Self {
            settings: QuicSettings {
                recv_udp_payload_size: QuicSettings::default_recv_udp_payload_size(),
                send_udp_payload_size: QuicSettings::default_send_udp_payload_size(),
                initial_max_data: QuicSettings::default_initial_max_data(),
                initial_max_stream_data_bidi_local:
                    QuicSettings::default_initial_max_stream_data_bidi_local(),
                initial_max_stream_data_bidi_remote:
                    QuicSettings::default_initial_max_stream_data_bidi_remote(),
                initial_max_stream_data_uni: QuicSettings::default_initial_max_stream_data_uni(),
                initial_max_streams_bidi: QuicSettings::default_initial_max_streams_bidi(),
                initial_max_streams_uni: QuicSettings::default_initial_max_streams_uni(),
                max_connection_window: QuicSettings::default_max_connection_window(),
                max_stream_window: QuicSettings::default_max_stream_window(),
                disable_active_migration: QuicSettings::default_disable_active_migration(),
                enable_early_data: QuicSettings::default_enable_early_data(),
                message_queue_capacity: QuicSettings::default_message_queue_capacity(),
            },
        }
    }

    /// Finalize [`QuicSettings`]
    pub fn build(self) -> QuicSettings {
        self.settings
    }

    /// Set the `max_udp_payload_size transport` parameter
    pub fn recv_udp_payload_size(mut self, v: usize) -> Self {
        self.settings.recv_udp_payload_size = v;
        self
    }

    /// Set the maximum outgoing UDP payload size
    pub fn send_udp_payload_size(mut self, v: usize) -> Self {
        self.settings.send_udp_payload_size = v;
        self
    }

    /// Set the `initial_max_data` transport parameter
    pub fn initial_max_data(mut self, v: u64) -> Self {
        self.settings.initial_max_data = v;
        self
    }

    /// Set the `initial_max_stream_data_bidi_local` transport parameter
    pub fn max_stream_data_bidi_local(mut self, v: u64) -> Self {
        self.settings.initial_max_stream_data_bidi_local = v;
        self
    }

    /// Set the `initial_max_stream_data_bidi_remote` transport parameter
    pub fn max_stream_data_bidi_remote(mut self, v: u64) -> Self {
        self.settings.initial_max_stream_data_bidi_remote = v;
        self
    }

    /// Set the `initial_max_stream_data_uni` transport parameter
    pub fn max_stream_data_uni(mut self, v: u64) -> Self {
        self.settings.initial_max_stream_data_uni = v;
        self
    }

    /// Set the `initial_max_streams_bidi` transport parameter
    pub fn max_streams_bidi(mut self, v: u64) -> Self {
        self.settings.initial_max_streams_bidi = v;
        self
    }

    /// Set the `initial_max_streams_uni` transport parameter
    pub fn max_streams_uni(mut self, v: u64) -> Self {
        self.settings.initial_max_streams_uni = v;
        self
    }

    /// Set the maximum size of the connection window
    pub fn max_connection_window(mut self, v: u64) -> Self {
        self.settings.max_connection_window = v;
        self
    }

    /// Set the maximum size of the stream window
    pub fn max_stream_window(mut self, v: u64) -> Self {
        self.settings.max_stream_window = v;
        self
    }

    /// Set the `disable_active_migration` transport parameter
    pub fn disable_active_migration(mut self, v: bool) -> Self {
        self.settings.disable_active_migration = v;
        self
    }

    /// Enable receiving early data
    pub fn enable_early_data(mut self, v: bool) -> Self {
        self.settings.enable_early_data = v;
        self
    }

    /// Set the capacity of the QUIC multiplexer message queue
    pub fn message_queue_capacity(mut self, v: usize) -> Self {
        self.settings.message_queue_capacity = v;
        self
    }
}

impl ReverseProxySettingsBuilder {
    fn new() -> Self {
        Self {
            settings: ReverseProxySettings {
                server_address: (Ipv4Addr::UNSPECIFIED, 0).into(),
                path_mask: Default::default(),
                h3_backward_compatibility: false,
            },
        }
    }

    /// Finalize [`ReverseProxySettings`]
    pub fn build(self) -> Result<ReverseProxySettings, ValidationError> {
        self.settings.validate()?;
        Ok(self.settings)
    }

    /// Set the proxy server address
    pub fn server_address<A: ToSocketAddrs>(mut self, v: A) -> io::Result<Self> {
        self.settings.server_address = v
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| io::Error::other("Address is parsed to empty list"))?;
        Ok(self)
    }

    /// Connections to [the main hosts](TlsHostsSettings.main_hosts) with
    /// paths starting with this mask are routed to the reverse proxy server.
    /// MUST start with slash.
    pub fn path_mask(mut self, v: String) -> Self {
        self.settings.path_mask = v;
        self
    }

    /// With this one set to `true` the endpoint overrides the HTTP method while
    /// translating an HTTP3 request to HTTP1 in case the request has the `GET` method
    /// and its path is `/` or matches [`ReverseProxySettings.path_mask`]
    pub fn h3_backward_compatibility(mut self, v: bool) -> Self {
        self.settings.h3_backward_compatibility = v;
        self
    }
}

impl IcmpSettingsBuilder {
    fn new() -> Self {
        Self {
            settings: IcmpSettings {
                interface_name: Default::default(),
                request_timeout: IcmpSettings::default_request_timeout(),
                recv_message_queue_capacity: IcmpSettings::default_message_queue_capacity(),
            },
        }
    }

    /// Set the interface name to bind the socket to
    pub fn interface_name<S: ToString>(mut self, v: S) -> Self {
        self.settings.interface_name = v.to_string();
        self
    }

    /// Set the ICMP request timeout
    pub fn request_timeout(mut self, v: Duration) -> Self {
        self.settings.request_timeout = v;
        self
    }

    /// Set the capacity of the ICMP multiplexer received messages queue
    pub fn recv_message_queue_capacity(mut self, v: usize) -> Self {
        self.settings.recv_message_queue_capacity = v;
        self
    }

    /// Finalize [`IcmpSettings`]
    pub fn build(self) -> Result<IcmpSettings, ValidationError> {
        Ok(self.settings)
    }
}

impl MetricsSettingsBuilder {
    fn new() -> Self {
        Self {
            settings: Default::default(),
        }
    }

    /// Set the address to listen on for settings export requests
    pub fn listen_address<A: ToSocketAddrs>(mut self, addr: A) -> io::Result<Self> {
        self.settings.address = addr
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| io::Error::other("Address is parsed to empty list"))?;
        Ok(self)
    }

    /// Set the metrics request timeout
    pub fn request_timeout(mut self, v: Duration) -> Self {
        self.settings.request_timeout = v;
        self
    }

    /// Enable or disable per-client metrics labeled with the client username
    pub fn per_client_metrics(mut self, v: bool) -> Self {
        self.settings.per_client_metrics = v;
        self
    }

    /// Finalize [`MetricsSettings`]
    pub fn build(self) -> Result<MetricsSettings, ValidationError> {
        Ok(self.settings)
    }
}

impl Default for ForwardProtocolSettings {
    fn default() -> Self {
        ForwardProtocolSettings::Direct(DirectForwarderSettings {})
    }
}

fn validate_file_path(path: &str) -> io::Result<()> {
    match std::fs::metadata(Path::new(path))? {
        m if m.is_file() => Ok(()),
        _ => Err(io::Error::other("Not a file")),
    }
}

fn deserialize_duration_secs<'de, D>(deserializer: D) -> Result<Duration, D::Error>
where
    D: serde::de::Deserializer<'de>,
{
    struct Visitor;

    impl serde::de::Visitor<'_> for Visitor {
        type Value = u64;

        fn expecting(&self, formatter: &mut Formatter) -> std::fmt::Result {
            write!(formatter, "an unsigned integer")
        }

        // toml parser library converts unsigned integers to signed
        fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            (v >= 0)
                .then_some(v as u64)
                .ok_or_else(|| E::invalid_type(serde::de::Unexpected::Signed(v), &Visitor {}))
        }
    }

    let x = deserializer.deserialize_u64(Visitor)?;
    Ok(Duration::from_secs(x))
}

fn serialize_duration_secs<S>(x: &Duration, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::ser::Serializer,
{
    serializer.serialize_u64(x.as_secs())
}

fn deserialize_file_path<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::de::Deserializer<'de>,
{
    struct Visitor;

    impl serde::de::Visitor<'_> for Visitor {
        type Value = String;

        fn expecting(&self, formatter: &mut Formatter) -> std::fmt::Result {
            write!(formatter, "a path to an existent accessible file")
        }

        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            validate_file_path(v).map(|_| v.to_string()).map_err(|e| {
                E::invalid_value(
                    serde::de::Unexpected::Other(&format!("path={} error={}", v, e)),
                    &Visitor {},
                )
            })
        }
    }

    deserializer.deserialize_str(Visitor)
}

fn deserialize_clients<'de, D>(deserializer: D) -> Result<Vec<Client>, D::Error>
where
    D: serde::de::Deserializer<'de>,
{
    let path = deserialize_file_path(deserializer)?;

    let content = utils::read_secret_file(&path).map_err(|e| {
        serde::de::Error::invalid_value(
            serde::de::Unexpected::Other(&format!("Couldn't read file: path={} error={}", path, e)),
            &"A readable file",
        )
    })?;

    let clients: Document = content.parse().map_err(|e| {
        serde::de::Error::invalid_value(
            serde::de::Unexpected::Other(&format!(
                "Couldn't parse file: path={} error={}",
                path, e
            )),
            &"A TOML-formatted file",
        )
    })?;

    let res: Vec<Client> = clients
        .get("client")
        .and_then(Item::as_array_of_tables)
        .ok_or(serde::de::Error::invalid_value(
            serde::de::Unexpected::Other("Not an array of clients"),
            &"An array of clients",
        ))?
        .iter()
        .enumerate()
        .map(|(idx, x)| {
            let username = demangle_toml_string(x["username"].to_string());
            let password = demangle_toml_string(x["password"].to_string());

            if username.is_empty() {
                return Err(serde::de::Error::custom(format!(
                    "Client #{}: username cannot be empty",
                    idx + 1
                )));
            }
            if password.is_empty() {
                return Err(serde::de::Error::custom(format!(
                    "Client #{}: password cannot be empty",
                    idx + 1
                )));
            }

            let max_http2_conns = x
                .get("max_http2_conns")
                .and_then(Item::as_integer)
                .and_then(|v| u32::try_from(v).ok());
            let max_http3_conns = x
                .get("max_http3_conns")
                .and_then(Item::as_integer)
                .and_then(|v| u32::try_from(v).ok());

            Ok(Client {
                username,
                password,
                max_http2_conns,
                max_http3_conns,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;

    Ok(res)
}

fn deserialize_rules<'de, D>(deserializer: D) -> Result<Option<rules::RulesEngine>, D::Error>
where
    D: serde::de::Deserializer<'de>,
{
    let path = deserialize_file_path(deserializer)?;

    let read_error =
        |e| serde::de::Error::custom(format!("Couldn't read rules file '{}': {}", path, e));
    let mut file = utils::open_locked_file(Path::new(&path), false).map_err(read_error)?;
    let mut content = String::new();
    file.read_to_string(&mut content).map_err(read_error)?;

    let rules_config = content
        .parse::<Document>()
        .map_err(toml_edit::de::Error::from)
        .and_then(rules::RulesConfig::from_toml_document)
        .map_err(|e| {
            serde::de::Error::custom(format!(
                "Couldn't parse rules file '{}': {}",
                path,
                e.message()
            ))
        })?;

    rules_config
        .validate()
        .map_err(|e| serde::de::Error::custom(format!("Invalid rules file '{}': {}", path, e)))?;

    if rules_config
        .rule
        .iter()
        .any(|rule| rule.client_random_auth_key.is_some())
    {
        utils::warn_if_insecure_permissions(&file, &path);
    }

    Ok(Some(rules::RulesEngine::from_config(rules_config)))
}

fn demangle_toml_string(x: String) -> String {
    x.replace('"', "").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_rules_engine_requires_settings_validation() {
        let settings = Settings::builder()
            .listen_address((Ipv4Addr::LOCALHOST, 8443))
            .unwrap()
            .listen_protocols(Settings::default().listen_protocols)
            .build()
            .unwrap();
        assert!(settings.is_built());
        let settings = settings.with_rules_engine(rules::RulesEngine::default_allow());
        assert!(!settings.is_built());
    }

    #[test]
    fn default_auth_failure_status_code_is_407() {
        let settings = Settings::default();
        assert_eq!(settings.auth_failure_status_code, 407);
    }

    #[test]
    fn auth_failure_status_code_407_valid() {
        let mut settings = Settings::default();
        settings.auth_failure_status_code = 407;
        settings.listen_address = (Ipv4Addr::LOCALHOST, 8443).into();
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn auth_failure_status_code_405_valid() {
        let mut settings = Settings::default();
        settings.auth_failure_status_code = 405;
        settings.listen_address = (Ipv4Addr::LOCALHOST, 8443).into();
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn auth_failure_status_code_404_valid() {
        let mut settings = Settings::default();
        settings.auth_failure_status_code = 404;
        settings.listen_address = (Ipv4Addr::LOCALHOST, 8443).into();
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn auth_failure_status_code_403_valid() {
        let mut settings = Settings::default();
        settings.auth_failure_status_code = 403;
        settings.listen_address = (Ipv4Addr::LOCALHOST, 8443).into();
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn auth_failure_status_code_200_invalid() {
        let mut settings = Settings::default();
        settings.auth_failure_status_code = 200;
        settings.listen_address = (Ipv4Addr::LOCALHOST, 8443).into();
        let err = settings.validate().unwrap_err();
        assert!(matches!(
            err,
            ValidationError::InvalidAuthFailureStatusCode(200)
        ));
    }

    #[test]
    fn non_connect_auth_failure_status_code_none_valid() {
        let mut settings = Settings::default();
        settings.non_connect_auth_failure_status_code = None;
        settings.listen_address = (Ipv4Addr::LOCALHOST, 8443).into();
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn non_connect_auth_failure_status_code_404_valid() {
        let mut settings = Settings::default();
        settings.non_connect_auth_failure_status_code = Some(404);
        settings.listen_address = (Ipv4Addr::LOCALHOST, 8443).into();
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn non_connect_auth_failure_status_code_200_invalid() {
        let mut settings = Settings::default();
        settings.non_connect_auth_failure_status_code = Some(200);
        settings.listen_address = (Ipv4Addr::LOCALHOST, 8443).into();
        let err = settings.validate().unwrap_err();
        assert!(matches!(
            err,
            ValidationError::InvalidAuthFailureStatusCode(200)
        ));
    }

    fn tls_host(name: &str, path: &str) -> TlsHostInfo {
        TlsHostInfo {
            hostname: name.to_string(),
            cert_chain_path: path.to_string(),
            private_key_path: path.to_string(),
            allowed_sni: vec![],
        }
    }

    #[test]
    fn parse_subscription_hosts_absent_is_empty() {
        let file = crate::utils::make_test_cert_key_file();
        let path = file.path().to_str().unwrap();
        let hosts: TlsHostsSettings = toml::from_str(&format!(
            "[[main_hosts]]\nhostname = \"vpn.example.com\"\n\
             cert_chain_path = \"{path}\"\nprivate_key_path = \"{path}\"\n"
        ))
        .unwrap();
        assert!(hosts.subscription_hosts.is_empty());
    }

    #[test]
    fn parse_subscription_hosts_reads_entry() {
        let file = crate::utils::make_test_cert_key_file();
        let path = file.path().to_str().unwrap();
        let hosts: TlsHostsSettings = toml::from_str(&format!(
            "[[main_hosts]]\nhostname = \"vpn.example.com\"\n\
             cert_chain_path = \"{path}\"\nprivate_key_path = \"{path}\"\n\
             [[subscription_hosts]]\nhostname = \"sub.example.com\"\n\
             cert_chain_path = \"{path}\"\nprivate_key_path = \"{path}\"\n"
        ))
        .unwrap();

        let host = &hosts.subscription_hosts[0];
        assert_eq!(host.hostname, "sub.example.com");
        assert_eq!(host.cert_chain_path, path);
        assert_eq!(host.private_key_path, path);
    }

    #[test]
    fn tls_settings_builder_sets_subscription_hosts() {
        let file = crate::utils::make_test_cert_key_file();
        let path = file.path().to_str().unwrap();
        let hosts = TlsHostsSettings::builder()
            .main_hosts(vec![tls_host("vpn.example.com", path)])
            .subscription_hosts(vec![tls_host("sub.example.com", path)])
            .build()
            .unwrap();

        assert_eq!(hosts.subscription_hosts.len(), 1);
        assert_eq!(hosts.subscription_hosts[0].hostname, "sub.example.com");
    }

    #[test]
    fn validate_rejects_duplicate_hostname_between_main_and_subscription_hosts() {
        let file = crate::utils::make_test_cert_key_file();
        let path = file.path().to_str().unwrap();
        let hosts: TlsHostsSettings = toml::from_str(&format!(
            "[[main_hosts]]\nhostname = \"vpn.example.com\"\n\
             cert_chain_path = \"{path}\"\nprivate_key_path = \"{path}\"\n\
             [[subscription_hosts]]\nhostname = \"vpn.example.com\"\n\
             cert_chain_path = \"{path}\"\nprivate_key_path = \"{path}\"\n"
        ))
        .unwrap();

        match hosts.validate().unwrap_err() {
            ValidationError::Subscription(message) => {
                assert!(message.contains("vpn.example.com"));
            }
            other => panic!("Unexpected error: {:?}", other),
        }
    }

    #[test]
    fn validate_rejects_duplicate_hostname_within_subscription_hosts() {
        let file = crate::utils::make_test_cert_key_file();
        let path = file.path().to_str().unwrap();
        let hosts: TlsHostsSettings = toml::from_str(&format!(
            "[[main_hosts]]\nhostname = \"vpn.example.com\"\n\
             cert_chain_path = \"{path}\"\nprivate_key_path = \"{path}\"\n\
             [[subscription_hosts]]\nhostname = \"sub.example.com\"\n\
             cert_chain_path = \"{path}\"\nprivate_key_path = \"{path}\"\n\
             [[subscription_hosts]]\nhostname = \"sub.example.com\"\n\
             cert_chain_path = \"{path}\"\nprivate_key_path = \"{path}\"\n"
        ))
        .unwrap();

        match hosts.validate().unwrap_err() {
            ValidationError::Subscription(message) => {
                assert!(message.contains("sub.example.com"));
            }
            other => panic!("Unexpected error: {:?}", other),
        }
    }

    #[test]
    fn validate_checks_subscription_section() {
        let mut settings = Settings::default();
        settings.listen_address = (Ipv4Addr::LOCALHOST, 8443).into();
        settings.subscription = Some(SubscriptionSettings {
            address: Some("no-port".to_string()),
            ..Default::default()
        });

        assert!(matches!(
            settings.validate().unwrap_err(),
            ValidationError::Subscription(_)
        ));
    }

    fn parse_settings_with_rules(rules_path: &Path) -> Result<Settings, String> {
        let escaped = rules_path.to_string_lossy().replace('\\', "\\\\");
        toml::from_str::<Settings>(&format!(
            "listen_address = \"127.0.0.1:8443\"\nrules_file = \"{}\"\n[listen_protocols]\n",
            escaped
        ))
        .map_err(|e| e.to_string())
    }

    fn parse_settings_rules_error(rules_path: &Path) -> String {
        match parse_settings_with_rules(rules_path) {
            Ok(_) => panic!("expected rules file error"),
            Err(e) => e,
        }
    }

    fn write_rules_file(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rules.toml");
        std::fs::write(&path, content).unwrap();
        (dir, path)
    }

    #[cfg(unix)]
    #[test]
    fn insecure_secret_permissions_do_not_block_loading_or_change_modes() {
        use std::fs::{self, Permissions};
        use std::os::unix::fs::PermissionsExt;

        let (dir, rules) = write_rules_file(
            "[[rule]]\nclient_random_auth_key = \"00112233445566778899aabbccddeeff\"\naction = \"allow\"\n",
        );
        let users = dir.path().join("users.toml");
        fs::write(
            &users,
            "[[client]]\nusername = \"test\"\npassword = \"test\"\n",
        )
        .unwrap();
        let pem = crate::utils::make_test_cert_key_file();
        let files = [users.as_path(), rules.as_path(), pem.path()];
        for file in files {
            fs::set_permissions(file, Permissions::from_mode(0o666)).unwrap();
        }

        let settings: Settings = toml::from_str(&format!(
            "listen_address = \"127.0.0.1:8443\"\ncredentials_file = '{}'\nrules_file = '{}'\n[listen_protocols]\n",
            users.display(), rules.display()
        )).unwrap();
        assert_eq!(settings.clients.len(), 1);
        assert!(settings.rules_engine.is_some());
        TlsHostsSettings::builder()
            .main_hosts(vec![tls_host("test.example", pem.path().to_str().unwrap())])
            .build()
            .unwrap();
        for file in files {
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o666);
        }
    }

    #[test]
    fn rules_file_absent_disables_filtering() {
        let settings: Settings =
            toml::from_str("listen_address = \"127.0.0.1:8443\"\n[listen_protocols]\n").unwrap();
        assert!(settings.get_rules_engine().is_none());
    }

    #[test]
    fn rules_file_valid_loads_all_rules() {
        let (_dir, path) = write_rules_file(
            r#"
[[rule]]
cidr = "10.0.0.0/8"
action = "deny"

[[rule]]
client_random_prefix = "aabbcc/ff00ff"
action = "allow"

[[rule]]
client_random_auth_key = "00112233445566778899aabbccddeeff"
action = "allow"

[[rule]]
client_random_prefix = "aabb"
client_random_auth_key = "00112233445566778899aabbccddeeff"
action = "deny"

[[rule]]
action = "deny"
"#,
        );

        let settings = parse_settings_with_rules(&path).unwrap();
        let engine = settings.get_rules_engine().as_ref().unwrap();
        let rules = &engine.config().rule;
        assert_eq!(rules.len(), 5);
        assert_eq!(rules[0].action, rules::RuleAction::Deny);
        assert_eq!(rules[1].action, rules::RuleAction::Allow);
        assert_eq!(rules[3].action, rules::RuleAction::Deny);
        assert_eq!(rules[4].action, rules::RuleAction::Deny);
    }

    #[test]
    fn rules_file_loading_waits_for_exclusive_writer() {
        use std::io::Write;
        use std::sync::mpsc;

        let (_dir, path) = write_rules_file("[[rule]]\naction = \"deny\"\n");
        let mut writer = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        writer.lock().unwrap();
        writer.set_len(0).unwrap();

        let (started_tx, started_rx) = mpsc::channel();
        let (loaded_tx, loaded_rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            let settings = parse_settings_with_rules(&path).unwrap();
            let engine = settings.get_rules_engine().as_ref().unwrap();
            let actions: Vec<_> = engine
                .config()
                .rule
                .iter()
                .map(|rule| rule.action.clone())
                .collect();
            loaded_tx.send(actions).unwrap();
        });
        started_rx.recv().unwrap();
        let premature = loaded_rx.recv_timeout(Duration::from_millis(100));

        writer.write_all(b"[[rule]]\naction = \"deny\"\n").unwrap();
        drop(writer);

        assert!(matches!(premature, Err(mpsc::RecvTimeoutError::Timeout)));
        assert_eq!(
            loaded_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            vec![rules::RuleAction::Deny]
        );
        reader.join().unwrap();
    }

    #[test]
    fn rules_file_comments_only_is_valid_and_allows_by_default() {
        let (_dir, path) = write_rules_file(
            "# Rules configuration for VPN endpoint connection filtering\n\
             # Rules are evaluated in order.\n",
        );

        let settings = parse_settings_with_rules(&path).unwrap();
        let engine = settings.get_rules_engine().as_ref().unwrap();
        assert!(engine.config().rule.is_empty());
        assert_eq!(
            engine.evaluate(
                &std::net::IpAddr::V4(Ipv4Addr::LOCALHOST),
                None,
                Some("example.com")
            ),
            rules::RuleEvaluation::Allow
        );
    }

    #[test]
    fn rules_file_missing_fails_deserialization() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.toml");
        let err = parse_settings_rules_error(&path);
        assert!(err.contains("missing.toml"), "error={err}");
    }

    #[test]
    fn rules_file_directory_fails_deserialization() {
        let dir = tempfile::tempdir().unwrap();
        let err = parse_settings_rules_error(dir.path());
        assert!(err.contains("rules"), "error={err}");
    }

    #[test]
    fn rules_file_empty_path_fails_deserialization() {
        let settings = toml::from_str::<Settings>(
            "listen_address = \"127.0.0.1:8443\"\nrules_file = \"\"\n[listen_protocols]\n",
        );
        assert!(settings.is_err());
    }

    #[test]
    fn rules_file_wrong_type_fails_deserialization() {
        let settings = toml::from_str::<Settings>(
            "listen_address = \"127.0.0.1:8443\"\nrules_file = 123\n[listen_protocols]\n",
        );
        assert!(settings.is_err());
    }

    #[test]
    fn rules_file_invalid_utf8_fails_deserialization() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rules.toml");
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        let err = parse_settings_rules_error(&path);
        assert!(err.contains("Couldn't read rules file"), "error={err}");
        assert!(err.contains("rules.toml"), "error={err}");
    }

    #[test]
    fn rules_file_malformed_toml_fails_deserialization() {
        let (_dir, path) = write_rules_file("[[rule]\naction = \"deny\"\n");
        let err = parse_settings_rules_error(&path);
        assert!(err.contains("Couldn't parse rules file"), "error={err}");
    }

    #[test]
    fn rules_file_inline_array_fails_deserialization() {
        let (_dir, path) = write_rules_file("rule = [{ action = \"deny\" }]\n");
        let err = parse_settings_rules_error(&path);
        assert!(err.contains("Couldn't parse rules file"), "error={err}");
        assert!(err.contains("[[rule]]"), "error={err}");
    }

    #[test]
    fn rules_file_unknown_action_fails_deserialization() {
        let (_dir, path) = write_rules_file("[[rule]]\naction = \"alow\"\n");
        let err = parse_settings_rules_error(&path);
        assert!(err.contains("Couldn't parse rules file"), "error={err}");
        assert!(err.contains("unknown variant"), "error={err}");
    }

    #[test]
    fn rules_file_missing_action_fails_deserialization() {
        let (_dir, path) = write_rules_file("[[rule]]\ncidr = \"10.0.0.0/8\"\n");
        let err = parse_settings_rules_error(&path);
        assert!(err.contains("missing field `action`"), "error={err}");
    }

    #[test]
    fn rules_file_unknown_fields_fail_deserialization() {
        let (_dir, path) =
            write_rules_file("[[rule]]\ncidrr = \"10.0.0.0/8\"\naction = \"allow\"\n");
        let err = parse_settings_rules_error(&path);
        assert!(err.contains("unknown field"), "error={err}");

        let (_dir, path) = write_rules_file("unexpected = true\n[[rule]]\naction = \"deny\"\n");
        let err = parse_settings_rules_error(&path);
        assert!(err.contains("unknown field"), "error={err}");
    }

    #[test]
    fn rules_file_invalid_cidr_fails_deserialization() {
        let (_dir, path) = write_rules_file("[[rule]]\ncidr = \"not-a-cidr\"\naction = \"deny\"\n");
        let err = parse_settings_rules_error(&path);
        assert!(err.contains("Invalid rules file"), "error={err}");
        assert!(err.contains("rule #1"), "error={err}");
        assert!(err.contains("cidr"), "error={err}");
    }

    #[test]
    fn rules_file_invalid_prefix_fails_deserialization() {
        let (_dir, path) =
            write_rules_file("[[rule]]\nclient_random_prefix = \"zz\"\naction = \"deny\"\n");
        let err = parse_settings_rules_error(&path);
        assert!(err.contains("Invalid rules file"), "error={err}");
        assert!(err.contains("client_random_prefix"), "error={err}");
    }

    #[test]
    fn rules_file_prefix_longer_than_client_random_fails_deserialization() {
        let too_long = "aa".repeat(33);
        let (_dir, path) = write_rules_file(&format!(
            "[[rule]]\nclient_random_prefix = \"{too_long}\"\naction = \"deny\"\n"
        ));
        let err = parse_settings_rules_error(&path);
        assert!(err.contains("Invalid rules file"), "error={err}");
        assert!(err.contains("at most 32 bytes"), "error={err}");
    }

    #[test]
    fn rules_file_invalid_auth_key_fails_without_leaking_it() {
        let secret = "nothexsecret";
        let (_dir, path) = write_rules_file(&format!(
            "[[rule]]\nclient_random_auth_key = \"{secret}\"\naction = \"deny\"\n"
        ));
        let err = parse_settings_rules_error(&path);
        assert!(err.contains("client_random_auth_key"), "error={err}");
        assert!(!err.contains(secret), "error leaked auth key: {err}");
    }

    #[test]
    fn rules_file_rejects_entire_file_when_a_later_rule_is_invalid() {
        let (_dir, path) = write_rules_file(
            "[[rule]]\ncidr = \"10.0.0.0/8\"\naction = \"deny\"\n\
             [[rule]]\ncidr = \"bad\"\naction = \"deny\"\n",
        );
        let err = parse_settings_rules_error(&path);
        assert!(err.contains("rule #2"), "error={err}");
    }
}
