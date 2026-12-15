# Migrating from PHP

This page lists each stechstudio/laravel-zipstream call and its Rust equivalent, for code moving from PHP.

| PHP | Rust |
| --- | --- |
| `Zip::create($name)` | `Zip::create(Some(name))` |
| `Builder::addRaw($data, $zipPath)` | `ZipBuilder::add_raw(data, zip_path)` |
| `Builder::add($source, $zipPath)` | `ZipBuilder::add(source, zip_path)` |
| `Builder::addFromDisk($disk, $path, $zipPath)` | `ZipBuilder::add_from_disk(disk, path, zip_path)` |
| `Builder::response()` | `ZipBuilder::response().await` |
| `Builder::saveTo($directory)` | `ZipBuilder::save_to(directory).await` |
| `Builder::cache($path)` | `ZipBuilder::cache(path)` |
| `Builder::cacheToDisk($disk, $path)` | `ZipBuilder::cache_to_disk(disk, path)` |

## Differences from PHP

- ZIP entry paths reject traversal segments, backslashes, drive prefixes, control characters, and
  Windows-illegal characters. The adapter strips leading slashes and collapses repeated slashes in
  accepted paths.
- Set `ZIPSTREAM_ALLOW_REMOTE_FILES=true` to enable `HttpFile` sources. Configure
  `ZIPSTREAM_ALLOWED_REMOTE_HOSTS` to limit which hosts the adapter can contact. HTTPS is required
  unless you set `ZIPSTREAM_ALLOW_INSECURE_HTTP=true`. The adapter checks every connection and
  redirect against its destination policy.
- Select an S3-backed Laravel Storage disk in place of a standalone `s3://` URI or
  `aws_anonymous_client` configuration.
- Register `ZipStreamServiceProvider` and return the streamed response from your route. The adapter
  streams in the Laravel process and omits the handoff service, events, and Artisan commands. See
  the [streaming route example](../crates/laravel-rust-zipstream/examples/streaming_route.rs).
- The DEFLATE payload can differ from PHP's zlib output while extracting to the same bytes.
