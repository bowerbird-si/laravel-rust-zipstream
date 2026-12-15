# Troubleshooting

Diagnose and fix common configuration, entry-name, SSRF, size-prediction, size-limit, and extraction errors in `laravel-rust-zipstream`.

## Invalid entry names when adding a file

- **Symptom:** `add_raw`, `add_local`, `add_from_disk`, or `add_directory` returns `ZipStreamAdapterError::Core(ZipStreamError::InvalidEntryName { .. })`.
- **Cause:** The archive entry path is empty, exceeds 65,535 UTF-8 bytes, contains `.` or `..` segments, contains backslashes, ASCII control characters, NUL bytes, or Windows-illegal characters (`:`, `*`, `?`, `"`, `<`, `>`, `|`), has trailing dots or spaces or a Windows device stem, or transliterates to an unsafe segment when `ascii_filenames = true`.
- **Fix:** Pass relative POSIX-style paths such as `reports/q1.pdf` and strip untrusted prefixes before calling the builder. For user-provided non-ASCII names that contain no ASCII-transliterable characters, set `ZIPSTREAM_ASCII_FILENAMES=false` or generate a safe fallback filename.

## `ZipStreamAdapterError::RemoteFetchingDisabled` on `http://` or `https://` sources

- **Symptom:** Calling `add("https://...", ...)` or `add_remote(...)` returns `RemoteFetchingDisabled`.
- **Cause:** Remote fetching is disabled by default to prevent accidental SSRF.
- **Fix:** Set `ZIPSTREAM_ALLOW_REMOTE_FILES=true` (or `config.allow_remote_files = true`) and configure `ZIPSTREAM_ALLOWED_REMOTE_HOSTS` with the exact hostnames or `.domain` suffixes your application trusts.

## `ZipStreamAdapterError::SsrfBlocked` on a remote URL

