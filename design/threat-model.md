# Threat model

`laravel-rust-zipstream` builds and streams ZIP and ZIP64 archives from in-memory buffers, local files, Laravel Storage disks, and optionally (when explicitly enabled) remote HTTP/HTTPS URLs.

## Trust boundaries

| Trusted | Untrusted |
| --- | --- |
| Application configuration (`ZipStreamConfig`, `ArchiveOptions`, `Limits`, `RemoteFetchPolicy`, `allowed_roots`) | Archive entry names supplied from user records, filenames, or storage keys (zip-slip / path traversal, control characters, NUL bytes, Windows drive letters, reserved device names, trailing dots or spaces) |
| Application-selected file sources when static | Output archive filenames passed to HTTP `Content-Disposition` headers (header injection via CR/LF, quotes, semicolons) |
| Local filesystem under `allowed_roots` | Remote HTTP/HTTPS URLs when `allow_remote_files = true` (SSRF against loopback, private, link-local, metadata endpoints, DNS rebinding, redirect chains, unbounded response bodies) |
| | Entry data streams and file sizes (unbounded memory buffering, archive/entry size exhaustion, entry count floods, FIFOs/device nodes blocking reads) |

Adversaries:

- A user or attacker who controls entry names in a dynamically generated archive and tries to inject `../` path traversal, absolute paths, drive letters (`C:\`), backslashes, or NUL bytes so downstream extractors write outside the extraction directory (Zip Slip).
- An attacker who controls the download filename and attempts HTTP response header splitting (`\r\n`) or parameter injection (`;`, `"`) in `Content-Disposition`.
- An attacker who supplies or influences a remote URL when remote fetching is enabled, attempting SSRF to cloud metadata services (`169.254.169.254`, `fd00:ec2::254`) or Azure’s host-platform IP (`168.63.129.16`), loopback (`127.0.0.0/8`, `::1`), RFC 1918 / RFC 6598 / ULA private networks, IPv4-mapped IPv6 addresses (`::ffff:127.0.0.1`), DNS rebinding, non-HTTP schemes (`file://`, `gopher://`), or redirects from a public host to an internal IP.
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
| Zip Slip and filename aliasing | Entry paths reject traversal segments, Windows drive prefixes, backslashes, control characters, empty paths, trailing dots or spaces, and reserved Windows device stems such as `CON`, `NUL`, and `LPT1`. Every segment is checked before and after ASCII transliteration. Saved archive filenames follow the same segment rules. | `path.rs`, `output.rs` |
| Header injection and shared caching of authenticated downloads | The builder emits an RFC 5987 download filename and rejects control characters in header options. Downloads default to `Cache-Control: private, no-store` with no `Pragma` header. Applications can opt into PHP's public cache headers via `public_cache(true)`. | `headers.rs`, `builder.rs` |
| SSRF via remote HTTP sources | Fetching requires explicit opt-in and defaults to HTTPS only. Literal IPs and every DNS result are checked, including the IPv4 addresses represented by mapped IPv6 addresses. The blocklist includes Azure's `168.63.129.16`. Deployments can add exact addresses through `denied_ips`. Socket addresses are pinned, proxies are disabled, and every redirect is checked again. | `remote.rs` |
| Memory exhaustion by archive metadata | `max_metadata_bytes` defaults to 16 MiB and bounds the sum of central directory records (including ZIP64 extras) and the archive comment. Entry count and individual name and comment sizes have separate caps. The encoder rejects archive comments containing the EOCD signature `PK\x05\x06`. | `config.rs`, `encoder.rs`, `builder.rs` |
| Unbounded payload size | The encoder uses chunks between 4 KiB and 1 MiB. Per-entry and aggregate uncompressed byte limits are configurable and unset by default. Local, Storage, and remote sources check known lengths before reading and count streamed bytes against configured caps. The builder checks known queued payload sizes before retaining entries. | `config.rs`, `sources.rs`, `remote.rs`, `builder.rs` |
| Local file disclosure or blocking on special files | UNC and device namespace paths (`\\server\share`, `//server/share`, `\\?\`, and `\\.\`) are rejected before filesystem I/O. Direct Unix local reads open without following symlinks in the canonical path, use non-blocking open, and verify that the opened descriptor refers to a regular file. Configured `allowed_roots` are checked against canonical paths. | `sources.rs` |
| Redirecting local output by swapping its directory | Unix staging creation, atomic publication, and cleanup use the same open parent directory descriptor. The adapter checks its device and inode against the validated parent. Non-Unix output uses path validation and assumes trusted directories and ancestors. | `output.rs` |
| ZIP64 sentinel values and integer overflow | Checked arithmetic tracks byte counts and offsets. Values at or above the reserved 32-bit or 16-bit sentinel thresholds require ZIP64. Local headers carry both ZIP64 size fields when required. Central directory records include only the ZIP64 fields corresponding to sentinel values. | `encoder.rs`, `format.rs` |
| Parser crashes or panics on untrusted names, URLs, or headers | `#![forbid(unsafe_code)]`, `clippy::unwrap_used = "deny"`, `clippy::expect_used = "deny"`. Fuzz targets exercise entry-name sanitization, conflict renaming, HTTP header encoding, and remote URL / SSRF policy validation with committed seed corpora. | `crates/laravel-rust-zipstream-core/src/`, `crates/laravel-rust-zipstream/src/`, `fuzz/` |

## Assumptions

- Applications that enable `allow_remote_files = true` should additionally configure an explicit `allowed_hosts` allowlist whenever the set of remote file origins is known.
- Configure `allowed_roots` for direct local paths. Restrict write access to output directories because anyone who can edit their entries can interfere with staging or published archives.
- Laravel Storage metadata preflight rejects a known oversized object before a read-through disk can promote it. The framework's local `Disk` backend controls file opening and can block on a FIFO. Keep untrusted users from creating special files under configured Storage roots.
- Once a response starts, an entry failure stops streaming and suppresses the central directory and EOCD. The HTTP status may already be committed. Heuristic recovery tools may still scan raw stored payload bytes.

## Pre-release verification

Before releasing, run the independent `review-port` audit, the independent security review, all PHP parity conformance and security tests, `unzip -t` extraction verification, and the fuzz targets over their seed corpora.
