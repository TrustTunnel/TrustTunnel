# TrustTunnel Deep Link Specification

This document describes the deep link URI scheme used to share TrustTunnel
endpoint configurations between devices and applications.

Status: version 2

- version 2: The static connection parameters (`hostname`, `addresses`,
  `username`, `password`) may be omitted when tag `0x0E` (`subscription_url`)
  is present.
- version 1: Added fields for version, server display name, and DNS upstreams.
- draft 2: Changed format to tt://? to use case-sensitive URL part (query) instead of case-insensitive (host)
- draft 1: Initial specification

Tag `0x0E` (`subscription_url`) was introduced together with version 2, but
the tag itself does not require version 2: a version-1 payload that carries all
four static connection parameters may also carry `0x0E`. The optional tags
`0x0F` (`client_random_auth_key`) and `0x10` (`tls_profile`) were added later
without changing the version. Clients that do not implement a tag ignore it
and fall back to their default behavior.

`0x10` (`tls_profile`) carries a numeric `TlsProfile` identifier. A
profile-name string form of this tag existed only in the withdrawn
`1.3.0-rc.3` pre-release. This specification rejects that string form, and a
client that implements it must be updated to read the numeric form.

---

## URI Format

```uri
tt://?<base64url-encoded payload>
```

- **Scheme**: `tt`
- **Payload**: The endpoint configuration is serialized into a binary format,
  then encoded using [Base64url](https://datatracker.ietf.org/doc/html/rfc4648#section-5)
  (URL-safe Base64 without padding).

### Why Base64url?

Standard Base64 uses `+` and `/` characters that require percent-encoding in
URIs. Base64url replaces them with `-` and `_`, making the result safe to embed
directly in a URI without escaping. Padding (`=`) is omitted.

---

## Binary Payload Format

The payload is a compact binary encoding of the endpoint configuration fields
exported by `trusttunnel_endpoint`.

### Wire Layout

Each field is encoded as a **Tag–Length–Value (TLV)** entry:

| Component | Encoding | Description |
| --- | --- | --- |
| **Tag** | TLS varint | Field identifier (see table below) |
| **Length** | TLS varint | Byte length of the value that follows |
| **Value** | *Length* bytes | Field-specific payload |

A parser MUST ignore unknown tags to allow forward-compatible extensions.

### TLS Variable-Length Integer Encoding

Tag and Length use the variable-length integer encoding defined in
[RFC 9000 §16](https://www.rfc-editor.org/rfc/rfc9000.html#section-16)
(QUIC / TLS 1.3). The two most-significant bits of the first byte encode the
length of the integer:

| 2-MSB | Integer size | Usable bits | Max value |
| --- | --- | --- | --- |
| `00` | 1 byte | 6 | 63 |
| `01` | 2 bytes | 14 | 16 383 |
| `10` | 4 bytes | 30 | 1 073 741 823 |
| `11` | 8 bytes | 62 | 4 611 686 018 427 387 903 |

Multi-byte varints are in **network byte order** (big-endian). In practice,
current tags fit in a single byte (`00` prefix) and lengths under 16 384 fit
in one or two bytes.

### Value Types

| Type | Description |
| --- | --- |
| VarInt | TLS variable-length integer (see encoding above) |
| Byte | 1 byte: an unsigned integer in the range `0x00`..`0xFF` |
| Bool | 1 byte: `0x01` = true, `0x00` = false |
| String | UTF-8 encoded bytes |
| Bytes | Raw binary data |
| String[] | Length-prefixed sequence of strings: each element is encoded as a VarInt length followed by UTF-8 bytes. The TLV value field contains the concatenation of all length-prefixed elements. |

### Field Tags

| Tag | Field | Value type | Value encoding | Required |
| --- | --- | --- | --- | --- |
| `0x00` | `version` | VarInt | Deep link format version (see Versioning below) | no (default `0`) |
| `0x01` | `hostname` | String | UTF-8 string | yes * |
| `0x02` | `addresses` | String | UTF-8, one `address:port` per entry; multiple entries are encoded as separate TLVs with the same tag | yes * |
| `0x03` | `custom_sni` | String | UTF-8 string | no |
| `0x04` | `has_ipv6` | Bool | 1 byte: `0x01` = true, `0x00` = false | no (default `true`) |
| `0x05` | `username` | String | UTF-8 string | yes * |
| `0x06` | `password` | String | UTF-8 string | yes * |
| `0x07` | `skip_verification` | Bool | 1 byte: `0x01` = true, `0x00` = false | no (default `false`) |
| `0x08` | `certificate` | Bytes | Concatenated DER-encoded certificates (raw binary); omit if the chain is verified by system CAs | no |
| `0x09` | `upstream_protocol` | Byte | 1 byte: `0x01` = `http2`, `0x02` = `http3` | no (default `http2`) |
| `0x0A` | `anti_dpi` | Bool | 1 byte: `0x01` = true, `0x00` = false | no (default `false`) |
| `0x0B` | `client_random_prefix` | String | UTF-8 hex-encoded string in the following format: `prefix[/mask]` | no |
| `0x0C` | `name` | String | Human-readable server name for display in the client UI | no |
| `0x0D` | `dns_upstreams` | String[] | List of DNS upstream addresses (e.g. `"1.1.1.1"`, `"tls://dns.example.com"`, `"https://dns.example.com/dns-query"`) | no |
| `0x0E` | `subscription_url` | String | HTTPS subscription URL; may embed HTTP Basic Auth credentials in the userinfo component | no |
| `0x0F` | `client_random_auth_key` | String | UTF-8 hex-encoded auth key; the client derives its TLS `client_random` from it and the SNI | no |
| `0x10` | `tls_profile` | Byte | 1 byte: `0x00` = `chrome`, `0x01` = `chrome_canary`, `0x02` = `safari`, `0x03` = `firefox`, `0x04` = `okhttp`, `0x05` = `openssl`, `0x06` = `boringssl` (no mimicry) | no (default `chrome`) |

\* Static connection parameters (`hostname`, `addresses`, `username`,
`password`). Required unless the `subscription_url` tag (`0x0E`) is present.
When `subscription_url` is present, they are OPTIONAL and serve as a fallback
for the initial connection attempt if the first subscription fetch fails.

The `tls_profile` values are defined by this format and match
[`VpnTlsProfile`](https://github.com/TrustTunnel/TrustTunnelClient/blob/main/common/include/vpn/utils.h)
in TrustTunnelClient. The client configuration uses names for the same
profiles. A parser MUST reject a `tls_profile` value it does not know. When the
tag is absent, the client uses `chrome`.

### Encoding Rules

1. Fields MAY appear in any order.
2. Tag `0x02` (`addresses`) MAY appear more than once; each occurrence adds one
   address to the list. All other tags MUST appear at most once; if duplicated,
   the last occurrence wins.
3. Boolean fields that match their default value MAY be omitted to save space.
4. A parser MUST reject a payload that is missing any required field and does
   not contain a `subscription_url` tag.
5. Encoders conforming to this document MUST emit `version` = 1 when all four
   static connection parameters (`hostname`, `addresses`, `username`,
   `password`) are present and non-empty, even if `subscription_url` is also
   present, so parsers that only support version 1 can import the link and
   ignore tag `0x0E`. Encoders MUST emit `version` = 2 when any of them is
   omitted, which is allowed only when `subscription_url` is present (for
   example, a subscription-only payload).
6. When tag `0x0E` (`subscription_url`) is present, any other tag MAY be
   omitted. A "subscription-only" payload contains only tags `0x00` and
   `0x0E`; clients importing it must complete a successful subscription fetch
   before they can connect.
7. A parser MUST reject a `subscription_url` value that does not start with
   `https://`.
8. A parser that implements tag `0x0E` MUST process it regardless of the
   payload `version`, and MUST NOT gate subscription handling on the version.

---

## Example

Given the following exported endpoint configuration:

```toml
hostname = "vpn.example.com"
addresses = ["1.2.3.4:443"]
custom_sni = "example.org"
has_ipv6 = true
username = "premium"
password = "s3cretPass"
skip_verification = false
certificate = """
-----BEGIN CERTIFICATE-----
MIIDijCCAxGgAwIBAgISBcSirIQr2Y8pK6reoWtJhyXZMAoGCCqGSM49BAMDMDIx
...
-----END CERTIFICATE-----
"""
upstream_protocol = "http2"
anti_dpi = false
```

### Encoding Steps

1. **Serialize** each field into TLV entries:

   ```text
   Tag=0x01  Len=15  Value="vpn.example.com"
   Tag=0x02  Len=11  Value="1.2.3.4:443"
   Tag=0x03  Len=11  Value="example.org"
   Tag=0x04  Len=1   Value=0x01              (has_ipv6 = true)
   Tag=0x05  Len=7   Value="premium"
   Tag=0x06  Len=10  Value="s3cretPass"
   Tag=0x08  Len=N   Value=<concatenated DER bytes of the certificate chain>
   Tag=0x09  Len=1   Value=0x01              (http2)
   ```

   Fields at their default value (`skip_verification = false`,
   `anti_dpi = false`) are omitted.

2. **Concatenate** all TLV entries into a single byte buffer.

3. **Base64url-encode** the buffer (no padding).

4. **Construct** the URI:

   ```uri
   tt://?AQAL...  (full Base64url string)
   ```

---

## Versioning

The deep link format carries an explicit version number in tag `0x00`.

- If the `0x00` tag is absent, parsers MUST assume **version 0**.
- The value is encoded as a VarInt.
- The first explicitly versioned format is **version 1**.
- A client MUST reject a deep link whose version is higher than the maximum
  version it supports.
- A client MUST accept deep links that conform to this specification with a
  version equal to or lower than the maximum version it supports (backward
  compatibility).
- The version states which required-field rules the payload relies on. It
  does not indicate which optional tags are present, so a parser MUST NOT use
  it to decide whether to process a tag it implements.

---

## Platform Integration

### Mobile (iOS / Android)

Register the `tt` scheme in the application manifest. When the OS dispatches a
deep link:

1. Strip the `tt://?` prefix.
2. Base64url-decode the remainder.
3. Parse the TLV binary payload.
4. Populate the endpoint configuration and present it to the user for
   confirmation before connecting.

### Desktop (macOS / Windows / Linux)

The `tt://?` URI can be passed as a command-line argument or handled via OS URI
scheme registration. The TrustTunnel client or setup wizard parses the payload
using the same decode logic.

### QR Codes

The `tt://?` URI is short enough to be embedded in a QR code for easy scanning,
enabling zero-typing configuration sharing.

---

## Security Considerations

- **Credentials in the URI**: The deep link contains the `username` and
  `password` in cleartext (after decoding). Even the `subscription_url`
  embeds the user credentials in clear text. Treat deep link URIs with the same
  care as passwords. Do not log or persist them unnecessarily.
- **Certificate pinning**: When `certificate` is present and
  `skip_verification` is `false`, the client MUST verify the endpoint
  certificate against the provided PEM chain.
- **User confirmation**: Clients SHOULD display the decoded configuration to the
  user and require explicit confirmation before establishing a connection.
- **URI length**: Very large PEM certificate chains may produce long URIs.
  Implementations should handle URIs up to at least 8 KiB. For QR code use,
  consider whether the certificate field can be omitted when the endpoint uses a
  publicly trusted CA.
