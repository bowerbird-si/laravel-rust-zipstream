//! PHP adapter conformance against the checked-in oracle fixtures.

#[path = "../../laravel-rust-zipstream-core/tests/support/mod.rs"]
mod support;

#[path = "../../laravel-rust-zipstream-core/tests/support/compare.rs"]
mod compare;

use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use laravel::{Application, event};
use laravel_rust_zipstream::{
    CompressionMethod, ConflictStrategy, RawSource, Zip, ZipBuilder, ZipFile, ZipStreamAdapterError,
    ZipStreamConfig, ZipStreamServiceProvider, ZipStreamed, ZipStreaming,
};
use serde_json::{Value, json};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const BUILDER_CASES: &str = include_str!("../../../conformance/cases/laravel-builder.json");
const BUILDER_FIXTURES: &str = include_str!("../../../conformance/fixtures/laravel-builder.json");

fn case(document: &Value, id: &str) -> Value {
    document["cases"]
        .as_array()
        .and_then(|cases| cases.iter().find(|case| case["id"] == id))
        .unwrap_or_else(|| panic!("missing case {id}"))
        .clone()
}

fn fixture(id: &str) -> Result<(Value, Value)> {
    Ok((
        case(&serde_json::from_str(BUILDER_CASES)?, id),
        case(&serde_json::from_str(BUILDER_FIXTURES)?, id),
    ))
}

fn text(input: &Value) -> &str {
    input.as_str().unwrap_or_default()
}

fn default_setting(key: &str, observed: Value) -> Result {
    let fixtures: Value =
        serde_json::from_str(include_str!("../../../conformance/fixtures/config-defaults.json"))?;
    let fixture = case(
        &fixtures,
        &format!("config-default-{}", key.replace(['_', '.'], "-")),
    );
    assert_eq!(fixture["key"], key);
    assert_eq!(fixture["default"], observed);
    Ok(())
}

#[test]
fn config_default_predict_size() -> Result {
    default_setting("predict_size", json!(ZipStreamConfig::default().predict_size))
}

#[test]
fn config_default_compression_method() -> Result {
    assert_eq!(
        ZipStreamConfig::default().compression_method,
        CompressionMethod::Store
    );
    default_setting("compression_method", json!("store"))
}

#[test]
fn config_default_ascii_filenames() -> Result {
    default_setting(
        "ascii_filenames",
        json!(ZipStreamConfig::default().ascii_filenames),
    )
}

#[test]
fn config_default_conflict_strategy() -> Result {
    assert_eq!(
        ZipStreamConfig::default().conflict_strategy,
        ConflictStrategy::Skip
    );
    default_setting("conflict_strategy", json!("skip"))
}

#[test]
fn config_default_case_insensitive_conflicts() -> Result {
    default_setting(
        "case_insensitive_conflicts",
        json!(ZipStreamConfig::default().case_insensitive_conflicts),
    )
}

#[test]
fn config_defaults_for_omitted_php_features() -> Result {
    default_setting("aws_anonymous_client", json!(false))?;
    default_setting("handoff.enabled", json!(true))?;
    default_setting("handoff.driver", json!("local"))?;
    let parity = include_str!("../../../parity.toml");
    assert!(parity.contains("id = \"handoff.external_server_and_commands\""));
    assert!(parity.contains("id = \"source.standalone_s3_uri\""));
    Ok(())
}

fn builder(input: &Value) -> Result<ZipBuilder> {
    let options = &input["config"];
    let mut config = ZipStreamConfig::default();
    config.predict_size = options["predict_size"].as_bool().unwrap_or(config.predict_size);
    config.ascii_filenames = options["ascii_filenames"]
        .as_bool()
        .unwrap_or(config.ascii_filenames);
    config.case_insensitive_conflicts = options["case_insensitive_conflicts"]
        .as_bool()
        .unwrap_or(config.case_insensitive_conflicts);
    if options["compression_method"] == "deflate" {
        config.compression_method = CompressionMethod::Deflate;
    }
    config.conflict_strategy = match options["conflict_strategy"].as_str() {
        Some("rename") => ConflictStrategy::Rename,
        Some("replace") => ConflictStrategy::Replace,
        Some("skip") | None => ConflictStrategy::Skip,
        Some(strategy) => panic!("unexpected strategy {strategy}"),
    };
    Ok(ZipBuilder::new(config)
        .set_name(text(&input["output_name"]))
        .set_comment(text(&input["comment"]))?)
}

