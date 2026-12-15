# Threat model

`laravel-rust-zipstream` builds and streams ZIP and ZIP64 archives from in-memory buffers, local files, Laravel Storage disks, and optionally (when explicitly enabled) remote HTTP/HTTPS URLs.

## Trust boundaries

| Trusted | Untrusted |
| --- | --- |
| Application configuration (`ZipStreamConfig`, `ArchiveOptions`, `Limits`, `RemoteFetchPolicy`, `allowed_roots`) | Archive entry names supplied from user records, filenames, or storage keys (zip-slip / path traversal, control characters, NUL bytes, Windows drive letters) |
| Application-selected file sources when static | Output archive filenames passed to HTTP `Content-Disposition` headers (header injection via CR/LF, quotes, semicolons) |
| Local filesystem under `allowed_roots` | Remote HTTP/HTTPS URLs when `allow_remote_files = true` (SSRF against loopback, private, link-local, metadata endpoints, DNS rebinding, redirect chains, unbounded response bodies) |
| | Entry data streams and file sizes (unbounded memory buffering, archive/entry size exhaustion, entry count floods, FIFOs/device nodes blocking reads) |

Adversaries:

- A user or attacker who controls entry names in a dynamically generated archive and tries to inject `../` path traversal, absolute paths, drive letters (`C:\`), backslashes, or NUL bytes so downstream extractors write outside the extraction directory (Zip Slip).
- An attacker who controls the download filename and attempts HTTP response header splitting (`\r\n`) or parameter injection (`;`, `"`) in `Content-Disposition`.
- An attacker who supplies or influences a remote URL when remote fetching is enabled, attempting SSRF to cloud metadata services (`169.254.169.254`, `fd00:ec2::254`), loopback (`127.0.0.0/8`, `::1`), RFC 1918 / RFC 6598 / ULA private networks, IPv4-mapped IPv6 addresses (`::ffff:127.0.0.1`), DNS rebinding, non-HTTP schemes (`file://`, `gopher://`), or redirects from a public host to an internal IP.
- An attacker who triggers an archive containing huge files, slow/stalled remote bodies, or tens of thousands of entries to exhaust server RAM, disk space, or worker connections.
- A local path pointing outside `allowed_roots`, via symlinks, or at a special file (FIFO, device node, directory) that would block or leak unintended files.

## Assets

- Integrity of extracted archives on client machines: no archive produced by this library contains path traversal segments, absolute paths, drive prefixes, backslashes, or NUL bytes in entry names.
- Isolation of internal networks and cloud metadata endpoints: remote HTTP fetching is disabled by default and, when enabled, every connection and redirect target is resolved and validated against a strict IP blocklist with pinned socket addresses.
- Server memory and availability: archive streaming runs in bounded memory using fixed-size chunk buffers (default 64 KiB, capped at 1 MiB) and enforces configurable limits on entry count, per-entry uncompressed size, total uncompressed size, and remote fetch timeouts.
- Confidentiality of server filesystem: local file reads reject special files (non-regular files) and enforce `allowed_roots` containment when configured; error messages never leak raw file bytes or credentials.

## Threats and mitigations

| Threat | Mitigation | Where |
| --- | --- | --- |
| Zip Slip / path traversal in archive entry names (`../`, `..\`, `/etc/passwd`, `C:\evil`, NUL bytes) | `sanitize_entry_name` rejects empty names, NUL bytes, ASCII control characters, backslashes (`\`), Windows drive prefixes (`C:`), `.` and `..` path segments, and Windows-illegal filename characters (`:`, `*`, `?`, `"`, `<`, `>`, `\|`). Leading `/` is stripped and duplicate `/` collapsed only after rejecting backslashes and traversal segments. Unlike `maennchen/zipstream-php`, unsafe paths fail closed with `ZipStreamError::InvalidEntryName` instead of silently passing `..` through. | `crates/laravel-rust-zipstream-core/src/path.rs` |
| HTTP header injection in `Content-Disposition` download filename | `build_http_headers` strips `"`, `'`, `\`, `;`, `\r`, `\n`, and all ASCII control characters from `output_name`, trims whitespace, and RFC 5987 percent-encodes `filename*=UTF-8''...`. Rejects CR/LF in `content_type` and `content_disposition`. | `crates/laravel-rust-zipstream-core/src/headers.rs` |
| SSRF via remote HTTP/HTTPS sources | Remote fetching is **off by default** (`allow_remote_files = false`). When explicitly enabled, `RemoteFetchPolicy` enforces: only `http`/`https` schemes (HTTPS-only by default unless `allow_http = true`), optional host allowlist, DNS resolution followed by IP validation rejecting loopback, private (RFC 1918, ULA `fc00::/7`), link-local (`169.254.0.0/16`, `fe80::/10`), CGNAT (`100.64.0.0/10`), multicast, unspecified, broadcast, documentation/benchmark/reserved ranges, and IPv4-mapped/compatible IPv6 addresses. Connections bind directly to the validated `SocketAddr` (preventing DNS rebinding), follow at most `max_redirects` (default 5) with full URL + DNS + IP re-validation on every hop, and enforce connect, read, and total timeouts. | `crates/laravel-rust-zipstream/src/remote.rs` |
| Memory exhaustion while streaming large files or archives | `ZipStream` streams entry bytes in bounded chunks (`chunk_size`, default 64 KiB, clamped to 4 KiB..=1 MiB) directly into the sink writer or incremental raw DEFLATE encoder (`flate2`) without buffering whole files in memory. Central directory records are bounded by `max_entries` (default 100,000) and header/comment length caps (65,535 bytes per ZIP spec). | `crates/laravel-rust-zipstream-core/src/writer.rs`, `crates/laravel-rust-zipstream-core/src/config.rs` |
| Unbounded archive size or zip bomb / DoS via oversized sources | `Limits` enforces `max_entries`, `max_entry_size`, `max_total_size`, and `max_comment_bytes` using checked 64-bit arithmetic, aborting streaming as soon as any limit is exceeded before reading further bytes. Remote sources enforce both `Content-Length` pre-checks and incremental byte counting while reading. | `crates/laravel-rust-zipstream-core/src/config.rs`, `crates/laravel-rust-zipstream-core/src/writer.rs`, `crates/laravel-rust-zipstream/src/remote.rs` |
| Local file disclosure or blocking on FIFOs / symlinks | Local file additions open with non-blocking / regular-file checks (`fstat` verifying `is_file()`) so FIFOs, sockets, and device nodes cannot hang workers. When `allowed_roots` is configured, canonicalized paths are verified to stay within one of the configured roots before opening, rejecting symlink escapes. | `crates/laravel-rust-zipstream/src/sources.rs` |
| ZIP64 / 32-bit integer overflow and corrupt archives | Checked arithmetic throughout offset and size tracking. When `enable_zip64 = false`, exceeding `u32::MAX` for entry size, local header offset, CD size, or CD offset, or reaching `0xFFFF` entries fails with `ZipStreamError::Overflow`. When `enable_zip64 = true`, ZIP64 extra fields, 64-bit data descriptors, and ZIP64 EOCD + Locator are emitted accurately. | `crates/laravel-rust-zipstream-core/src/writer.rs`, `crates/laravel-rust-zipstream-core/src/format.rs` |
| Parser crashes or panics on untrusted names, URLs, or headers | `#![forbid(unsafe_code)]`, `clippy::unwrap_used = "deny"`, `clippy::expect_used = "deny"`. Fuzz targets exercise entry-name sanitization, conflict renaming, HTTP header encoding, and remote URL / SSRF policy validation with committed seed corpora. | `crates/laravel-rust-zipstream-core/src/`, `crates/laravel-rust-zipstream/src/`, `fuzz/` |

## Assumptions

- Applications that enable `allow_remote_files = true` should additionally configure an explicit `allowed_hosts` allowlist whenever the set of remote file origins is known.
- Applications that pass user-supplied local paths should configure `allowed_roots` or prefer `add_from_disk` with `laravel::storage::Disk`, which already enforces disk root containment.
- Streaming ZIP downloads cannot retract HTTP status `200 OK` once bytes have started flowing to the client; if an entry fails mid-stream, the stream terminates cleanly without writing a valid End of Central Directory so clients detect truncation rather than accepting a silently incomplete archive.

## Pre-release verification

Before releasing, run the independent `review-port` audit, the independent security review, all PHP parity conformance and security tests, `unzip -t` extraction verification, and the fuzz targets over their seed corpora.
