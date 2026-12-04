use crate::error::{DeepLinkError, Result};
use std::fmt;
use std::str::FromStr;

/// TLV tag identifiers (per DEEP_LINK.md specification)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TlvTag {
    Version = 0x00,
    Hostname = 0x01,
    Address = 0x02,
    CustomSni = 0x03,
    HasIpv6 = 0x04,
    Username = 0x05,
    Password = 0x06,
    SkipVerification = 0x07,
    Certificate = 0x08,
    UpstreamProtocol = 0x09,
    AntiDpi = 0x0A,
    ClientRandomPrefix = 0x0B,
    Name = 0x0C,
    DnsUpstreams = 0x0D,
    SubscriptionUrl = 0x0E,
    ClientRandomAuthKey = 0x0F,
    TlsProfile = 0x10,
}

impl TlvTag {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0x00 => Some(TlvTag::Version),
            0x01 => Some(TlvTag::Hostname),
            0x02 => Some(TlvTag::Address),
            0x03 => Some(TlvTag::CustomSni),
            0x04 => Some(TlvTag::HasIpv6),
            0x05 => Some(TlvTag::Username),
            0x06 => Some(TlvTag::Password),
            0x07 => Some(TlvTag::SkipVerification),
            0x08 => Some(TlvTag::Certificate),
            0x09 => Some(TlvTag::UpstreamProtocol),
            0x0A => Some(TlvTag::AntiDpi),
            0x0B => Some(TlvTag::ClientRandomPrefix),
            0x0C => Some(TlvTag::Name),
            0x0D => Some(TlvTag::DnsUpstreams),
            0x0E => Some(TlvTag::SubscriptionUrl),
            0x0F => Some(TlvTag::ClientRandomAuthKey),
            0x10 => Some(TlvTag::TlsProfile),
            _ => None,
        }
    }
}

/// Protocol type for upstream connection
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[derive(Default)]
pub enum Protocol {
    #[default]
    Http2 = 0x01,
    Http3 = 0x02,
}

impl Protocol {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(value: u8) -> Result<Self> {
        match value {
            0x01 => Ok(Protocol::Http2),
            0x02 => Ok(Protocol::Http3),
            _ => Err(DeepLinkError::InvalidProtocol(value)),
        }
    }
}

impl FromStr for Protocol {
    type Err = DeepLinkError;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "http2" => Ok(Protocol::Http2),
            "http3" => Ok(Protocol::Http3),
            _ => Err(DeepLinkError::InvalidAddress(format!(
                "unknown upstream_protocol: {}",
                s
            ))),
        }
    }
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Protocol::Http2 => write!(f, "http2"),
            Protocol::Http3 => write!(f, "http3"),
        }
    }
}

/// TLS ClientHello fingerprint profile.
///
/// The discriminants are the tag `0x10` values and match `VpnTlsProfile` in
/// TrustTunnelClient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum TlsProfile {
    Chrome = 0x00,
    ChromeCanary = 0x01,
    Safari = 0x02,
    Firefox = 0x03,
    #[cfg_attr(feature = "serde", serde(rename = "okhttp"))]
    OkHttp = 0x04,
    #[cfg_attr(feature = "serde", serde(rename = "openssl"))]
    OpenSsl = 0x05,
    #[cfg_attr(feature = "serde", serde(rename = "boringssl"))]
    BoringSsl = 0x06,
}

impl TlsProfile {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(value: u8) -> Result<Self> {
        match value {
            0x00 => Ok(TlsProfile::Chrome),
            0x01 => Ok(TlsProfile::ChromeCanary),
            0x02 => Ok(TlsProfile::Safari),
            0x03 => Ok(TlsProfile::Firefox),
            0x04 => Ok(TlsProfile::OkHttp),
            0x05 => Ok(TlsProfile::OpenSsl),
            0x06 => Ok(TlsProfile::BoringSsl),
            _ => Err(DeepLinkError::InvalidTlsProfile(value)),
        }
    }
}