fn add_item(builder: ZipBuilder, item: &Value, dir: &std::path::Path) -> Result<ZipBuilder> {
    let data = text(&item["data"]);
    let path = item["zip_path"].as_str().map(str::to_owned);
    match text(&item["kind"]) {
        "raw" => {
            let mut file = ZipFile::new(Arc::new(RawSource::new(data.to_owned())), path)?;
            file.set_comment(text(&item["comment"]));
            Ok(builder.add_file(file)?)
        }
        "local" => {
            let file = dir.join(text(&item["filename"]));
            std::fs::write(&file, data)?;
            Ok(builder.add(file.to_str().ok_or("invalid fixture path")?, path)?)
        }
        kind => Err(format!("unknown fixture kind {kind}").into()),
    }
}

fn name_case(id: &str) -> Result {
    let (input, expected) = fixture(id)?;
    assert_eq!(
        Zip::create(input["input"].as_str()).output_name(),
        expected["output_name"]
    );
    Ok(())
}

#[test]
fn builder_default_name() -> Result {
    name_case("builder-default-name")
}

#[test]
fn builder_name_adds_extension() -> Result {
    name_case("builder-name-adds-extension")
}

#[test]
fn builder_name_keeps_extension() -> Result {
    name_case("builder-name-keeps-extension")
}

#[test]
fn builder_add_raw_missing_filename() -> Result {
    let (_, expected) = fixture("builder-add-raw-missing-filename")?;
    assert!(matches!(
        Zip::create(None).add_raw("contents", ""),
        Err(ZipStreamAdapterError::FilenameMissing)
    ));
    assert!(text(&expected["exception"]).ends_with("FilenameMissingException"));
    Ok(())
}

async fn archive_case(id: &str) -> Result {
    let (input, expected) = fixture(id)?;
    let dir = tempfile::tempdir()?;
    let mut builder = builder(&input)?;
    for directory in input["directories"].as_array().into_iter().flatten() {
        builder = builder.add_directory(text(directory))?;
        assert!(!builder.has(text(directory)));
        assert!(builder.has_directory(text(directory)));
    }
    for item in input["items"].as_array().ok_or("missing items")? {
        builder = add_item(builder, item, dir.path())?;
    }

    assert_eq!(builder.output_name(), expected["output_name"]);
    assert_eq!(builder.comment(), expected["archive"]["archive_comment"]);
    let paths = builder.files().iter().map(ZipFile::zip_path).collect::<Vec<_>>();
    assert_eq!(json!(paths), expected["zip_paths"]);
    assert_eq!(
        builder.directories().len(),
        input["directories"].as_array().map_or(0, Vec::len)
    );
    assert_eq!(
        builder.can_predict_zip_size(),
        expected["can_predict_zip_size"] == true
    );
    assert_eq!(builder.final_size(), 0);
    let prediction = builder.predict_size().await?;
    if builder.can_predict_zip_size() {
        assert_eq!(prediction, expected["exact_size"].as_u64());
    } else {
        assert_eq!(prediction, None);
    }
    let final_size = Arc::new(AtomicU64::new(0));
    let reported = final_size.clone();
    let path = dir.path().join(builder.output_name());
    let saved = builder
        .then(move |bytes| reported.store(bytes, Ordering::SeqCst))
        .save_to(dir.path())
        .await?;
    let bytes = std::fs::read(path)?;
    assert_eq!(
        saved == bytes.len() as u64,
        expected["reported_size_matches_bytes"] == true
    );
    assert_eq!(
        final_size.load(Ordering::SeqCst) == bytes.len() as u64,
        expected["final_size_matches_bytes"] == true
    );
    if let Some(size) = expected["exact_size"].as_u64() {
        assert_eq!(size, saved);
    }
    compare::compare_archive(&bytes, &expected["archive"])?;
    Ok(())
}

#[tokio::test]
async fn builder_add_raw_and_local() -> Result {
    archive_case("builder-add-raw-and-local").await
}

