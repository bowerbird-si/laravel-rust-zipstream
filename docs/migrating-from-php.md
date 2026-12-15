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
        .set_comment("Q1 export")?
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
| `Builder::has($zipPath)` | `ZipBuilder::has(zip_path)` for files. Use `has_directory(name)` for directories. |
| `Builder::setComment($comment)` / `getComment()` | `ZipBuilder::set_comment(comment)?` / `comment()` |
| `Builder::setMeta($meta)` / `getMeta()` | `ZipBuilder::set_meta(meta)` / `meta()` |
| `Builder::getFingerprint()` | `ZipBuilder::fingerprint().await?` |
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

- **`core.entry_name_sanitization`** rejects traversal segments, backslashes, Windows drive prefixes, NUL bytes, ASCII control characters, empty names, Windows-illegal punctuation, trailing dots or spaces, and reserved Windows device stems. The core returns `ZipStreamError::InvalidEntryName`. The builder wraps it in `ZipStreamAdapterError::Core`.
- **`core.http_cache_headers`** defaults to `Cache-Control: private, no-store` for downloads. Use `public_cache(true)` to emit PHP's `Pragma: public` and `Cache-Control: public, must-revalidate`.
- **`core.psr7_and_header_callback`** uses Rust `Read` or async `Stream` sources and returns HTTP header tuples from `build_http_headers`.
- **`builder.add_remote_http`** requires explicit opt-in via `ZIPSTREAM_ALLOW_REMOTE_FILES`. Each hop checks the scheme, optional hostname allowlist, and resolved IP addresses. Limits on remote payload bytes are configurable via `ZIPSTREAM_MAX_ENTRY_SIZE` and `ZIPSTREAM_MAX_TOTAL_SIZE`, both unset by default.
- **`builder.ascii_filename_transliteration`** uses `deunicode` for ASCII filenames. Some characters map differently from Laravel's `Str::ascii()`.
- **`builder.file_options_and_filesize`** treats `set_filesize()` as an exact length. A shorter or longer source fails, including when a source grows after size prediction.
- **`builder.meta_fingerprint_and_then`** stores metadata in a `BTreeMap<String, String>` and sorts fingerprint metadata lexically by string value then key, rather than PHP's loose numeric-string comparison and insertion-order tie-breaking.
- **`builder.process_and_custom_sinks`** streams through `response()`, `save_to()`, and `save_to_disk()`. Use `ZipArchiveEncoder` to write to a custom sink.
- **`source.standalone_s3_uri`** uses a Laravel Storage S3 disk with `add_from_disk`, `save_to_disk`, or `cache_to_disk`.
- **`handoff.external_server_and_commands`** streams in-process on Tokio. The external handoff drivers, callback route, events, and Artisan commands are omitted.
- **DEFLATE output** uses the pure-Rust `flate2` backend. Compressed bytes may differ from PHP's zlib output while preserving the original payload and CRC32.

PHP exceptions map to typed Rust errors. See [Troubleshooting](troubleshooting.md) for all variants.