impl FromStr for TlsProfile {
    type Err = DeepLinkError;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "chrome" => Ok(TlsProfile::Chrome),
            "chrome_canary" => Ok(TlsProfile::ChromeCanary),
            "safari" => Ok(TlsProfile::Safari),
            "firefox" => Ok(TlsProfile::Firefox),
            "okhttp" => Ok(TlsProfile::OkHttp),
            "openssl" => Ok(TlsProfile::OpenSsl),
            "boringssl" => Ok(TlsProfile::BoringSsl),
            _ => Err(DeepLinkError::UnknownTlsProfile(s.to_string())),
        }
    }
}

impl fmt::Display for TlsProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            TlsProfile::Chrome => "chrome",
            TlsProfile::ChromeCanary => "chrome_canary",
            TlsProfile::Safari => "safari",
            TlsProfile::Firefox => "firefox",
            TlsProfile::OkHttp => "okhttp",
            TlsProfile::OpenSsl => "openssl",
            TlsProfile::BoringSsl => "boringssl",
        };
        write!(f, "{name}")
    }
}

/// Maximum deep-link format version this crate can decode.
pub const CURRENT_VERSION: u64 = 2;

/// Version emitted when the payload carries every static connection field,
/// so parsers predating format version 2 can still import it.
const STATIC_FIELDS_VERSION: u64 = 1;

/// TrustTunnel deep-link configuration.
///
/// This struct represents all configuration fields that can be encoded into
/// or decoded from a `tt://?` deep-link URI.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DeepLinkConfig {
    pub hostname: Option<String>,
    pub addresses: Vec<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub client_random_prefix: Option<String>,
    pub client_random_auth_key: Option<String>,
    /// TLS ClientHello fingerprint profile.
    #[cfg_attr(feature = "serde", serde(default))]
    pub tls_profile: Option<TlsProfile>,
    pub custom_sni: Option<String>,
    pub has_ipv6: bool,
    pub skip_verification: bool,
    pub certificate: Option<Vec<u8>>,
    pub upstream_protocol: Protocol,
    pub anti_dpi: bool,
    pub name: Option<String>,
    pub dns_upstreams: Vec<String>,
    /// HTTPS subscription URL (may embed HTTP Basic Auth credentials).
    /// When present, the static connection parameters are optional fallback
    /// for the initial connection attempt; omitting any of them requires
    /// format version 2.
    pub subscription_url: Option<String>,
}

impl DeepLinkConfig {
    /// Create a new builder for constructing a DeepLinkConfig.
    pub fn builder() -> DeepLinkConfigBuilder {
        DeepLinkConfigBuilder::default()
    }

    /// Validate that required fields are present and the subscription URL
    /// uses HTTPS. When `subscription_url` is present, the static connection
    /// parameters are optional fallback; otherwise they are all required.
    pub fn validate(&self) -> Result<()> {
        if let Some(ref url) = self.subscription_url {
            if !url.starts_with("https://") {
                return Err(DeepLinkError::InvalidSubscriptionUrl(url.clone()));
            }
            return Ok(());
        }
        self.validate_static_fields()
    }

    /// Lowest format version able to import this configuration: version 2
    /// is needed only when static connection fields are omitted in favor of
    /// `subscription_url`.
    pub fn min_version(&self) -> u64 {
        if self.validate_static_fields().is_ok() {
            STATIC_FIELDS_VERSION
        } else {
            CURRENT_VERSION
        }
    }

    fn validate_static_fields(&self) -> Result<()> {
        if self.hostname.as_deref().is_none_or(str::is_empty) {
            return Err(DeepLinkError::MissingRequiredField("hostname"));
        }
        if self.addresses.is_empty() {
            return Err(DeepLinkError::MissingRequiredField("addresses"));
        }
        if self.username.as_deref().is_none_or(str::is_empty) {
            return Err(DeepLinkError::MissingRequiredField("username"));
        }
        if self.password.as_deref().is_none_or(str::is_empty) {
            return Err(DeepLinkError::MissingRequiredField("password"));
        }
        Ok(())
    }
}

/// Builder for constructing a DeepLinkConfig.
#[derive(Debug, Default)]
pub struct DeepLinkConfigBuilder {
    hostname: Option<String>,
    addresses: Option<Vec<String>>,
    username: Option<String>,
    password: Option<String>,
    client_random_prefix: Option<String>,
    client_random_auth_key: Option<String>,
    tls_profile: Option<TlsProfile>,
    custom_sni: Option<String>,
    has_ipv6: Option<bool>,
    skip_verification: Option<bool>,
    certificate: Option<Vec<u8>>,
    upstream_protocol: Option<Protocol>,
    anti_dpi: Option<bool>,
    name: Option<String>,
    dns_upstreams: Option<Vec<String>>,
    subscription_url: Option<String>,
}