#[tokio::test]
async fn builder_conflict_skip_case_insensitive() -> Result {
    archive_case("builder-conflict-skip-case-insensitive").await
}

#[tokio::test]
async fn builder_conflict_skip_case_sensitive() -> Result {
    archive_case("builder-conflict-skip-case-sensitive").await
}

#[tokio::test]
async fn builder_conflict_replace() -> Result {
    archive_case("builder-conflict-replace").await
}

#[tokio::test]
async fn builder_conflict_rename() -> Result {
    archive_case("builder-conflict-rename").await
}

#[tokio::test]
async fn builder_ascii_filenames_true() -> Result {
    archive_case("builder-ascii-filenames-true").await
}

#[tokio::test]
async fn builder_ascii_filenames_false() -> Result {
    archive_case("builder-ascii-filenames-false").await
}

#[tokio::test]
async fn builder_predict_size_store() -> Result {
    archive_case("builder-predict-size-store").await
}

#[tokio::test]
async fn builder_predict_size_deflate_disabled() -> Result {
    archive_case("builder-predict-size-deflate-disabled").await
}

#[tokio::test]
async fn builder_predict_size_off() -> Result {
    archive_case("builder-predict-size-off").await
}

#[tokio::test]
async fn builder_save_to_and_cache() -> Result {
    let (input, expected) = fixture("builder-save-to-and-cache")?;
    let dir = tempfile::tempdir()?;
    let app = Application::configure()
        .with_providers(|providers| {
            providers.add(ZipStreamServiceProvider::new());
        })
        .create();
    app.scope(async || -> Result {
        let events = event::fake();
        let size = Arc::new(AtomicU64::new(0));
        let callback = size.clone();
        let builder = builder(&input)?.cache(dir.path().join("cache.zip"))?;
        let item = &input["items"][0];
        let saved = add_item(builder, item, dir.path())?
            .then(move |bytes| callback.store(bytes, Ordering::SeqCst))
            .save_to(dir.path())
            .await?;
        let bytes = std::fs::read(dir.path().join(text(&input["output_name"])))?;
        assert_eq!(Some(saved), expected["exact_size"].as_u64());
        assert_eq!(
            size.load(Ordering::SeqCst) == saved,
            expected["then_size_matches"] == true
        );
        assert_eq!(
            bytes == std::fs::read(dir.path().join("cache.zip"))?,
            expected["saved_equals_cached"] == true
        );
        assert_eq!(
            json!(events.dispatched::<ZipStreaming>().len()),
            expected["streaming_event_count"]
        );
        assert_eq!(
            json!(events.dispatched::<ZipStreamed>().len()),
            expected["streamed_event_count"]
        );
        compare::compare_archive(&bytes, &expected["archive"])?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn builder_meta_comment_fingerprint() -> Result {
    let (input, expected) = fixture("builder-meta-comment-fingerprint")?;
    let meta: BTreeMap<String, String> = serde_json::from_value(input["meta"].clone())?;
    let dir = tempfile::tempdir()?;
    let mut forward = builder(&input)?.set_meta(meta.clone());
    let mut reverse = builder(&input)?.set_meta(meta.clone());
    let items = input["items"].as_array().ok_or("missing items")?;
    for (first, last) in items.iter().zip(items.iter().rev()) {
        forward = add_item(forward, first, dir.path())?;
        reverse = add_item(reverse, last, dir.path())?;
    }
    assert_eq!(forward.meta(), &meta);
    let fingerprint = forward.fingerprint().await?;
    assert_eq!(fingerprint, expected["fingerprint"]);
    assert_eq!(
        fingerprint == reverse.fingerprint().await?,
        expected["order_independent"] == true
    );
    Ok(())
}

#[tokio::test]
async fn builder_fingerprint_serializes_metadata_in_value_order() -> Result {
    let builder = Zip::create(None).set_meta(BTreeMap::from([
        ("z".into(), "1".into()),
        ("a".into(), "2".into()),
    ]));
    // PHP: md5('download.zip' . serialize(['z' => '1', 'a' => '2']))
    assert_eq!(builder.fingerprint().await?, "60b372456e1edc8b01891a8c5b011d21");
    Ok(())
}
