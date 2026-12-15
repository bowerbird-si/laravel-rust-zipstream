//! Compile- and run-checks the recipes shown in `docs/cookbook.md`, `docs/configuration.md`,
//! `docs/migrating-from-php.md`, and `docs/home.toml`.

use std::path::PathBuf;
use std::sync::Arc;

use bytes::Bytes;
use futures_util::stream;
use laravel::{Application, event::Event, http::Streamed, storage};
use laravel_rust_zipstream::{
    CompressionMethod, ConflictStrategy, SourceFuture, SourceMatcher, SourceStream, Zip, ZipBuilder,
    ZipFactory, ZipSource, ZipStreamAdapterError, ZipStreamConfig, ZipStreamServiceProvider, ZipStreamed,
    ZipStreaming,
};
use laravel_rust_zipstream_core::{ArchiveOptions, EntryOptions, OperationMode, ZipStream, ZipTimestamp};

#[allow(dead_code)]
fn config_recipe() -> Application {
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

#[allow(dead_code)]
async fn download_invoices_recipe() -> laravel::Result<Streamed> {
    let disk = storage::disk("s3")?;
    let cache = storage::disk("local")?;
    let response = Zip::create(Some("invoices.zip"))
        .set_comment("Generated invoice export")?
        .add_from_disk(disk.clone(), "invoices/inv-001.pdf", Some("inv-001.pdf".into()))?
        .add_from_disk(disk, "invoices/inv-002.pdf", Some("inv-002.pdf".into()))?
        .cache_to_disk(cache, "exports/invoices.zip")
        .response()
        .await?;
    Ok(response)
}

#[allow(dead_code)]
async fn on_streaming(_event: Event<ZipStreaming>) {}

#[allow(dead_code)]
async fn on_streamed(_event: Event<ZipStreamed>) {}

#[allow(dead_code)]
fn events_app_recipe() -> Application {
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

#[test]
fn cookbook_core_recipes_run() -> Result<(), laravel_rust_zipstream_core::ZipStreamError> {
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

    let sim_options = ArchiveOptions::default()
        .operation_mode(OperationMode::SimulateStrict)
        .default_compression_method(CompressionMethod::Store);
    let mut sim_zip = ZipStream::new(Vec::new(), sim_options)?;
    sim_zip.add_file("a.txt", b"hello", EntryOptions::default().exact_size(5))?;
    let predicted = sim_zip.finish()?;
    let actual = sim_zip.execute_simulation()?;
    assert_eq!(predicted, actual);
    Ok(())
}

#[tokio::test]
async fn cookbook_custom_source_recipe_runs() -> Result<(), ZipStreamAdapterError> {
    let mut factory = ZipFactory::default();
    factory.extend(MemorySchemeMatcher);
    let dir = tempfile::tempdir()?;
    let bytes = ZipBuilder::new(ZipStreamConfig::default())
        .with_factory(Arc::new(factory))
        .set_name("custom.zip")
        .add("mem://summary.txt", None)?
        .save_to(dir.path())
        .await?;
    assert!(bytes > 0);
    assert!(dir.path().join("custom.zip").is_file());
    Ok(())
}
