# Cookbook

End-to-end recipes for streaming downloads from Laravel routes, zipping Laravel Storage disks, caching while streaming, using the framework-free core crate, and adding custom file sources.

## Stream files from a Laravel Storage disk

**Goal:** Build a streamed download from a local or S3-backed `laravel::storage::Disk` with predicted `Content-Length`.

**Setup:** Register `ZipStreamServiceProvider` and configure your disk in Laravel's filesystem settings.

Enable the `s3` feature on the application's `laravel-rust` dependency and configure a Storage disk named `s3`.

```rust
use laravel::{http::Streamed, storage};
use laravel_rust_zipstream::Zip;

pub async fn download_invoices() -> laravel::Result<Streamed> {
    let disk = storage::disk("s3")?;
    let response = Zip::create(Some("invoices-2026"))
        .set_comment("Generated invoice export")?
        .add_from_disk(disk.clone(), "invoices/inv-001.pdf", Some("inv-001.pdf".into()))?
        .add_from_disk(disk, "invoices/inv-002.pdf", Some("inv-002.pdf".into()))?
        .response()
        .await?;
    Ok(response)
}
```

**How it works and pitfalls:** `add_from_disk` reads sizes via `disk.size(path)` for upfront `Content-Length` prediction and checks metadata before opening `disk.read_stream(path)` and enforces any configured byte cap while reading. If you already know each file's byte size from a database row, build a `ZipFile` with `DiskSource` and call `set_filesize(size)` to skip the size lookup used for prediction.

## Stream to the client while caching a copy and listening to events

**Goal:** Send a ZIP download to the browser while writing an identical archive copy to a storage disk, run a completion callback, and observe `ZipStreaming` / `ZipStreamed` events.

**Setup:** Register `ZipStreamServiceProvider` and attach event listeners via `ApplicationBuilder::with_events`.

```rust
use laravel::{Application, event::Event, http::Streamed, storage};
use laravel_rust_zipstream::{Zip, ZipStreamServiceProvider, ZipStreamed, ZipStreaming};

async fn on_streaming(event: Event<ZipStreaming>) {
    tracing::info!(
        archive = %event.output_name,
        entries = event.entry_count,
        predicted = ?event.predicted_size,
        "starting zip stream"
    );
}

async fn on_streamed(event: Event<ZipStreamed>) {
    tracing::info!(
        archive = %event.output_name,
        bytes = event.bytes_sent,
        "finished zip stream"
    );
}

pub async fn cached_export() -> laravel::Result<Streamed> {
    let cache_disk = storage::disk("local")?;
    let response = Zip::create(Some("export.zip"))
        .add_raw("id,total\n1,42\n", "summary.csv")?
        .cache_to_disk(cache_disk, "exports/export-latest.zip")
        .then(|bytes| {
            tracing::info!(bytes, "export callback complete");
        })
        .response()
        .await?;
    Ok(response)
}

pub fn app() -> Application {
    Application::configure()
        .with_providers(|providers| {
            providers.add(ZipStreamServiceProvider::new());
        })
        .with_events(|events, _| {
            events.listen(on_streaming);
            events.listen(on_streamed);
        })
        .create()
}
```

**How it works and pitfalls:** Every chunk written to the HTTP response channel is teed directly to the cache sink without buffering the whole archive in memory. If you cache to a local filesystem path with `cache(path)` and `allowed_roots` is configured, the destination path must stay inside one of those roots.

## Save an archive directly to a disk or local directory

**Goal:** Generate an archive in a background job and store it on disk rather than returning an HTTP response.

```rust
use laravel::storage;
use laravel_rust_zipstream::Zip;

pub async fn generate_nightly_export() -> laravel::Result<u64> {
    let disk = storage::disk("local")?;
    let bytes = Zip::create(Some("nightly-export"))
        .add_raw("ok\n", "status.txt")?
        .add_directory("attachments")?
        .save_to_disk(disk, "archives")
        .await?;
    Ok(bytes)
}
```

**How it works and pitfalls:** `save_to_disk` writes `archives/nightly-export.zip` (appending `.zip` if omitted) and returns the total byte count written. `save_to(directory)` behaves the same way for a local directory path.

## Use the framework-free core crate directly

**Goal:** Stream ZIP/ZIP64 archives from a CLI or worker without depending on `laravel-rust`.

**Setup:** Depend on `laravel-rust-zipstream-core` instead of `laravel-rust-zipstream`.