impl DeepLinkConfigBuilder {
    pub fn hostname(mut self, hostname: String) -> Self {
        self.hostname = Some(hostname);
        self
    }

    pub fn addresses(mut self, addresses: Vec<String>) -> Self {
        self.addresses = Some(addresses);
        self
    }

    pub fn username(mut self, username: String) -> Self {
        self.username = Some(username);
        self
    }

    pub fn password(mut self, password: String) -> Self {
        self.password = Some(password);
        self
    }

    pub fn custom_sni(mut self, custom_sni: Option<String>) -> Self {
        self.custom_sni = custom_sni;
        self
    }

    pub fn has_ipv6(mut self, has_ipv6: bool) -> Self {
        self.has_ipv6 = Some(has_ipv6);
        self
    }

    pub fn skip_verification(mut self, skip_verification: bool) -> Self {
        self.skip_verification = Some(skip_verification);
        self
    }

    pub fn certificate(mut self, certificate: Option<Vec<u8>>) -> Self {
        self.certificate = certificate;
        self
    }

    pub fn upstream_protocol(mut self, upstream_protocol: Protocol) -> Self {
        self.upstream_protocol = Some(upstream_protocol);
        self
    }

    pub fn anti_dpi(mut self, anti_dpi: bool) -> Self {
        self.anti_dpi = Some(anti_dpi);
        self
    }

    pub fn client_random_prefix(mut self, client_random_prefix: Option<String>) -> Self {
        self.client_random_prefix = client_random_prefix;
        self
    }

    pub fn client_random_auth_key(mut self, client_random_auth_key: Option<String>) -> Self {
        self.client_random_auth_key = client_random_auth_key;
        self
    }

    pub fn tls_profile(mut self, tls_profile: Option<TlsProfile>) -> Self {
        self.tls_profile = tls_profile;
        self
    }

    pub fn name(mut self, name: Option<String>) -> Self {
        self.name = name;
        self
    }

    pub fn dns_upstreams(mut self, dns_upstreams: Vec<String>) -> Self {
        self.dns_upstreams = Some(dns_upstreams);
        self
    }

    pub fn subscription_url(mut self, subscription_url: Option<String>) -> Self {
        self.subscription_url = subscription_url;
        self
    }

