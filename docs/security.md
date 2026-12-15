# Security

Review the trust boundaries, zip-slip prevention, SSRF guards, local filesystem containment, and bounded-memory streaming limits enforced by `laravel-rust-zipstream`.

## Security model

`laravel-rust-zipstream` treats archive entry names, output download names, remote URLs, and streamed entry bodies as untrusted input whenever they originate outside static application code. See the full [threat model](../design/threat-model.md) for adversary scenarios and mitigations, and see the [security policy](../SECURITY.md) to report a vulnerability privately.

## Path traversal and zip-slip prevention

Every file and directory path passes through `sanitize_entry_name` or `sanitize_directory_name` before entering the archive queue or ZIP encoder. Unsafe paths fail closed with `ZipStreamError::InvalidEntryName`:

- Rejects `.` and `..` path segments (including trailing-dot and trailing-space variants such as `.. ` and `...`).
- Rejects backslashes (`\`), NUL bytes (`\0`), ASCII control characters (`0x00..=0x1F`, `0x7F`), Windows drive prefixes and colons (`:`), and Windows-illegal characters (`*`, `?`, `"`, `<`, `>`, `|`).
- Strips leading `/` and collapses repeated `/` only after rejecting unsafe characters and traversal segments.
- Re-validates every segment after ASCII transliteration (`ascii_filenames = true`) so transliteration can never introduce `.`, `..`, empty segments, or disallowed punctuation.
- Enforces the ZIP specification's 65,535-byte entry name limit.

## HTTP download header safety

`build_http_headers` strips `"`, `'`, `\`, `;`, `\r`, `\n`, and ASCII control characters from the archive's `output_name`, trims whitespace, and encodes the result with RFC 5987 `filename*=UTF-8''...`. Control characters or line breaks in `content_type` or `content_disposition` are rejected with `ZipStreamError::InvalidOption`.

## Remote HTTP sources and SSRF guards

Remote HTTP/HTTPS file fetching (`HttpFile` in PHP) is **disabled by default** (`ZIPSTREAM_ALLOW_REMOTE_FILES=false`). Calling `add("https://...", ...)` or `add_remote(...)` fails closed with `ZipStreamAdapterError::RemoteFetchingDisabled` until explicitly enabled.

When you opt in (`allow_remote_files = true`), `RemoteFetchPolicy` enforces:

1. **Scheme restriction:** Only `https://` is permitted by default (`allow_insecure_http_remote_files = false`). Non-HTTP schemes (`file://`, `ftp://`, `gopher://`) and embedded URL credentials (`user:pass@host`) are always rejected.
2. **Host allowlist:** Set `ZIPSTREAM_ALLOWED_REMOTE_HOSTS` (or `allowed_remote_hosts`) to exact hostnames or dot-prefixed domain suffixes (`.cdn.example.com`) whenever remote origins are known.
3. **Public IP validation:** Rejects loopback (`127.0.0.0/8`, `::1`), RFC 1918 private networks (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`), CGNAT (`100.64.0.0/10`), link-local and cloud metadata ranges (`169.254.0.0/16`, `fe80::/10`), IPv6 ULA (`fc00::/7`), NAT64, 6to4, multicast, unspecified, documentation, reserved ranges, and IPv4-mapped IPv6 addresses (`::ffff:127.0.0.1`, `::ffff:169.254.169.254`).
4. **DNS pinning and no-proxy:** Resolves the hostname under `remote_connect_timeout`, fails closed if **any** returned IP is non-public, disables system HTTP proxies (`.no_proxy()`), and pins `reqwest` to the validated `SocketAddr` list so DNS rebinding cannot redirect the connection to an internal host.
5. **Validated redirects:** Disables automatic redirects and manually follows at most `remote_max_redirects` (default `5`), re-running full URL, scheme, allowlist, DNS, and public-IP checks on every hop.
6. **Timeouts and byte limits:** Enforces `remote_connect_timeout` (default 5 s), `remote_read_timeout` (default 30 s), identity transfer encoding (no transparent decompression bomb amplification), `Content-Length` pre-checks, and incremental streamed byte counting against `max_entry_size`.

## Local filesystem containment

- **Regular files only:** On Unix, local file reads open with `O_NONBLOCK` and verify `metadata.is_file()` on the opened descriptor so FIFOs, sockets, directories, and device nodes cannot block worker tasks.
- **Root containment (`allowed_roots`):** Set `ZIPSTREAM_ALLOWED_ROOTS` (or `config.allowed_roots`) whenever local paths come from dynamic data. Both local input sources and `save_to` / `cache` outputs canonicalize paths and reject escapes outside those roots, including via symbolic links. Prefer `add_from_disk` with `laravel::storage::Disk` for application-managed storage.

## Limits and bounded memory

- Archives stream through `ZipArchiveEncoder` in reusable fixed-size chunks (`chunk_size`, default 64 KiB, bounded to `4096..=1_048_576`) without buffering entire files or archives in memory.
- `Limits` enforces `max_entries` (default `100_000`), `max_entry_size`, `max_total_size`, and `max_comment_bytes` using checked 64-bit arithmetic.
- If a source fails or exceeds a limit mid-stream, streaming terminates without writing an End of Central Directory so ZIP clients detect truncation rather than accepting a silently incomplete archive.

## What your application must still do

- Authorize every download route before queuing files; `laravel-rust-zipstream` does not check user permissions on paths, storage keys, or URLs.
- Configure `allowed_roots` when accepting dynamic local paths, and configure `allowed_remote_hosts` plus `max_entry_size` / `max_total_size` whenever `allow_remote_files = true`.
- Rate-limit expensive archive endpoints to bound concurrent CPU and bandwidth consumption.
