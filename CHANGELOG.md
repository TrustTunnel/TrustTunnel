# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added

### Changed

### Deprecated

### Removed

### Fixed

- [Fix] HTTP/3 responses that allow content, including `Content-Length: 0` error responses, no longer stall without EOF when packet loss occurs near the end of the response. The endpoint queues the final close as an empty DATA frame with FIN and retries until send capacity is available.
- [Fix] Forwarded responses with status `205 Reset Content` are now sent bodyless with `Content-Length: 0` on HTTP/1.1, HTTP/2 and HTTP/3.
- [Fix] HTTP/2: the endpoint process no longer aborts with `assertion failed: self.window_size.0 >= sz as i32` (`h2` `flow_control.rs`) when a tunnel stream is dropped while waiting for flow-control capacity. Caused by [hyperium/h2#607](https://github.com/hyperium/h2/issues/607), fixed only in `h2` 0.4; the endpoint now uses `h2` 0.4 and `http` 1.x. See [#140](https://github.com/TrustTunnel/TrustTunnel/issues/140).
- Deep-links are encoded as format version 1 again unless they omit static connection parameters in favor of `subscription_url`, so clients that only support version 1 can import them.
- [Fix] SOCKS5 forwarder (`forward_protocol.socks5`): UDP replies are no longer dropped when a client has more than one UDP association. Previously only the first association of a session received replies, which broke e.g. DNS over UDP shortly after connecting.
- [Fix] SOCKS5 forwarder (`forward_protocol.socks5`): a continuously busy UDP association no longer starves other associations of the same session.
- [Fix] SOCKS5 forwarder (`forward_protocol.socks5`): a malformed UDP datagram from the relay is now dropped individually instead of closing the whole UDP association.
- [Fix] UDP forwarder (`forward_protocol.direct`): a continuously busy UDP association no longer starves other associations.

### Security

- [Security] TCP and QUIC connection logs now redact SNI authentication credentials.
- [Security] The setup wizard now restricts generated credentials, rules and TLS private keys to the owner on Unix. The endpoint warns about insecure secret file permissions without blocking startup or reload.

- [Security] Rules file loading is now fail-closed: if `rules_file` is explicitly configured, a missing, unreadable, malformed, or invalid rules file (unsupported rule format, unknown or missing `action`, unknown fields, invalid CIDR or hex values) prevents the endpoint from starting instead of silently allowing all connections.
  The endpoint CLI resolves relative `rules_file` paths from the directory containing `vpn.toml`; the setup wizard creates the default rules file there. Rules file reads and updates are synchronized using file locks.
- [Security] `h2` updated to 0.4.20, which includes the fix for [RUSTSEC-2026-0258](https://rustsec.org/advisories/RUSTSEC-2026-0258) (unbounded empty DATA frames, denial of service). `h2` 0.3 does not receive this fix.

## [1.3.2-rc.1] - 2026-11-26

### Added

- [Feature] Dedicated TLS hosts: `ping_hosts`, `speedtest_hosts`, `reverse_proxy_hosts`, and the new `subscription_hosts` are now exempt from `rules.toml` filtering.
    - Dedicated subscription hosts: the new optional `[[subscription_hosts]]` list in `hosts.toml` serves the subscription JSON on hosts with their own domain and certificate; the exported `subscription_url` points at the first configured host.
    - Added the optional `[subscription].client_random_auth_key` key and the matching `client_random_auth_key` field in the served subscription JSON.
    - Added the optional `[subscription].tls_profile` key, the matching `tls_profile` field in the served subscription JSON, and the `--tls-profile` export flag for client configs and deep-links. Without `--tls-profile`, the exported TOML carries an empty `tls_profile`, the deep-link omits the profile, and clients default to `chrome`.
    - Migration: `rules.toml` rules no longer apply to the dedicated hosts. If a deny rule was the only thing keeping a dedicated host private, move that host to `main_hosts`, remove it, or restrict it at the network/firewall layer instead.

## [1.3.1] - 2026-11-19

### Changed

- Added the setup wizard to the main endpoint binary as
  `trusttunnel_endpoint --setup-wizard` and removed the standalone setup wizard
  binary. Wizard options are unchanged.

## [1.3.1-rc.1] - 2026-11-18

### Added

- [Feature] Added the optional `tls_profile` field to the deep-link format (tag `0x10`) as a numeric `TlsProfile` identifier (`0x00`..`0x06`); parsers reject unknown values. This replaces the profile-name string form from the withdrawn `v1.3.0-rc.3`. `DeepLinkConfig::tls_profile` is now `Option<TlsProfile>`, the builder takes the same type, and decode reports `InvalidTlsProfile`; parsing an unknown profile name returns `UnknownTlsProfile`. Clients that do not implement the tag ignore it and use `chrome`.

### Fixed

- [Fix] `scripts/config_to_deeplink.py` and `scripts/deeplink_to_config.py` now encode and decode `client_random_auth_key` (tag `0x0F`) instead of dropping it on round-trip.
- [Fix] HTTP error responses (subscription, tunnel auth/proxy, metrics, speedtest) now include `Content-Length: 0` on HTTP/1.1, HTTP/2 and HTTP/3. Subscription refusals over HTTP/1.1 no longer depend on the client observing the connection close.

## [1.3.0-beta.2] - 2026-10-09

### Added

- [Feature] Added `client_random_auth_key` field to `Rule` in `rules.toml`. When set, the rules engine validates part of the TLS `client_random` (the second half, derived from the auth key, SNI, and other random bytes) using the HKDF-SHA256 + AES-128 algorithm, instead of prefix/mask matching. The auth key and prefix/mask are mutually exclusive; the auth key takes priority. Added the `--client-random-auth-key` CLI flag to `gen_client_config` for exporting the key in client config TOML and deep-links.

### Changed

- `gen_client_config` now fails with an error instead of warning and silently dropping the value when the explicit `--client-random-prefix` or `--client-random-auth-key` has no matching allow rule in `rules.toml`.
- `Rule::matches()` and `RulesEngine::evaluate()` now take an additional `sni: Option<&str>` parameter for auth key validation.

## [1.3.0-beta.1] - 2026-10-01

### Added

- Subscription URL: clients can provision and refresh their configuration from a stable HTTPS URL served by the endpoint.
    - Endpoint: serve a per-user subscription JSON over HTTPS via the new optional `[subscription]` section in `vpn.toml`; reload it on `SIGHUP`.
    - `--client_config` export: embed `subscription_url` into both TOML and deep-link outputs when `[subscription]` is enabled; add `--subscription-url` to override the base URL. For deep-links, add `--subscription-only` to emit a minimal link containing only the subscription URL.
    - Deep-link format v2: new `subscription_url` TLV tag (`0x0E`); when present, static connection parameters are optional, enabling subscription-only links.
- [Feature] macOS support in `scripts/install.sh`: on Darwin the script now downloads and installs the `macos-universal` release package instead of failing with "Unsupported operating system: 'Darwin'". The Linux-only systemd setup hints are not shown on macOS.

### Fixed

- [Fix] 32-bit targets (e.g. `linux/arm`): `net_utils::varint_len` compared the value against a literal that does not fit into a 32-bit `usize`, so `cargo build` failed with "literal out of range for `usize`".
- [Fix] `Dockerfile`: the build stage now uses Debian 12 (bookworm) instead of the end-of-life Debian 11 (bullseye), and pins Rust 1.95 to match `rust-toolchain.toml`.

## [1.1.0] - 2026-09-01

### Added

- [Feature] Optional per-user metrics behind the `per_client_metrics` metrics
  config flag (default `false`). When enabled, `/metrics` additionally exposes
  `client_sessions_per_user`, `inbound_traffic_bytes_per_user`, and
  `outbound_traffic_bytes_per_user` labelled with the authenticated `username`,
  and a new `/clients` JSON endpoint reports per-user aggregates (sessions,
  traffic, IP). Aggregate metrics are unchanged. Exposes usernames and client
  IPs, so only enable it on a protected metrics listener.

### Changed

- The released version is now derived from the git tag instead of a hardcoded value; `trusttunnel_endpoint --version` reports the version of the tag it was built from.

### Fixed

- `allow_private_network_connections = false` no longer blocks the `[reverse_proxy]` `server_address`: the origin server address comes from the endpoint configuration, so a loopback or private address stays reachable while tunneled client traffic to private networks remains forbidden.
- `is_global_ipv6` incorrectly classified global unicast IPv6 addresses (e.g. `2001:4860:4860::8888`) as non-global.
- UDP timeout cleanup no longer leaks outbound sockets: the expired-connection path now passes the reverse-oriented meta to `on_connection_closed`, matching the direct forwarder's orientation contract so the kernel UDP socket and its `outbound_udp_sockets` metric are actually released after `udp_connections_timeout_secs` of inactivity.

## [1.0.41] - 2026-04-30

### Added

- `non_connect_auth_failure_status_code` config key to control the HTTP status code returned on authentication failure for non-CONNECT requests. Extend allowed values for `auth_failure_status_code` and `non_connect_auth_failure_status_code` to 407, 405, 404, and 403.

## [1.0.28] - 2026-03-25

### Added

- `trusttunnel_endpoint -c` can now generate `client_random_prefix` values automatically, append matching allow rules to `rules.toml`, and embed the generated value into exported client configs.

## [1.0.17] - 2026-03-10

### Added

- `ping_enable`, `ping_path`, `speedtest_enable` and `speedtest_path` config keys to configure ping and speedtest handlers.
- `auth_failure_status_code` config key to control the HTTP status code returned on authentication failure (407 or 405). Defaults to 407.

### Fixed

- Reverse proxy routing for H2/H3.

## [1.0.16] - 2026-03-09

### Fixed

- HTTP/1.1 codec busy loop when receiving partial request headers.

## [1.0.13] - 2026-03-04

### Fixed

- Change deep-link format from `tt://` to `tt://?`. For backward compatibility, `tt://` is still supported.

## [1.0.11] - 2026-03-02

### Security

- Fixed traffic leaking to local network via UDP, ICMP, and SOCKS5 forwarders
  when `allow_private_network_connections` is set to `false`.
    - Added `is_global_ip` check to UDP forwarder
    - Added `is_global_ip` check to ICMP forwarder
    - Added `is_global_ip` check to SOCKS5 forwarder (TCP and UDP)
    - Handle IPv4-mapped IPv6 addresses (`::ffff:x.x.x.x`) in `is_global_ip`
  (Based on [GitHub PR #79](https://github.com/TrustTunnel/TrustTunnel/pull/79) by @andrew-morris)

## [1.0.7] - 2026-02-26

### Added

- Per-client connection limits
    - Optional limits for simultaneous HTTP/2 and HTTP/3 connections per client credentials
    - Global default limits via `default_max_http2_conns_per_client` and `default_max_http3_conns_per_client` in main config
    - Per-client overrides via `max_http2_conns` and `max_http3_conns` in credentials file
    - Applies to both SNI-authenticated and proxy-basic authenticated connections
    - For proxy-basic: limit enforced on first authenticated request (not idle connections)

  API changes in the library:
    - Added `max_http2_conns` and `max_http3_conns` fields to `authentication::registry_based::Client`
    - Added `default_max_http2_conns_per_client` and `default_max_http3_conns_per_client` fields to `settings::Settings`
    - Added new `connection_limiter` module with `ConnectionLimiter` and `ConnectionGuard` types
    - Added `connection_limiter` field to `core::Context`

## [1.0.6] - 2026-02-26

### Added

- Support for X25519MLKEM768 post-quantum group.

## [1.0.5] - 2026-02-26

### Added

- The `-a` flag now accepts `domain` and `domain:port` in addition to `ip` and `ip:port`.
  The exported client configuration will contain the domain name, which the client resolves via DNS at connect time.
- Deep-link format (`tt://`) now supports domain names in the `addresses` field.
- When listening on `[::]`, the endpoint now explicitly sets `IPV6_V6ONLY=false` to accept
  both IPv4 and IPv6 connections on a single socket (dual-stack).

## [1.0.1] - 2026-02-25

### Added

- New `trusttunnel-deeplink` library crate for encoding/decoding `tt://` URIs
- `client_random_prefix` field to client configuration export
    - New CLI option `--client-random-prefix`
    - Validates hex format and checks against `rules.toml`
    - Added to deep-link format as tag 0x0B

## [0.9.127] - 2026-02-09

### Added

- GPG signing of the endpoint binaries.

## [0.9.122] - 2026-01-30

### Changed

- Endpoint now requires credentials when listening on a public address.
- Added support of shortened QUIC settings names in configuration files.

## [0.9.115] - 2026-01-23

### Security

- Fixed an issue where `client_random_prefix` rules didn't match when Anti-DPI or post-quantum cryptography was enabled.
  (<https://github.com/TrustTunnel/TrustTunnel/security/advisories/GHSA-fqh7-r5gf-3r87>)

## [0.9.114] - 2026-01-23

### Security

- Fixed an issue where `allow_private_network_connections` set to false could be bypassed
  when a numeric address was used.
  (<https://github.com/TrustTunnel/TrustTunnel/security/advisories/GHSA-hgr9-frvw-5r76>)

## [0.9.87] - 2025-12-22

### Added

- Automatic Let's Encrypt certificate generation to `setup_wizard`
- [CONFIGURATION.md](CONFIGURATION.md)
- Improved the CLI interface of `setup_wizard` and provided better post-setup
  guidance there.

## [0.9.77] - 2025-12-21

### Added

- Install script for the endpoint
- Linter scripts and reformatted the code accordingly

### Changed

- Structure of the `scripts` folder

### Fixed

- Project warnings

## [0.9.61] - 2024-12-10

### Changed

- Removed old docker image
- Added new [docker image](Dockerfile) with improved build and run logic

## [0.9.56] - 2023-07-20

### Added

- A [docker image](docker/Dockerfile) with a configured and running endpoint.
- A [Makefile](Makefile) to simplify building and running the endpoint.
- Setup Wizard now doesn't ask for parameters specified through command line arguments.
  E.g., with `setup_wizard --lib-settings vpn.toml` it won't ask a user for the library
  settings file path.

## [0.9.47] - 2023-06-26

### Removed

- RADIUS-based authenticator

## [0.9.45] - 2023-06-06

### Changed

- The executable now expects that the configuration files are TOML-formatted

## [0.9.38] - 2023-04-03

### Fixed

- Enormous timeout of TCP connections establishment procedure.
  API changes in the library:
    - added `connection_establishment_timeout` field into `settings::Settings`

  The executable related changes:
    - the settings file is changed accordingly to the changes described above

## [0.9.36] - 2023-04-03

### Changed

- The endpoint is now capable of handling service requests on the main tls domain.
  API changes in the library:
    - `tunnel_hosts` field of `settings::TlsHostsSettings` structure is renamed to `main_hosts`
    - `path_mask` field added into `settings::ReverseProxySettings`

  The executable related changes:
    - the settings file is changed accordingly to the changes described above

## [0.9.30] - 2023-03-06

### Added

- Support for dynamic reloading of TLS hosts settings.
  API changes in the library:
    - `tunnel_tls_hosts`, `ping_tls_hosts` and `speed_tls_hosts` from `settings::Settings`,
      and `tls_hosts` from `settings::ReverseProxySettings` were extracted into a dedicated
      structure `settings::TlsHostsSettings`
    - Added a new method for the reloading settings: `core::Core::reload_tls_hosts_settings()`

  The executable related changes:
    - The TLS hosts settings must be passed as a separate argument ([see here](./README.md#running) for details)
    - The new settings file structures are described ([see here](./README.md#library-configuration))
    - The executable is now handling the SIGHUP signal to trigger the reloading
      ([see here](./README.md#dynamic-reloading-of-tls-hosts-settings) for details)

## [0.9.29] - 2023-03-06

### Changed

- Removed blocking `core::Core::listen()` method. The library user must now set up a tokio runtime itself.
  The library API changes:
    - Removed `core::Core::listen()`
    - `core::Core::listen_async()` renamed to `core::Core::listen()`
    - Removed `threads_number` field from `settings::Settings`

  The executable related changes:
    - `threads_number` field in a settings file is now ignored
    - The number of worker threads may be specified via commandline argument (see the executable help for details)

## [0.9.28] - 2023-03-03

### Changed

- Added support for configuring the library with multiple TLS certificates.
  API changes:
    - `settings::Settings::tunnel_tls_host_info` is renamed to `settings::Settings::tunnel_tls_hosts` and is now a vector of hosts
    - `settings::Settings::ping_tls_host_info` is renamed to `settings::Settings::ping_tls_hosts` and is now a vector of hosts
    - `settings::Settings::speed_tls_host_info` is renamed to `settings::Settings::speed_tls_hosts` and is now a vector of hosts
    - `settings::ReverseProxySettings::tls_host_info` is renamed to `settings::ReverseProxySettings::tls_hosts` and is now a vector of hosts

## [0.9.24] - 2022-11-21

### Added

- Speedtest support

## [0.9.13]

### Changed

- Test changelog entry please ignore

[Unreleased]: https://github.com/TrustTunnel/TrustTunnel/compare/v1.3.2-rc.1...HEAD
[1.3.2-rc.1]: https://github.com/TrustTunnel/TrustTunnel/compare/v1.3.1...v1.3.2-rc.1
[1.3.1]: https://github.com/TrustTunnel/TrustTunnel/compare/v1.3.1-rc.1...v1.3.1
[1.3.1-rc.1]: https://github.com/TrustTunnel/TrustTunnel/compare/v1.3.0-beta.2...v1.3.1-rc.1
[1.3.0-beta.2]: https://github.com/TrustTunnel/TrustTunnel/compare/v1.3.0-beta.1...v1.3.0-beta.2
[1.3.0-beta.1]: https://github.com/TrustTunnel/TrustTunnel/compare/v1.1.0...v1.3.0-beta.1
[1.1.0]: https://github.com/TrustTunnel/TrustTunnel/compare/v1.0.41...v1.1.0
[1.0.41]: https://github.com/TrustTunnel/TrustTunnel/compare/32bc4a47...v1.0.41
[1.0.28]: https://github.com/TrustTunnel/TrustTunnel/compare/v1.0.17...32bc4a47
[1.0.17]: https://github.com/TrustTunnel/TrustTunnel/compare/v1.0.16...v1.0.17
[1.0.16]: https://github.com/TrustTunnel/TrustTunnel/compare/v1.0.13...v1.0.16
[1.0.13]: https://github.com/TrustTunnel/TrustTunnel/compare/fcb591a5...v1.0.13
[1.0.11]: https://github.com/TrustTunnel/TrustTunnel/compare/v1.0.7...fcb591a5
[1.0.7]: https://github.com/TrustTunnel/TrustTunnel/compare/4675d862...v1.0.7
[1.0.6]: https://github.com/TrustTunnel/TrustTunnel/compare/f116809c...4675d862
[1.0.5]: https://github.com/TrustTunnel/TrustTunnel/compare/c4534c94...f116809c
[1.0.1]: https://github.com/TrustTunnel/TrustTunnel/compare/1f2def68...c4534c94
[0.9.127]: https://github.com/TrustTunnel/TrustTunnel/compare/a3fb4efe...1f2def68
[0.9.122]: https://github.com/TrustTunnel/TrustTunnel/compare/v0.9.115...a3fb4efe
[0.9.115]: https://github.com/TrustTunnel/TrustTunnel/compare/881d1fd8...v0.9.115
[0.9.114]: https://github.com/TrustTunnel/TrustTunnel/compare/v0.9.87...881d1fd8
[0.9.87]: https://github.com/TrustTunnel/TrustTunnel/compare/e1b72906...v0.9.87
[0.9.77]: https://github.com/TrustTunnel/TrustTunnel/compare/8e018cd5...e1b72906
[0.9.61]: https://github.com/TrustTunnel/TrustTunnel/compare/a95f1ac9...8e018cd5
[0.9.56]: https://github.com/TrustTunnel/TrustTunnel/compare/v0.9.47...a95f1ac9
[0.9.47]: https://github.com/TrustTunnel/TrustTunnel/compare/07bf6696...v0.9.47
[0.9.45]: https://github.com/TrustTunnel/TrustTunnel/compare/v0.9.38...07bf6696
[0.9.38]: https://github.com/TrustTunnel/TrustTunnel/compare/ca3ca686...v0.9.38
[0.9.36]: https://github.com/TrustTunnel/TrustTunnel/compare/cfd1d175...ca3ca686
[0.9.30]: https://github.com/TrustTunnel/TrustTunnel/compare/02bff06b...cfd1d175
[0.9.29]: https://github.com/TrustTunnel/TrustTunnel/compare/fab0fa25...02bff06b
[0.9.28]: https://github.com/TrustTunnel/TrustTunnel/compare/v0.9.24...fab0fa25
[0.9.24]: https://github.com/TrustTunnel/TrustTunnel/compare/c0005a6...v0.9.24
[0.9.13]: https://github.com/TrustTunnel/TrustTunnel/commit/c0005a6