```rust
use laravel_rust_zipstream_core::{
    ArchiveOptions, CompressionMethod, EntryOptions, OperationMode, ZipStream, ZipTimestamp,
};

fn build_in_memory_zip() -> Result<Vec<u8>, laravel_rust_zipstream_core::ZipStreamError> {
    let options = ArchiveOptions::default()
        .default_compression_method(CompressionMethod::Deflate)
        .default_deflate_level(6)
        .comment("Core crate archive");

    let mut zip = ZipStream::new(Vec::new(), options)?;
    let entry_opts = EntryOptions::default()
        .comment("Synthetic timestamp")
        .last_modified(ZipTimestamp::from_ymd_hms(2026, 1, 15, 12, 30, 44)?);

    zip.add_file("notes/hello.txt", b"Hello from core!", entry_opts)?;
    zip.add_directory("empty", EntryOptions::default())?;
    let total = zip.finish()?;
    let bytes = zip.into_inner();
    assert_eq!(total, bytes.len() as u64);
    Ok(bytes)
}

fn simulate_stored_archive_size() -> Result<u64, laravel_rust_zipstream_core::ZipStreamError> {
    let options = ArchiveOptions::default()
        .operation_mode(OperationMode::SimulateStrict)
        .default_compression_method(CompressionMethod::Store);
    let mut zip = ZipStream::new(Vec::new(), options)?;
    let opts = EntryOptions::default().exact_size(5);
    zip.add_file("a.txt", b"hello", opts)?;
    let predicted = zip.finish()?;
    let actual = zip.execute_simulation()?;
    assert_eq!(predicted, actual);
    Ok(actual)
}
```

**How it works and pitfalls:** `OperationMode::SimulateStrict` requires `CompressionMethod::Store` and known entry sizes (`exact_size` or file metadata), matching `maennchen/zipstream-php`. Calling `add_file` or `finish` again after `finish()` in `OperationMode::Normal` returns `ZipStreamError::AlreadyFinished`.

## Register a custom file source with `ZipFactory::extend`

**Goal:** Support a custom URI scheme (such as an internal object store or generated report stream) through `ZipBuilder::add`, matching PHP's `Zip::extend()`.

```rust
use std::sync::Arc;
use bytes::Bytes;
use futures_util::stream;
use laravel_rust_zipstream::{
    SourceFuture, SourceMatcher, SourceStream, ZipBuilder, ZipFactory, ZipSource,
    ZipStreamAdapterError, ZipStreamConfig,
};

struct MemorySchemeSource {
    uri: String,
    payload: Bytes,
}

impl ZipSource for MemorySchemeSource {
    fn source_id(&self) -> &str {
        &self.uri
    }

    fn default_zip_path(&self) -> Result<String, ZipStreamAdapterError> {
        self.uri
            .strip_prefix("mem://")
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .ok_or(ZipStreamAdapterError::FilenameMissing)
    }

    fn can_predict_size(&self) -> bool {
        true
    }

    fn calculate_size(&self) -> SourceFuture<'_, Option<u64>> {
        let len = self.payload.len() as u64;
        Box::pin(async move { Ok(Some(len)) })
    }

    fn open_stream(&self, _chunk_size: usize, _max_bytes: Option<u64>) -> SourceFuture<'_, SourceStream> {
        let data = self.payload.clone();
        Box::pin(async move {
            let s: SourceStream = Box::pin(stream::once(async move { Ok(data) }));
            Ok(s)
        })
    }
}

struct MemorySchemeMatcher;

impl SourceMatcher for MemorySchemeMatcher {
    fn make(&self, source: &str) -> Result<Option<Arc<dyn ZipSource>>, ZipStreamAdapterError> {
        if !source.starts_with("mem://") {
            return Ok(None);
        }
        Ok(Some(Arc::new(MemorySchemeSource {
            uri: source.to_owned(),
            payload: Bytes::from_static(b"generated content"),
        })))
    }
}

pub fn build_with_custom_source() -> Result<ZipBuilder, ZipStreamAdapterError> {
    let mut factory = ZipFactory::default();
    factory.extend(MemorySchemeMatcher);
    ZipBuilder::new(ZipStreamConfig::default())
        .with_factory(Arc::new(factory))
        .add("mem://summary.txt", None)
}
```

**How it works and pitfalls:** Custom matchers registered with `ZipFactory::extend` run in LIFO order before the built-in remote, local, and raw matchers, matching PHP's `Factory::extend()`.
