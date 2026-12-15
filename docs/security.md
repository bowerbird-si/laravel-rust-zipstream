# Security

Review the trust boundaries, zip-slip prevention, SSRF guards, local filesystem containment, and bounded-memory streaming limits enforced by `laravel-rust-zipstream`.

## Security model

`laravel-rust-zipstream` treats archive entry names, output download names, remote URLs, and streamed entry bodies as untrusted input whenever they originate outside static application code. See the full [threat model](../design/threat-model.md) for adversary scenarios and mitigations, and see the [security policy](../SECURITY.md) to report a vulnerability privately.

## Path traversal and zip-slip prevention

Every file and directory path passes through `sanitize_entry_name` or `sanitize_directory_name` before entering the archive queue or ZIP encoder. Unsafe paths return `ZipStreamError::InvalidEntryName` in the core and `ZipStreamAdapterError::Core(ZipStreamError::InvalidEntryName { .. })` in the builder.

- Rejects `.` and `..` and any segment ending in a dot or space. Rejects Windows device stems `CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, and `LPT1`–`LPT9`, including case variants and names with extensions.
- Rejects backslashes (`\`), NUL bytes (`\0`), ASCII control characters (`0x00..=0x1F`, `0x7F`), Windows drive prefixes and colons (`:`), and Windows-illegal characters (`*`, `?`, `"`, `<`, `>`, `|`).
- Strips leading `/` and collapses repeated `/` only after rejecting unsafe characters and traversal segments.
- Validates every segment before and after ASCII transliteration (`ascii_filenames = true`).
- Enforces the ZIP specification's 65,535-byte entry name limit.

## HTTP download header safety

`build_http_headers` strips `"`, `'`, `\`, `;`, `\r`, `\n`, and ASCII control characters from the archive's `output_name`, trims whitespace, and encodes the result with RFC 5987 `filename*=UTF-8''...`. Control characters or line breaks in `content_type` or `content_disposition` are rejected with `ZipStreamError::InvalidOption`.

Downloads default to `Cache-Control: private, no-store` and omit `Pragma`. For downloads you intend to share via caches, call `public_cache(true)` to emit PHP's `Pragma: public` and `Cache-Control: public, must-revalidate`.

## Remote HTTP sources and SSRF guards

Remote HTTP/HTTPS file fetching (`HttpFile` in PHP) is **disabled by default** (`ZIPSTREAM_ALLOW_REMOTE_FILES=false`). Calling `add("https://...", ...)` or `add_remote(...)` fails closed with `ZipStreamAdapterError::RemoteFetchingDisabled` until explicitly enabled.

When you opt in (`allow_remote_files = true`), `RemoteFetchPolicy` enforces:

1. **Scheme restriction:** Only `https://` is permitted by default (`allow_insecure_http_remote_files = false`). Non-HTTP schemes (`file://`, `ftp://`, `gopher://`) and embedded URL credentials (`user:pass@host`) are always rejected.
2. **Host allowlist:** Set `ZIPSTREAM_ALLOWED_REMOTE_HOSTS` (or `allowed_remote_hosts`) to exact hostnames or dot-prefixed domain suffixes (`.cdn.example.com`) whenever remote origins are known.
3. **IP validation.** Rejects loopback, RFC 1918 private networks, CGNAT, link-local, IPv6 ULA, Azure's host-platform IP `168.63.129.16`, and other special-purpose ranges. IPv4-mapped IPv6 addresses are checked against the corresponding IPv4 address. Configure `RemoteFetchPolicy::denied_ips` to block additional addresses, including publicly routable addresses used internally.
4. **DNS pinning and no-proxy:** Resolves the hostname under `remote_connect_timeout`, fails closed if any returned IP is non-public or denied, disables system HTTP proxies (`.no_proxy()`), and pins `reqwest` to the validated `SocketAddr` list so DNS rebinding cannot redirect the connection to an internal host.
5. **Validated redirects:** Disables automatic redirects and manually follows at most `remote_max_redirects` (default `5`), re-running full URL, scheme, allowlist, DNS, and IP policy checks on every hop.
6. **Timeouts and byte limits.** The policy enforces connection and read timeouts and requests identity transfer encoding. When `max_entry_size` or `max_total_size` is configured, the adapter checks announced lengths and counts bytes as it reads. Both limits are unset by default.

## Local filesystem containment

- Windows UNC and device namespace prefixes such as `\\server\share`, `//server/share`, `\\?\`, and `\\.\` are rejected before filesystem access. Saved archive names also reject trailing dots or spaces and Windows device stems.
- Set `ZIPSTREAM_ALLOWED_ROOTS` or `config.allowed_roots` when paths come from dynamic data. Local sources and outputs check canonical paths against the allowed roots.
- On Unix, direct local reads open without following symlinks in the canonical path and check that the opened file is regular. Non-blocking open prevents a substituted FIFO from hanging the operation.
- On Unix, local output staging, atomic rename, and cleanup are relative to the same open directory descriptor. The adapter verifies its device and inode against the validated parent. Keep write access to the staging directory limited to trusted users. On non-Unix platforms, local output uses path-based validation and assumes trusted directories and ancestors throughout the write.
- Laravel Storage operations require an active application context. The adapter checks object metadata before opening a Storage stream and applies any configured byte cap while reading.

## Limits and bounded memory

- Archives stream in chunks of 64 KiB by default. Local, Laravel Storage, and HTTP source APIs reject chunk sizes outside `4096..=1_048_576`.
- The default entry-count limit is 100,000. The central directory is bounded together with the archive comment by `ZIPSTREAM_MAX_METADATA_BYTES`, which defaults to 16 MiB. Individual names and comments must fit the ZIP format's 65,535-byte fields.
- Archive comments cannot contain the end-of-central-directory signature `PK\x05\x06`.
- An entry failure during streaming suppresses the central directory and End of Central Directory (EOCD). Heuristic recovery tools may still scan raw stored payload bytes.

## What your application must still do

- Authorize every download route before queuing files; `laravel-rust-zipstream` does not check user permissions on paths, storage keys, or URLs.
- Configure `allowed_roots` when accepting dynamic local paths, and configure `allowed_remote_hosts` plus `max_entry_size` / `max_total_size` whenever `allow_remote_files = true`.
- Rate-limit expensive archive endpoints to bound concurrent CPU and bandwidth consumption.
