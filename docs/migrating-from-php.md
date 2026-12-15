# Migrating from PHP

Map `stechstudio/laravel-zipstream` and `maennchen/zipstream-php` methods, config keys, events, and exceptions to `laravel-rust-zipstream` and review every deliberate difference.

## Side-by-side example

PHP (`stechstudio/laravel-zipstream`):

```php
use STS\ZipStream\Facades\Zip;

public function download()
{
    return Zip::create('reports.zip')
        ->addRaw('Quarterly report', 'report.txt')
        ->addFromDisk('s3', 'exports/summary.csv', 'summary.csv')
        ->addDirectory('notes')
        ->setComment('Q1 export');
}
```

Rust (`laravel-rust-zipstream`):

```rust
use laravel::{http::Streamed, storage};
use laravel_rust_zipstream::Zip;

pub async fn download() -> laravel::Result<Streamed> {
    let s3 = storage::disk("s3")?;
    let response = Zip::create(Some("reports.zip"))
        .add_raw("Quarterly report", "report.txt")?
        .add_from_disk(s3, "exports/summary.csv", Some("summary.csv".into()))?
        .add_directory("notes")?
        .set_comment("Q1 export")
        .response()
        .await?;
    Ok(response)
}
```

## Method mapping (`stechstudio/laravel-zipstream`)

| PHP | Rust |
| --- | --- |
| `Zip::create($name)` | `Zip::create(Some(name))` |
| `Builder::setName($name)` / `getOutputName()` | `ZipBuilder::set_name(name)` / `output_name()` |
| `Builder::addRaw($data, $zipPath)` | `ZipBuilder::add_raw(data, zip_path)` |
| `Builder::add($source, $zipPath)` | `ZipBuilder::add(source, zip_path)` |
| `Builder::addFromDisk($disk, $path, $zipPath)` | `ZipBuilder::add_from_disk(disk, path, zip_path)` or `add_from_disk_name(name, path, zip_path)` |
| `Builder::addDirectory($name)` | `ZipBuilder::add_directory(name)` |
| `Builder::has($zipPath)` | `ZipBuilder::has(zip_path)` |
| `Builder::setComment($comment)` / `getComment()` | `ZipBuilder::set_comment(comment)` / `comment()` |
| `Builder::setMeta($meta)` / `getMeta()` | `ZipBuilder::set_meta(meta)` / `meta()` |
| `Builder::getFingerprint()` | `ZipBuilder::fingerprint()` |
| `Builder::canPredictZipSize()` | `ZipBuilder::can_predict_zip_size()` |
| `Builder::response()` / `toResponse($req)` | `ZipBuilder::response().await` |
| `Builder::saveTo($dir)` / `saveToDisk($disk, $dir)` | `ZipBuilder::save_to(dir).await` / `save_to_disk(disk, dir).await` |
| `Builder::cache($path)` / `cacheToDisk($disk, $path)` | `ZipBuilder::cache(path)` / `cache_to_disk(disk, path)` |
| `Builder::then($callback)` | `ZipBuilder::then(callback)` |
| `Zip::extend($fileClass)` | `ZipFactory::extend(matcher)` |
| `File::setFilesize($size)` / `setComment($c)` | `ZipFile::set_filesize(size)` / `set_comment(c)` |

## Core engine mapping (`maennchen/zipstream-php`)

| PHP | Rust (`laravel-rust-zipstream-core`) |
| --- | --- |
| `new ZipStream(...)` | `ZipStream::new(writer, ArchiveOptions::default())` |
| `ZipStream::addFile($name, $data, ...)` | `ZipStream::add_file(name, data, EntryOptions::default())` |
| `ZipStream::addFileFromPath($name, $path, ...)` | `ZipStream::add_file_from_path(name, path, EntryOptions::default())` |
| `ZipStream::addFileFromStream($name, $res, ...)` | `ZipStream::add_file_from_reader(name, reader, EntryOptions::default())` |
| `ZipStream::addFileFromCallback($name, $cb, ...)` | `ZipStream::add_file_from_callback(name, cb, EntryOptions::default())` |
| `ZipStream::addDirectory($name, ...)` | `ZipStream::add_directory(name, EntryOptions::default())` |
| `ZipStream::finish()` | `ZipStream::finish()` |
| `ZipStream::executeSimulation()` | `ZipStream::execute_simulation()` |
| `OperationMode::SIMULATE_STRICT` / `SIMULATE_LAX` | `OperationMode::SimulateStrict` / `OperationMode::SimulateLax` |

## Deliberate differences from PHP

- **Entry name validation (`core.entry_name_sanitization`):** Unsafe entry paths (`..`, `.`, backslashes, Windows drive prefixes, NUL bytes, ASCII control characters, Windows-illegal characters, empty names) fail closed with `ZipStreamError::InvalidEntryName` instead of being accepted into the archive.
- **Remote HTTP sources (`builder.add_remote_http`):** Remote URL fetching is disabled by default (`ZIPSTREAM_ALLOW_REMOTE_FILES=false`). When enabled, the adapter requires HTTPS by default, validates host allowlists, rejects non-public IPs, pins DNS results, and re-validates every redirect hop. See [Security](security.md).
- **S3 storage (`source.standalone_s3_uri`):** Standalone `s3://bucket/key` URIs and `aws_anonymous_client` are replaced by Laravel for Rust's `laravel::storage::Disk` via `add_from_disk`, `save_to_disk`, and `cache_to_disk`.
- **No external handoff sidecar (`handoff.external_server_and_commands`):** Because Laravel for Rust streams archives asynchronously on Tokio in bounded memory without tying up a blocking worker pool, `handoff()`, the Go sidecar / Cloudflare Worker drivers, the handoff callback route, `ZipHandedOff` / `ZipHandoffComplete`, and the `zipstream:*` Artisan commands are omitted.
- **DEFLATE bytes:** `flate2` (`miniz_oxide`) can emit different compressed byte sequences than PHP's zlib while extracting to the exact same bytes and CRC32.
- **Errors are typed values:** PHP exceptions map to `ZipStreamError` (core) and `ZipStreamAdapterError` (adapter). See [Troubleshooting](troubleshooting.md) for every error variant.