- **Symptom:** Fetching a remote URL fails with `SsrfBlocked { reason }`.
- **Cause:** The URL uses an unsupported scheme (for example `http://` without `ZIPSTREAM_ALLOW_INSECURE_HTTP=true`), embeds `user:pass@` credentials, does not match `allowed_remote_hosts`, or resolves to a blocked address (such as loopback, private, link-local, Azure's host-platform IP, or an address in `denied_ips`) on the initial request or any redirect hop.
- **Fix:** Use HTTPS URLs on public hosts listed in `allowed_remote_hosts`. For internal assets, store them on a Laravel Storage disk and use `add_from_disk` instead of HTTP fetching.

## `ZipStreamAdapterError::PathOutsideAllowedRoots` on local files or outputs

- **Symptom:** Adding a local file or calling `cache()` / `save_to()` fails with `PathOutsideAllowedRoots`.
- **Cause:** `allowed_roots` (`ZIPSTREAM_ALLOWED_ROOTS`) is non-empty and the canonicalized source or destination path resolves outside every listed directory, or the input uses a Windows UNC or device namespace prefix.
- **Fix:** Place files inside a configured root directory, add the intended directory to `allowed_roots`, or use `add_from_disk` / `save_to_disk` with a configured `laravel::storage::Disk`.

## Missing `Content-Length` header on streamed responses

- **Symptom:** Browser downloads succeed but do not display a progress percentage or total size.
- **Cause:** `can_predict_zip_size()` is `false` because `predict_size` is `false`, `compression_method` is `deflate` (globally or on one entry), or a source (such as a remote URL without a `Content-Length` header) cannot predict its size.
- **Fix:** Keep `ZIPSTREAM_PREDICT_SIZE=true` and `ZIPSTREAM_COMPRESSION_METHOD=store`. For remote or custom sources whose sizes are stored in your database, call `ZipFile::set_filesize(size)` before queuing the file.

## `ZipStreamError::LimitExceeded` or `ZipStreamError::Overflow`

- **Symptom:** Queuing, prediction, or streaming fails with `LimitExceeded { limit, max }` or `Overflow { context }`.
- **Cause:** The archive exceeded `max_entries`, `max_entry_size`, `max_total_size`, `max_comment_bytes`, or `max_metadata_bytes`. Disabling ZIP64 also rejects sizes or offsets at or above 4,294,967,295 and entry counts at or above 65,535.
- **Fix:** Raise the matching `ZIPSTREAM_MAX_*` limit if larger archives are expected, and keep `ZIPSTREAM_ENABLE_ZIP64=true` (the default).

## `ZipStreamError::DosTimeOverflow`

- **Symptom:** Adding an entry with a custom timestamp returns `DosTimeOverflow`.
- **Cause:** The MS-DOS timestamp format in ZIP headers represents dates from `1980-01-01 00:00:00 UTC` through `2107-12-31 23:59:59 UTC`.
- **Fix:** Clamp timestamps to the supported UTC range before passing them to `EntryOptions::last_modified`.

## Info-ZIP `unzip` warning on UTF-8 filenames

- **Symptom:** Older Info-ZIP `unzip 6.0` prints a warning on archives containing non-ASCII UTF-8 filenames when tested with `unzip -t`.
- **Cause:** Both `maennchen/zipstream-php` and this port set the UTF-8 EFS flag (bit 11) and `0x5653` extra field in local headers. Info-ZIP 6.0 may warn unless `-UU` is passed.
- **Fix:** Keep `ZIPSTREAM_ASCII_FILENAMES=true` (the default) for maximum compatibility with older extractors, or pass `unzip -t -UU` when verifying UTF-8 archives with Info-ZIP 6.0.

## Application fails to boot after changing `ZIPSTREAM_*` environment variables

- **Symptom:** Startup fails with `ConfigError` / HTTP 500 during `ZipStreamServiceProvider::boot`.
- **Cause:** An environment variable contains an unrecognized boolean, compression method (`store` / `deflate`), conflict strategy (`skip` / `replace` / `rename`), zero timeout, `deflate_level > 9`, or `chunk_size` outside `4096..=1048576`.
- **Fix:** Check the exact allowed values in [Configuration](configuration.md).

## Error reference

| `ZipStreamError` variant | Meaning |
| --- | --- |
| `InvalidEntryName` | Unsafe or oversized archive entry path |
| `InvalidOption` | Invalid encoder or header option |
| `DosTimeOverflow` | Timestamp outside the DOS date range |
| `FileNotFound` | Local source is missing |
| `FileNotReadable` | Local source could not be opened or read |
| `NotRegularFile` | Local source is a directory or special file |
| `FileSizeIncorrect` | Observed payload size differs from the declared size |
| `Overflow` | Size or offset cannot be represented |
| `SimulationFileUnknown` | Strict simulation cannot determine the entry size |
| `SimulationNotFinished` | Replay requires a completed simulation |
| `AlreadyFinished` | Archive is finished or closed after a failure |
| `EntryInProgress` | An entry is still open |
| `LimitExceeded` | A configured archive or source limit was reached |
| `Io` | The underlying I/O operation failed |

| `ZipStreamAdapterError` variant | Meaning |
| --- | --- |
| `Core` | A wrapped `ZipStreamError` |
| `Config` | Invalid Laravel adapter configuration |
| `FilenameMissing` | The source requires an explicit entry filename |
| `RemoteFetchingDisabled` | The application has yet to enable HTTP sources |
| `SsrfBlocked` | URL or address violates the remote policy |
| `TooManyRedirects` | The redirect count exceeds the policy |
| `RemoteHttpStatus` | Remote server returned an unsuccessful status |
| `RemoteFetchFailed` | A remote lookup, connection, timeout, or read failed |
| `PathOutsideAllowedRoots` | Local path is disallowed or the destination directory changed during validation |
| `NotWritable` | The output filename or destination is invalid or unwritable |
| `UnsupportedSourceDisk` | The requested Laravel Storage disk is unavailable |
| `Storage` | A Laravel Storage operation failed or requires an active application context |
| `Io` | The underlying I/O operation failed |