    pub fn build(self) -> Result<DeepLinkConfig> {
        // Validate client_random_prefix is valid hex if provided
        if let Some(ref prefix) = self.client_random_prefix {
            if !prefix.is_empty() {
                hex::decode(prefix).map_err(|e| {
                    DeepLinkError::InvalidAddress(format!(
                        "client_random_prefix must be valid hex: {}",
                        e
                    ))
                })?;
            }
        }

        // Validate client_random_auth_key is valid hex if provided
        if let Some(ref auth_key) = self.client_random_auth_key {
            if !auth_key.is_empty() {
                hex::decode(auth_key).map_err(|e| {
                    DeepLinkError::InvalidAddress(format!(
                        "client_random_auth_key must be valid hex: {}",
                        e
                    ))
                })?;
            }
        }

        let config = DeepLinkConfig {
            hostname: self.hostname,
            addresses: self.addresses.unwrap_or_default(),
            username: self.username,
            password: self.password,
            client_random_prefix: self.client_random_prefix,
            client_random_auth_key: self.client_random_auth_key,
            tls_profile: self.tls_profile,
            custom_sni: self.custom_sni,
            has_ipv6: self.has_ipv6.unwrap_or(true),
            skip_verification: self.skip_verification.unwrap_or(false),
            certificate: self.certificate,
            upstream_protocol: self.upstream_protocol.unwrap_or_default(),
            anti_dpi: self.anti_dpi.unwrap_or(false),
            name: self.name,
            dns_upstreams: self.dns_upstreams.unwrap_or_default(),
            subscription_url: self.subscription_url,
        };
        config.validate()?;
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tlv_tag_conversions() {
        assert_eq!(TlvTag::Hostname.as_u8(), 0x01);
        assert_eq!(TlvTag::from_u8(0x01), Some(TlvTag::Hostname));
        assert_eq!(TlvTag::from_u8(0x00), Some(TlvTag::Version));
        assert_eq!(TlvTag::TlsProfile.as_u8(), 0x10);
        assert_eq!(TlvTag::from_u8(0x10), Some(TlvTag::TlsProfile));
        assert_eq!(TlvTag::from_u8(0xFF), None);
    }

    #[test]
    fn test_protocol_conversions() {
        assert_eq!(Protocol::Http2.as_u8(), 0x01);
        assert_eq!(Protocol::from_u8(0x01).unwrap(), Protocol::Http2);
        assert!(Protocol::from_u8(0xFF).is_err());
    }

    #[test]
    fn test_protocol_from_str() {
        assert_eq!("http2".parse::<Protocol>().unwrap(), Protocol::Http2);
        assert_eq!("http3".parse::<Protocol>().unwrap(), Protocol::Http3);
        assert!("http1".parse::<Protocol>().is_err());
    }

    #[test]
    fn test_protocol_display() {
        assert_eq!(Protocol::Http2.to_string(), "http2");
        assert_eq!(Protocol::Http3.to_string(), "http3");
    }

    #[test]
    fn test_builder_success() {
        let config = DeepLinkConfig::builder()
            .hostname("vpn.example.com".to_string())
            .addresses(vec!["1.2.3.4:443".to_string()])
            .username("alice".to_string())
            .password("secret".to_string())
            .build()
            .unwrap();

        assert_eq!(config.hostname.as_deref(), Some("vpn.example.com"));
        assert_eq!(config.addresses.len(), 1);
        assert!(config.has_ipv6);
        assert_eq!(config.upstream_protocol, Protocol::Http2);
    }

    #[test]
    fn test_builder_missing_required_field() {
        let result = DeepLinkConfig::builder()
            .hostname("vpn.example.com".to_string())
            .username("alice".to_string())
            .password("secret".to_string())
            .build();

        assert!(result.is_err());
    }

    #[test]
    fn test_builder_domain_address() {
        let config = DeepLinkConfig::builder()
            .hostname("vpn.example.com".to_string())
            .addresses(vec!["vpn.example.com:443".to_string()])
            .username("alice".to_string())
            .password("secret".to_string())
            .build()
            .unwrap();
        assert_eq!(config.addresses[0], "vpn.example.com:443");
    }

    #[test]
    fn test_builder_rejects_invalid_auth_key_hex() {
        let result = DeepLinkConfig::builder()
            .hostname("vpn.example.com".to_string())
            .addresses(vec!["1.2.3.4:443".to_string()])
            .username("alice".to_string())
            .password("secret".to_string())
            .client_random_auth_key(Some("not-hex".to_string()))
            .build();

        assert!(result.is_err());
    }

    #[test]
    fn test_builder_auth_key_empty_is_allowed() {
        let config = DeepLinkConfig::builder()
            .hostname("vpn.example.com".to_string())
            .addresses(vec!["1.2.3.4:443".to_string()])
            .username("alice".to_string())
            .password("secret".to_string())
            .client_random_auth_key(Some(String::new()))
            .build()
            .unwrap();
        assert_eq!(config.client_random_auth_key, Some(String::new()));
    }

    #[test]
    fn test_builder_tls_profile() {
        let config = DeepLinkConfig::builder()
            .hostname("vpn.example.com".to_string())
            .addresses(vec!["1.2.3.4:443".to_string()])
            .username("alice".to_string())
            .password("secret".to_string())
            .tls_profile(Some(TlsProfile::Firefox))
            .build()
            .unwrap();
        assert_eq!(config.tls_profile, Some(TlsProfile::Firefox));
    }

    #[test]
    fn test_builder_tls_profile_defaults_to_none() {
        let config = DeepLinkConfig::builder()
            .hostname("vpn.example.com".to_string())
            .addresses(vec!["1.2.3.4:443".to_string()])
            .username("alice".to_string())
            .password("secret".to_string())
            .build()
            .unwrap();
        assert_eq!(config.tls_profile, None);
    }

    #[test]
    fn test_tls_profile_conversions() {
        for (value, profile, name) in [
            (0x00, TlsProfile::Chrome, "chrome"),
            (0x01, TlsProfile::ChromeCanary, "chrome_canary"),
            (0x02, TlsProfile::Safari, "safari"),
            (0x03, TlsProfile::Firefox, "firefox"),
            (0x04, TlsProfile::OkHttp, "okhttp"),
            (0x05, TlsProfile::OpenSsl, "openssl"),
            (0x06, TlsProfile::BoringSsl, "boringssl"),
        ] {
            assert_eq!(profile.as_u8(), value);
            assert_eq!(TlsProfile::from_u8(value).unwrap(), profile);
            assert_eq!(profile.to_string(), name);
            assert_eq!(name.parse::<TlsProfile>().unwrap(), profile);
        }

        assert!(TlsProfile::from_u8(0x07).is_err());
        assert!("default".parse::<TlsProfile>().is_err());
    }

    #[cfg(feature = "serde")]
    #[test]
    fn test_tls_profile_serde_names() {
        for (name, profile) in [
            ("chrome", TlsProfile::Chrome),
            ("chrome_canary", TlsProfile::ChromeCanary),
            ("safari", TlsProfile::Safari),
            ("firefox", TlsProfile::Firefox),
            ("okhttp", TlsProfile::OkHttp),
            ("openssl", TlsProfile::OpenSsl),
            ("boringssl", TlsProfile::BoringSsl),
        ] {
            let json = serde_json::to_string(&profile).unwrap();
            assert_eq!(json, format!("\"{name}\""));
            assert_eq!(serde_json::from_str::<TlsProfile>(&json).unwrap(), profile);
        }
    }

    #[cfg(feature = "serde")]
    #[test]
    fn test_protocol_serde_names() {
        for (name, protocol) in [("http2", Protocol::Http2), ("http3", Protocol::Http3)] {
            let json = serde_json::to_string(&protocol).unwrap();
            assert_eq!(json, format!("\"{name}\""));
            assert_eq!(serde_json::from_str::<Protocol>(&json).unwrap(), protocol);
        }
    }

    #[test]
    fn test_validate_empty_hostname() {
        let config = DeepLinkConfig {
            hostname: Some(String::new()),
            addresses: vec!["1.2.3.4:443".to_string()],
            username: Some("alice".to_string()),
            password: Some("secret".to_string()),
            custom_sni: None,
            has_ipv6: true,
            skip_verification: false,
            certificate: None,
            upstream_protocol: Protocol::Http2,
            anti_dpi: false,
            client_random_prefix: None,
            client_random_auth_key: None,
            tls_profile: None,
            name: None,
            dns_upstreams: vec![],
            subscription_url: None,
        };

        assert!(config.validate().is_err());
    }

    #[test]
    fn test_tlv_tag_subscription_url() {
        assert_eq!(TlvTag::SubscriptionUrl.as_u8(), 0x0E);
        assert_eq!(TlvTag::from_u8(0x0E), Some(TlvTag::SubscriptionUrl));
    }

    #[test]
    fn test_builder_subscription_only() {
        let config = DeepLinkConfig::builder()
            .subscription_url(Some(
                "https://alice:s3cret@vpn.example.com/subscription".to_string(),
            ))
            .build()
            .unwrap();

        assert_eq!(config.hostname, None);
        assert!(config.addresses.is_empty());
        assert_eq!(
            config.subscription_url.as_deref(),
            Some("https://alice:s3cret@vpn.example.com/subscription")
        );
    }

    #[test]
    fn test_builder_rejects_non_https_subscription_url() {
        let result = DeepLinkConfig::builder()
            .subscription_url(Some("http://vpn.example.com/subscription".to_string()))
            .build();

        assert!(matches!(
            result.unwrap_err(),
            DeepLinkError::InvalidSubscriptionUrl(_)
        ));
    }

    #[test]
    fn test_builder_full_config_with_subscription_url() {
        let config = DeepLinkConfig::builder()
            .hostname("vpn.example.com".to_string())
            .addresses(vec!["1.2.3.4:443".to_string()])
            .username("alice".to_string())
            .password("secret".to_string())
            .subscription_url(Some(
                "https://alice:s3cret@vpn.example.com/subscription".to_string(),
            ))
            .build()
            .unwrap();

        assert!(config.validate().is_ok());
    }
}
