# Configuration

Configure `laravel-rust-zipstream` through `ZIPSTREAM_*` environment variables or `ZipStreamConfig` in code, and validate every setting at application boot.

## Environment variables

Registering `ZipStreamServiceProvider` loads `ZipStreamConfig` from environment variables and calls `ZipStreamConfig::validate()` during boot. Malformed boolean, enum, or numeric values fail startup instead of falling back silently.

| Environment variable | Field | Default | PHP equivalent |
| --- | --- | --- | --- |
| `ZIPSTREAM_PREDICT_SIZE` | `predict_size` | `true` | `zipstream.predict_size` |
| `ZIPSTREAM_COMPRESSION_METHOD` | `compression_method` | `store` | `zipstream.compression_method` |
| `ZIPSTREAM_DEFLATE_LEVEL` | `deflate_level` | `6` | `ZipStream::$defaultDeflateLevel` |
| `ZIPSTREAM_ASCII_FILENAMES` | `ascii_filenames` | `true` | `zipstream.ascii_filenames` |
| `ZIPSTREAM_CONFLICT_STRATEGY` | `conflict_strategy` | `skip` | `zipstream.conflict_strategy` |
| `ZIPSTREAM_CASE_INSENSITIVE_CONFLICTS` | `case_insensitive_conflicts` | `true` | `zipstream.case_insensitive_conflicts` |
| `ZIPSTREAM_ENABLE_ZIP64` | `enable_zip64` | `true` | `ZipStream::$enableZip64` |
| `ZIPSTREAM_ENABLE_ZERO_HEADER` | `enable_zero_header` | `true` | `ZipStream::$defaultEnableZeroHeader` |
| `ZIPSTREAM_ALLOW_REMOTE_FILES` | `allow_remote_files` | `false` | Opt-in guard for `HttpFile` |
| `ZIPSTREAM_ALLOW_INSECURE_HTTP` | `allow_insecure_http_remote_files` | `false` | HTTPS-only default for `HttpFile` |
| `ZIPSTREAM_ALLOWED_REMOTE_HOSTS` | `allowed_remote_hosts` | empty | Comma-separated host allowlist |
| `ZIPSTREAM_ALLOWED_ROOTS` | `allowed_roots` | empty | Comma-separated local directory roots |
| `ZIPSTREAM_MAX_METADATA_BYTES` | `max_metadata_bytes` | `16777216` | Central directory records and archive comment budget |
| `ZIPSTREAM_MAX_ENTRIES` | `max_entries` | `100000` | Entry count cap |
| `ZIPSTREAM_MAX_ENTRY_SIZE` | `max_entry_size` | unset | Per-entry uncompressed byte cap |
| `ZIPSTREAM_MAX_TOTAL_SIZE` | `max_total_size` | unset | Archive uncompressed byte cap |
| `ZIPSTREAM_CHUNK_SIZE` | `chunk_size` | `65536` | Bounded read/encode buffer (`4096..=1048576`) |
| `ZIPSTREAM_REMOTE_CONNECT_TIMEOUT` | `remote_connect_timeout` | `5` (seconds) | DNS + TCP/TLS connect timeout |
| `ZIPSTREAM_REMOTE_READ_TIMEOUT` | `remote_read_timeout` | `30` (seconds) | Idle read timeout for remote bodies |
| `ZIPSTREAM_REMOTE_MAX_REDIRECTS` | `remote_max_redirects` | `5` | Maximum validated redirect hops |

## Configuring in application code

Override `ZipStreamConfig` inside `Application::configure().with_config(...)` or pass a `ZipStreamConfig` directly to `ZipBuilder::new(config)`:

```rust
use std::path::PathBuf;
use laravel::Application;
use laravel_rust_zipstream::{
    CompressionMethod, ConflictStrategy, ZipStreamConfig, ZipStreamServiceProvider,
};

fn build_app() -> Application {
    Application::configure()
        .with_providers(|providers| {
            providers.add(ZipStreamServiceProvider::new());
        })
        .with_config(|config, _env| {
            let zip = config.section_mut::<ZipStreamConfig>();
            zip.compression_method = CompressionMethod::Store;
            zip.conflict_strategy = ConflictStrategy::Rename;
            zip.allowed_roots = vec![PathBuf::from("/var/app/exports")];
            zip.max_entries = 10_000;
            zip.max_entry_size = Some(100 * 1024 * 1024);
            zip.max_total_size = Some(2 * 1024 * 1024 * 1024);
        })
        .create()
}
```

## Compression and size prediction

- **`store` (default):** Copies file bytes without compression. When `predict_size` is `true` and every queued entry has a known size, `ZipBuilder::can_predict_zip_size()` returns `true` and `response()` sends an exact `Content-Length` header so browsers show download progress.
- **`deflate`:** Compresses entries with raw DEFLATE at `deflate_level` (`0..=9`, default `6`). Because compressed output length is unknown before reading, `can_predict_zip_size()` returns `false` and the response streams with chunked transfer encoding.

You can override compression per file with `ZipFile::set_compression_method(CompressionMethod::Deflate)` and `ZipFile::set_deflate_level(9)`.

## Conflict strategies

When two queued entries resolve to the same normalized archive path:

- **`skip` (default):** Keeps the first entry and ignores the duplicate.
- **`replace`:** Replaces the earlier entry with the newer one.
- **`rename`:** Appends `_1`, `_2`, ... before the file extension (`docs/file.txt` becomes `docs/file_1.txt`, `README` becomes `README_1`).

With `case_insensitive_conflicts = true` (the default), `Report.txt` and `report.TXT` are treated as the same path so archives extract cleanly on Windows and macOS.

## Remote fetch policy

Remote HTTP/HTTPS sources are disabled by default (`allow_remote_files = false`). To enable them safely, set `allow_remote_files = true` and restrict `allowed_remote_hosts` to exact hostnames or dot-prefixed domain suffixes (for example `.cdn.example.com`). See [Security](security.md) for every SSRF check applied on each connection and redirect hop.

For a deployment that routes public IPs internally, build a `RemoteFetchPolicy` with `.denied_ips(Vec<IpAddr>)`. Pass it to `RemoteSource::new`, wrap the source in a `ZipFile`, and queue it with `ZipBuilder::add_file`. The deny list applies to literal addresses and DNS results on every hop.

## Error handling on invalid config

`ZipStreamConfig::validate()` returns `ConfigError` when:

- Any `ZIPSTREAM_*` environment variable cannot be parsed as its expected type.
- `deflate_level` is outside `0..=9`.
- `max_metadata_bytes` is zero.
- `chunk_size` is outside `4096..=1_048_576`.
- `remote_connect_timeout` or `remote_read_timeout` is zero.
