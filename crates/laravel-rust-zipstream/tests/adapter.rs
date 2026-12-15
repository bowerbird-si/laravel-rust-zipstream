//! Laravel route, provider, event and storage integration.

#[allow(dead_code)]
#[path = "../../laravel-rust-zipstream-core/tests/support/mod.rs"]
mod support;

use std::sync::{Arc, Mutex};

use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use bytes::Bytes;
use futures_util::stream;
use laravel::{Application, event::Event, http::Streamed, storage};
use laravel_rust_zipstream::{
    CompressionMethod, RawSource, SourceFuture, SourceStream, Zip, ZipBuilder, ZipFactory, ZipFile,
    ZipSizePredictionFailed, ZipStreamAdapterError, ZipStreamConfig, ZipStreamServiceProvider, ZipStreamed,
    ZipStreaming, ZipTimestamp,
};
use tower::ServiceExt;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

async fn download() -> laravel::Result<Streamed> {
    Ok(Zip::create(Some("reports"))
        .add_raw("Quarterly report", "report.txt")?
        .response()
        .await?)
}

#[tokio::test]
async fn provider_streams_download_with_headers_and_events() -> Result {
    let events = Arc::new(Mutex::new(Vec::new()));
    let start = events.clone();
    let end = events.clone();
    let app = Application::configure()
        .with_providers(|providers| {
            providers.add(ZipStreamServiceProvider::new());
        })
        .with_env("ZIPSTREAM_ASCII_FILENAMES", "false")
        .with_events(move |events, _| {
            events.listen(move |event: Event<ZipStreaming>| {
                let start = start.clone();
                async move {
                    start.lock().unwrap_or_else(|e| e.into_inner()).push((
                        event.output_name.clone(),
                        event.predicted_size,
                        event.entry_count,
                    ));
                }
            });
            events.listen(move |event: Event<ZipStreamed>| {
                let end = end.clone();
                async move {
                    end.lock().unwrap_or_else(|e| e.into_inner()).push((
                        event.output_name.clone(),
                        Some(event.bytes_sent),
                        event.entry_count,
                    ));
                }
            });
        })
        .with_routing(|routes, _| {
            routes.routes(|router| {
                router.get("/reports.zip", download);
            });
        })
        .create();
    app.boot().await.map_err(|error| error.to_string())?;
    assert!(!app.config().section::<ZipStreamConfig>().ascii_filenames);
    app.scope(async || -> Result {
        let first = laravel::resolve::<ZipFactory>()
            .await
            .map_err(|error| error.to_string())?;
        let second = laravel::resolve::<ZipFactory>()
            .await
            .map_err(|error| error.to_string())?;
        assert!(std::ptr::eq(&*first, &*second));
        Ok(())
    })
    .await?;
    let response = app
        .into_router()
        .oneshot(
            Request::builder()
                .uri("/reports.zip")
                .header("host", "localhost")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "application/x-zip");
    assert_eq!(
        response.headers()["content-disposition"],
        "attachment; filename*=UTF-8''reports.zip"
    );
    assert_eq!(response.headers()["x-accel-buffering"], "no");
    assert!(!response.headers().contains_key("pragma"));
    assert_eq!(response.headers()["cache-control"], "private, no-store");
    assert_eq!(response.headers()["content-transfer-encoding"], "binary");
    let size: u64 = response.headers()["content-length"].to_str()?.parse()?;
    let bytes = to_bytes(response.into_body(), 8192).await?;
    assert_eq!(size, bytes.len() as u64);
    assert_eq!(support::inspect(&bytes)["entries"][0]["name"], "report.txt");
    support::check_unzip(&bytes, false, false)?;
    assert_eq!(
        *events.lock().unwrap_or_else(|e| e.into_inner()),
        vec![
            ("reports.zip".into(), Some(size), 1),
            ("reports.zip".into(), Some(size), 1),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn reads_and_tees_to_laravel_storage_disks() -> Result {
    let app = Application::configure()
        .with_env("APP_ENV", "testing")
        .with_providers(|providers| {
            providers.add(ZipStreamServiceProvider::new());
        })
        .create();
    app.scope(async || -> Result {
        let disk = storage::fake("local").map_err(|error| error.to_string())?;
        let cache = storage::fake("public").map_err(|error| error.to_string())?;
        disk.put("input/report.txt", "payload")
            .await
            .map_err(|error| error.to_string())?;
        let mut builder = Zip::create(Some("bundle"))
            .add_from_disk((*disk).clone(), "input/report.txt", None)?
            .add_from_disk_name("local", "input/report.txt", Some("second.txt".into()))?
            .cache_to_disk((*cache).clone(), "mirror/bundle.zip");
        let predicted = builder.predict_size().await?;
        let size = builder.save_to_disk((*disk).clone(), "output").await?;
        let bytes = disk
            .get("output/bundle.zip")
            .await
            .map_err(|error| error.to_string())?;
        assert_eq!(predicted, Some(size));
        assert_eq!(size, bytes.len() as u64);
        cache.assert_contents("mirror/bundle.zip", &bytes).await;
        support::check_unzip(&bytes, false, false)?;
        Ok(())
    })
    .await
}

struct GeneratedSource;

impl laravel_rust_zipstream::ZipSource for GeneratedSource {
    fn source_id(&self) -> &str {
        "generated:example"
    }
    fn default_zip_path(&self) -> std::result::Result<String, ZipStreamAdapterError> {
        Ok("generated.txt".into())
    }
    fn can_predict_size(&self) -> bool {
        true
    }
    fn calculate_size(&self) -> SourceFuture<'_, Option<u64>> {
        Box::pin(async { Ok(None) })
    }
    fn open_stream(&self, _: usize, _: Option<u64>) -> SourceFuture<'_, SourceStream> {
        Box::pin(async {
            let contents: SourceStream = Box::pin(stream::iter([Ok(Bytes::from_static(b"content"))]));
            Ok(contents)
        })
    }
}

#[tokio::test]
async fn unresolved_prediction_does_not_stamp_the_first_file() -> Result {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("first.txt");
    std::fs::write(&path, "first")?;
    let local = laravel_rust_zipstream::LocalSource::new(path, Vec::new())?;
    let mut first = ZipFile::new(Arc::new(local), None)?;
    first.set_filesize(None);
    let mut builder = Zip::create(None)
        .add_file(first)?
        .add_file(ZipFile::new(Arc::new(GeneratedSource), None)?)?;
    assert!(builder.can_predict_zip_size());
    assert_eq!(builder.predict_size().await?, None);
    assert!(builder.files().iter().all(|file| file.filesize().is_none()));
    Ok(())
}

#[tokio::test]
async fn custom_factory_and_prediction_failure_event() -> Result {
    let mut factory = ZipFactory::default();
    factory.extend(|source: &str| {
        let source = (source == "generated:example")
            .then(|| Arc::new(GeneratedSource) as Arc<dyn laravel_rust_zipstream::ZipSource>);
        Ok(source)
    });
    let app = Application::configure()
        .with_providers(|providers| {
            providers.add(ZipStreamServiceProvider::new());
        })
        .with_config(move |config, _| {
            config.set(Arc::new(factory));
        })
        .create();
    let temp = tempfile::tempdir()?;
    app.scope(async || -> Result {
        let events = laravel::event::fake();
        let builder = Zip::create(None).add("generated:example", None)?;
        assert!(builder.has("generated.txt"));
        assert!(builder.can_predict_zip_size());
        builder.save_to(temp.path()).await?;
        assert_eq!(events.dispatched::<ZipSizePredictionFailed>().len(), 1);
        assert_eq!(
            support::inspect(&std::fs::read(temp.path().join("download.zip"))?)["entries"][0]["name"],
            "generated.txt"
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn provider_rejects_malformed_environment_values() -> Result {
    for (name, value) in [
        ("ZIPSTREAM_ALLOW_REMOTE_FILES", "sometimes"),
        ("ZIPSTREAM_COMPRESSION_METHOD", "fast"),
        ("ZIPSTREAM_CONFLICT_STRATEGY", "ignore"),
        ("ZIPSTREAM_DEFLATE_LEVEL", "42"),
        ("ZIPSTREAM_REMOTE_READ_TIMEOUT", "0"),
    ] {
        let app = Application::configure()
            .with_providers(|providers| {
                providers.add(ZipStreamServiceProvider::new());
            })
            .with_env(name, value)
            .create();
        let Err(error) = app.boot().await else {
            return Err(format!("boot accepted invalid {name}").into());
        };
        assert_eq!(error.status(), 500, "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn per_file_options_and_nonzero_headers() -> Result {
    let temp = tempfile::tempdir()?;
    for method in [CompressionMethod::Store, CompressionMethod::Deflate] {
        let mut config = ZipStreamConfig::default();
        config.enable_zero_header = false;
        let mut file = ZipFile::new(Arc::new(RawSource::new("bytes")), Some("file.txt".into()))?;
        file.set_zip_path("renamed.txt")
            .set_comment("per-file")
            .set_compression_method(method)
            .set_deflate_level(9)
            .set_last_modified(ZipTimestamp::from_ymd_hms(2020, 1, 2, 3, 4, 6)?)
            .set_filesize(5);
        assert_eq!(file.name(), "renamed.txt");
        assert!(file.has_known_filesize());
        assert_eq!(file.filesize(), Some(5));
        let mut archive = ZipBuilder::new(config).add_file(file)?;
        let predicted = archive.predict_size().await?;
        let size = archive.save_to(temp.path()).await?;
        if method == CompressionMethod::Store {
            assert_eq!(predicted, Some(size));
        } else {
            assert_eq!(predicted, None);
        }
        let bytes = std::fs::read(temp.path().join("download.zip"))?;
        let inspection = support::inspect(&bytes);
        let entry = &inspection["entries"][0];
        assert_eq!(entry["comment"], "per-file");
        assert_eq!(entry["compression_method"], method as u16);
        assert_eq!(entry["has_zero_header"], false);
        assert_eq!(entry["dos_date"], (40 << 9) | (1 << 5) | 2);
        support::check_unzip(&bytes, false, false)?;
    }
    Ok(())
}
