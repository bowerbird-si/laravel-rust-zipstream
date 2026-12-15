//! Defensive checks for path handling, remote policy and response limits.

use std::{net::IpAddr, sync::Arc, time::Duration};

use bytes::Bytes;
use futures_util::{StreamExt, stream};
use laravel::{Application, http::Streamed, storage, testing::MakesHttpRequests};
use laravel_rust_zipstream::{
    ConflictStrategy, DiskSource, LocalSource, RawSource, RemoteFetchPolicy, RemoteSource, SourceFuture,
    SourceStream, Zip, ZipBuilder, ZipFile, ZipSource, ZipStreamAdapterError as Error, ZipStreamConfig,
    ZipStreamError, is_public_ip, validate_remote_url,
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn remote_fetching_requires_opt_in() {
    assert!(matches!(
        Zip::create(None).add_remote("https://example.com/a", None),
        Err(Error::RemoteFetchingDisabled)
    ));
    assert!(matches!(
        Zip::create(None).add("HTTPS://example.com/a", None),
        Err(Error::RemoteFetchingDisabled)
    ));
}

#[test]
fn remote_ip_special_ranges_are_blocked() -> Result {
    for ip in [
        "0.0.0.0",
        "0.12.34.56",
        "10.0.0.1",
        "100.64.0.1",
        "100.127.255.255",
        "127.0.0.1",
        "168.63.129.16",
        "169.254.169.254",
        "172.16.0.1",
        "172.31.255.255",
        "192.0.0.1",
        "192.0.2.1",
        "192.168.0.1",
        "198.18.0.1",
        "198.19.255.255",
        "198.51.100.1",
        "203.0.113.1",
        "224.1.1.1",
        "240.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "::8.8.8.8",
        "::ffff:127.0.0.1",
        "::ffff:168.63.129.16",
        "::ffff:169.254.169.254",
        "64:ff9b::0808:0808",
        "64:ff9b:1::1",
        "100::1",
        "2001::1",
        "2001:db8::1",
        "fc00::1",
        "fd00:ec2::254",
        "fe80::1",
        "ff00::1",
    ] {
        let address: IpAddr = ip.parse()?;
        assert!(!is_public_ip(address), "{ip}");
        let url = if address.is_ipv4() {
            format!("https://{ip}/a")
        } else {
            format!("https://[{ip}]/a")
        };
        assert!(
            matches!(
                validate_remote_url(&url, &RemoteFetchPolicy::default().enabled(true)),
                Err(Error::SsrfBlocked { .. })
            ),
            "{ip}"
        );
    }
    for ip in [
        "8.8.8.8",
        "100.63.255.255",
        "100.128.0.0",
        "::ffff:8.8.8.8",
        "2606:4700::1111",
    ] {
        assert!(is_public_ip(ip.parse()?), "{ip}");
    }
    Ok(())
}

#[test]
fn remote_url_checks_scheme_credentials_and_normalized_host() {
    let policy = RemoteFetchPolicy::default().enabled(true);
    for url in [
        "https://2130706433/a",
        "https://0x7f000001/a",
        "https://0177.1/a",
        "https://127.1/a",
        "https://%31%32%37.0.0.1/a",
        "file:///example",
        "ftp://example.com/a",
        "https://user:pass@example.com/a",
        "https://:pass@example.com/a",
        "http://example.com/a",
        "https://",
    ] {
        assert!(
            matches!(validate_remote_url(url, &policy), Err(Error::SsrfBlocked { .. })),
            "{url}"
        );
    }
    assert!(validate_remote_url("http://example.com/a", &policy.clone().allow_http(true)).is_ok());
    let policy = policy.allowed_hosts(vec!["exact.example.com".into(), ".files.example.com".into()]);
    for url in ["https://EXACT.example.com./x", "https://cdn.Files.Example.Com./x"] {
        assert!(validate_remote_url(url, &policy).is_ok(), "{url}");
    }
    for url in [
        "https://sub.exact.example.com/a",
        "https://files.example.com/a",
        "https://evilfiles.example.com/a",
        "https://cdn.files.example.com.evil.example/a",
    ] {
        assert!(
            matches!(validate_remote_url(url, &policy), Err(Error::SsrfBlocked { .. })),
            "{url}"
        );
    }
}

#[tokio::test]
async fn remote_checks_dns_addresses_before_opening_stream() -> Result {
    let policy = RemoteFetchPolicy::default().enabled(true).allow_http(true);
    let source = RemoteSource::new("http://localhost:1/test", policy)?;
    assert!(matches!(
        source.calculate_size().await,
        Err(Error::SsrfBlocked { .. })
    ));
    assert!(matches!(
        source.open_stream(4096, None).await,
        Err(Error::SsrfBlocked { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn local_reads_and_outputs_obey_allowed_roots() -> Result {
    let inside = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let local = inside.path().join("inside.txt");
    let other = outside.path().join("outside.txt");
    std::fs::write(&local, "local")?;
    std::fs::write(&other, "outside")?;
    let mut config = ZipStreamConfig::default();
    config.allowed_roots = vec![inside.path().into()];
    assert!(matches!(
        ZipBuilder::new(config.clone()).add_local(&other, None),
        Err(Error::PathOutsideAllowedRoots)
    ));
    assert!(matches!(
        ZipBuilder::new(config.clone()).cache(outside.path().join("x.zip")),
        Err(Error::PathOutsideAllowedRoots)
    ));
    assert!(matches!(
        ZipBuilder::new(config.clone())
            .add_raw("test", "test.txt")?
            .save_to(outside.path())
            .await,
        Err(Error::PathOutsideAllowedRoots)
    ));
    ZipBuilder::new(config)
        .add_local(&local, None)?
        .save_to(inside.path())
        .await?;
    assert!(inside.path().join("download.zip").is_file());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_symlink_escape_and_detects_replacement_before_read() -> Result {
    use std::os::unix::fs::symlink;

    let inside = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let path = inside.path().join("file.txt");
    let secret = outside.path().join("file.txt");
    std::fs::write(&path, "safe")?;
    std::fs::write(&secret, "outside")?;
    let mut config = ZipStreamConfig::default();
    config.allowed_roots = vec![inside.path().into()];
    let archive = ZipBuilder::new(config.clone()).add_local(&path, None)?;
    std::fs::remove_file(&path)?;
    symlink(&secret, &path)?;
    assert!(matches!(
        ZipBuilder::new(config).add_local(&path, None),
        Err(Error::PathOutsideAllowedRoots)
    ));
    assert!(matches!(
        archive.save_to(inside.path()).await,
        Err(Error::PathOutsideAllowedRoots)
    ));
    assert!(!inside.path().join("download.zip").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn local_fifo_does_not_block() -> Result {
    use rustix::fs::{CWD, Mode, mkfifoat};
    let temp = tempfile::tempdir()?;
    let fifo = temp.path().join("named-pipe");
    mkfifoat(CWD, &fifo, Mode::RUSR | Mode::WUSR)?;
    assert!(matches!(
        Zip::create(None).add_local(fifo, None),
        Err(Error::Core(ZipStreamError::NotRegularFile))
    ));
    assert!(matches!(
        Zip::create(None).add_local(temp.path(), Some("directory".into())),
        Err(Error::Core(ZipStreamError::NotRegularFile))
    ));
    Ok(())
}

#[tokio::test]
async fn rejects_zip_slip_for_all_entry_kinds() -> Result {
    fn invalid<T>(result: std::result::Result<T, Error>) -> bool {
        matches!(result, Err(Error::Core(ZipStreamError::InvalidEntryName { .. })))
    }
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("source");
    std::fs::write(&path, "source")?;
    let app = Application::configure().create();
    app.scope(async || -> Result {
        let disk = storage::fake("local").map_err(|error| error.to_string())?;
        for name in [
            "../escape",
            "safe/../../escape",
            "C:/escape",
            "..\\escape",
            "bad\0name",
        ] {
            assert!(invalid(Zip::create(None).add_raw("data", name)));
            assert!(invalid(Zip::create(None).add_local(&path, Some(name.into()))));
            assert!(invalid(Zip::create(None).add_from_disk(
                (*disk).clone(),
                "file",
                Some(name.into())
            )));
            assert!(invalid(Zip::create(None).add_directory(name)));
        }
        Ok(())
    })
    .await
}

struct UnknownSize;

impl ZipSource for UnknownSize {
    fn source_id(&self) -> &str {
        "anonymous stream"
    }

    fn default_zip_path(&self) -> std::result::Result<String, Error> {
        Ok("stream.txt".into())
    }

    fn can_predict_size(&self) -> bool {
        false
    }

    fn calculate_size(&self) -> SourceFuture<'_, Option<u64>> {
        Box::pin(async { Ok(None) })
    }

    fn open_stream(&self, _: usize, _: Option<u64>) -> SourceFuture<'_, SourceStream> {
        Box::pin(async {
            let chunks: SourceStream = Box::pin(stream::iter([
                Ok(Bytes::from_static(b"abc")),
                Ok(Bytes::from_static(b"def")),
            ]));
            Ok(chunks)
        })
    }
}

async fn entry_limit() -> laravel::Result<Streamed> {
    let mut config = ZipStreamConfig::default();
    config.max_entry_size = Some(5);
    Ok(ZipBuilder::new(config)
        .add_file(ZipFile::new(Arc::new(UnknownSize), None)?)?
        .response()
        .await?)
}

async fn total_limit() -> laravel::Result<Streamed> {
    let mut config = ZipStreamConfig::default();
    config.max_total_size = Some(7);
    Ok(ZipBuilder::new(config)
        .add_raw("head", "head.txt")?
        .add_file(ZipFile::new(Arc::new(UnknownSize), None)?)?
        .response()
        .await?)
}

async fn count_limit() -> laravel::Result<Streamed> {
    let mut config = ZipStreamConfig::default();
    config.max_entries = 1;
    Ok(ZipBuilder::new(config)
        .add_directory("one")?
        .add_raw("two", "two.txt")?
        .response()
        .await?)
}

#[tokio::test]
async fn response_enforces_entry_count_and_streaming_size_limits() -> Result {
    let app = Application::configure()
        .with_routing(|routes, _| {
            routes.routes(|router| {
                router.get("/entry", entry_limit);
                router.get("/total", total_limit);
                router.get("/count", count_limit);
            });
        })
        .create();
    app.get("/count").await.assert_status(500);
    for path in ["/entry", "/total"] {
        let response = tokio::time::timeout(Duration::from_secs(5), app.get(path).into_future()).await?;
        response.assert_ok().assert_body_failed();
        assert_eq!(response.header("content-length"), None);
    }
    Ok(())
}

#[tokio::test]
async fn failed_save_preserves_previous_files_and_never_completes_callback() -> Result {
    let temp = tempfile::tempdir()?;
    let target = temp.path().join("download.zip");
    let cache = temp.path().join("cache.zip");
    std::fs::write(&target, "previous output")?;
    std::fs::write(&cache, "previous cache")?;
    let mut config = ZipStreamConfig::default();
    config.max_entry_size = Some(5);
    let result = ZipBuilder::new(config)
        .add_file(ZipFile::new(Arc::new(UnknownSize), None)?)?
        .cache(&cache)?
        .then(|_| panic!("callback ran on failure"))
        .save_to(temp.path())
        .await;
    assert!(matches!(
        result,
        Err(Error::Core(ZipStreamError::LimitExceeded { .. }))
    ));
    assert_eq!(std::fs::read(target)?, b"previous output");
    assert_eq!(std::fs::read(cache)?, b"previous cache");
    Ok(())
}

#[test]
fn rejects_oversized_queued_payloads_and_comments() -> Result {
    let mut config = ZipStreamConfig::default();
    config.max_entry_size = Some(3);
    config.max_total_size = Some(5);
    assert!(matches!(
        ZipBuilder::new(config.clone()).add_raw("abcd", "a"),
        Err(Error::Core(ZipStreamError::LimitExceeded {
            limit: "max_entry_size",
            max: 3
        }))
    ));
    assert!(matches!(
        ZipBuilder::new(config).add_raw("abc", "a")?.add_raw("def", "b"),
        Err(Error::Core(ZipStreamError::LimitExceeded {
            limit: "max_total_size",
            max: 5
        }))
    ));
    let mut file = ZipFile::new(Arc::new(RawSource::new("x")), Some("x".into()))?;
    let comment = "a".repeat(65_536);
    file.set_comment(comment.clone());
    assert!(matches!(
        Zip::create(None).add_file(file),
        Err(Error::Core(ZipStreamError::LimitExceeded {
            limit: "max_comment_bytes",
            max: 65_535
        }))
    ));
    assert!(matches!(
        Zip::create(None).set_comment(comment),
        Err(Error::Core(ZipStreamError::LimitExceeded {
            limit: "max_comment_bytes",
            max: 65_535
        }))
    ));
    assert!(matches!(
        Zip::create(None).set_comment("PK\x05\x06"),
        Err(Error::Core(ZipStreamError::InvalidOption {
            field: "comment",
            ..
        }))
    ));
    Ok(())
}

#[tokio::test]
async fn metadata_and_known_payload_budgets_account_for_conflicts() -> Result {
    let mut config = ZipStreamConfig::default();
    config.max_metadata_bytes = 97;
    config.max_entry_size = Some(10);
    config.max_total_size = Some(4);
    let mut first = ZipFile::new(Arc::new(RawSource::new("four")), Some("a".into()))?;
    first.set_comment("xy");
    let mut replacement = ZipFile::new(Arc::new(RawSource::new("xx")), Some("A".into()))?;
    replacement.set_filesize(2).set_comment("x");
    let mut builder = ZipBuilder::new(config.clone())
        .add_file(first.clone())?
        .add_raw("skipped payload", "A")?
        .add_directory("d")?
        .add_directory("D")?;
    assert_eq!(builder.files()[0].filesize(), Some(4));
    assert!(builder.has_directory("D"));
    assert!(!builder.has("D"));
    assert!(builder.predict_size().await?.is_some());
    assert!(matches!(
        builder.set_comment("a"),
        Err(Error::Core(ZipStreamError::LimitExceeded {
            limit: "max_metadata_bytes",
            max: 97
        }))
    ));

    config.conflict_strategy = ConflictStrategy::Replace;
    let mut builder = ZipBuilder::new(config)
        .add_file(first)?
        .add_file(replacement)?
        .add_raw("hi", "b")?
        .set_comment("ab")?;
    assert_eq!(builder.files()[0].zip_path(), "A");
    assert_eq!(builder.files()[0].filesize(), Some(2));
    assert!(builder.predict_size().await?.is_some());
    assert!(matches!(
        builder.add_directory("d"),
        Err(Error::Core(ZipStreamError::LimitExceeded {
            limit: "max_metadata_bytes",
            max: 97
        }))
    ));

    let mut config = ZipStreamConfig::default();
    config.max_metadata_bytes = 47;
    let builder = ZipBuilder::new(config).add_raw("x", "a")?;
    assert!(matches!(
        builder.add_raw("y", "b"),
        Err(Error::Core(ZipStreamError::LimitExceeded {
            limit: "max_metadata_bytes",
            max: 47
        }))
    ));
    Ok(())
}

#[tokio::test]
async fn sources_reject_invalid_chunks_before_opening() -> Result {
    let app = Application::configure().create();
    let disk = app
        .scope(async || storage::fake("local"))
        .await
        .map_err(|error| error.to_string())?;
    let sources: [&dyn ZipSource; 3] = [
        &LocalSource::new("missing.txt", Vec::new())?,
        &DiskSource::new((*disk).clone(), "missing.txt"),
        &RemoteSource::new(
            "https://example.com/file",
            RemoteFetchPolicy::default().enabled(true),
        )?,
    ];
    for source in sources {
        for size in [4095, 1_048_577, usize::MAX] {
            assert!(matches!(
                source.open_stream(size, None).await,
                Err(Error::Core(ZipStreamError::InvalidOption {
                    field: "chunk_size",
                    reason: "must be between 4096 and 1048576 bytes",
                }))
            ));
        }
    }
    Ok(())
}

#[tokio::test]
async fn local_source_rechecks_byte_limit_as_file_grows() -> Result {
    use std::io::Write;

    let temp = tempfile::tempdir()?;
    let path = temp.path().join("growing");
    std::fs::write(&path, "abc")?;
    let source = LocalSource::new(&path, Vec::new())?;
    let mut body = source.open_stream(4096, Some(5)).await?;
    assert_eq!(body.next().await.transpose()?, Some(Bytes::from_static(b"abc")));
    std::fs::OpenOptions::new()
        .append(true)
        .open(path)?
        .write_all(b"def")?;
    assert!(matches!(
        body.next().await,
        Some(Err(Error::Core(ZipStreamError::LimitExceeded {
            limit: "max_entry_size",
            max: 5
        })))
    ));
    assert!(body.next().await.is_none());
    Ok(())
}

#[tokio::test]
async fn storage_sources_and_sinks_require_application_context() -> Result {
    let app = Application::configure().create();
    let disk = app
        .scope(async || storage::fake("local"))
        .await
        .map_err(|error| error.to_string())?;
    let disk = (*disk).clone();
    let source = DiskSource::new(disk.clone(), "file.txt");
    let expected = "an active Laravel application context is required for storage disk operations";
    assert!(matches!(source.calculate_size().await, Err(Error::Storage(message)) if message == expected));
    assert!(
        matches!(source.open_stream(4096, None).await, Err(Error::Storage(message)) if message == expected)
    );
    assert!(matches!(
        Zip::create(None).add_raw("x", "a")?.save_to_disk(disk, "").await,
        Err(Error::Storage(message)) if message == expected
    ));
    Ok(())
}

#[tokio::test]
async fn rejects_network_and_device_paths_before_io() -> Result {
    for path in [
        r"\\server\share\file.txt",
        r"\\?\C:\file.txt",
        r"\\.\pipe\foo",
        "//server/share/file.txt",
    ] {
        assert!(matches!(
            LocalSource::new(path, Vec::new()),
            Err(Error::PathOutsideAllowedRoots)
        ));
        assert!(matches!(
            Zip::create(None).add(path, Some("file.txt".into())),
            Err(Error::PathOutsideAllowedRoots)
        ));
        assert!(matches!(
            Zip::create(None).cache(path),
            Err(Error::PathOutsideAllowedRoots)
        ));
        assert!(matches!(
            Zip::create(None).save_to(path).await,
            Err(Error::PathOutsideAllowedRoots)
        ));
    }
    Ok(())
}

#[tokio::test]
async fn rejects_unsafe_saved_archive_names() -> Result {
    let temp = tempfile::tempdir()?;
    let app = Application::configure().create();
    let disk = app
        .scope(async || storage::fake("local"))
        .await
        .map_err(|error| error.to_string())?;
    for name in [
        "report.",
        "report ",
        "dir./file.txt",
        "CON",
        "con.txt",
        "NUL.tar.gz",
        "LPT1.pdf",
        "com9",
    ] {
        assert!(matches!(
            Zip::create(Some(name)).save_to(temp.path()).await,
            Err(Error::NotWritable)
        ));
        assert!(matches!(
            Zip::create(Some(name)).save_to_disk((*disk).clone(), "").await,
            Err(Error::NotWritable)
        ));
    }
    for name in [
        "report.",
        "report ",
        "CON",
        "con.txt",
        "NUL.tar.gz",
        "LPT1.pdf",
        "com9",
    ] {
        assert!(matches!(
            Zip::create(None).cache(temp.path().join(name)),
            Err(Error::NotWritable)
        ));
    }
    Ok(())
}

#[tokio::test]
async fn response_rejects_definitive_prediction_failure() -> Result {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("source");
    std::fs::write(&path, "four")?;
    let mut config = ZipStreamConfig::default();
    config.max_entry_size = Some(3);
    let mut file = ZipFile::new(Arc::new(LocalSource::new(path, Vec::new())?), None)?;
    file.set_filesize(None);
    assert!(matches!(
        ZipBuilder::new(config).add_file(file)?.response().await,
        Err(Error::Core(ZipStreamError::LimitExceeded {
            limit: "max_entry_size",
            max: 3
        }))
    ));
    Ok(())
}

#[tokio::test]
async fn oversized_storage_object_is_rejected_before_read_through_promotion() -> Result {
    use laravel::config::filesystems::{Filesystems, LocalDisk, ReadThroughDisk};

    let primary = tempfile::tempdir()?;
    let fallback = tempfile::tempdir()?;
    std::fs::write(fallback.path().join("file.txt"), "oversized")?;
    let primary_disk = LocalDisk::new(primary.path());
    let fallback_disk = LocalDisk::new(fallback.path());
    let app = Application::configure()
        .with_config(move |config, _| {
            let disks = config.section_mut::<Filesystems>();
            disks.add_disk("primary", primary_disk.clone());
            disks.add_disk("fallback", fallback_disk.clone());
            disks.add_disk(
                "combined",
                ReadThroughDisk::new("primary", "fallback").throw_on_promotion_failure(),
            );
        })
        .create();
    app.scope(async || -> Result {
        let disk = storage::disk("combined").map_err(|error| error.to_string())?;
        let source = DiskSource::new(disk, "file.txt");
        assert!(matches!(
            source.open_stream(4096, Some(3)).await,
            Err(Error::Core(ZipStreamError::LimitExceeded {
                limit: "max_entry_size",
                max: 3
            }))
        ));
        assert!(!primary.path().join("file.txt").exists());
        let mut allowed = source.open_stream(4096, Some(9)).await?;
        assert_eq!(
            allowed.next().await.transpose()?,
            Some(Bytes::from_static(b"oversized"))
        );
        assert!(primary.path().join("file.txt").is_file());
        Ok(())
    })
    .await
}

#[tokio::test]
async fn declared_filesize_rejects_a_source_that_grew() -> Result {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("local");
    std::fs::write(&path, "abc")?;
    let mut file = ZipFile::new(Arc::new(LocalSource::new(&path, Vec::new())?), None)?;
    file.set_filesize(3);
    let builder = Zip::create(None).add_file(file)?;
    std::fs::write(path, "abcd")?;
    assert!(matches!(
        builder.save_to(dir.path()).await,
        Err(Error::Core(ZipStreamError::FileSizeIncorrect {
            expected: 3,
            actual: 4
        }))
    ));
    assert!(!dir.path().join("download.zip").exists());
    Ok(())
}

#[tokio::test]
async fn response_can_opt_into_public_caching() -> Result {
    async fn download() -> laravel::Result<Streamed> {
        Ok(Zip::create(None)
            .public_cache(true)
            .add_raw("test", "test.txt")?
            .response()
            .await?)
    }

    let app = Application::configure()
        .with_routing(|routes, _| {
            routes.routes(|router| {
                router.get("/download", download);
            });
        })
        .create();
    let response = app.get("/download").await;
    response.assert_ok();
    assert_eq!(response.header("pragma"), Some("public"));
    assert_eq!(response.header("cache-control"), Some("public, must-revalidate"));
    Ok(())
}

#[tokio::test]
async fn lowered_filesize_cannot_hide_retained_raw_payload_and_raw_source_validates_chunk_size() -> Result {
    let raw = Arc::new(RawSource::new(vec![b'x'; 16]));
    assert!(matches!(
        raw.open_stream(128, None).await,
        Err(Error::Core(ZipStreamError::InvalidOption {
            field: "chunk_size",
            ..
        }))
    ));
    let mut file = ZipFile::new(raw, Some("big.bin".into()))?;
    file.set_filesize(0);
    let mut config = ZipStreamConfig::default();
    config.max_entry_size = Some(8);
    assert!(matches!(
        ZipBuilder::new(config).add_file(file),
        Err(Error::Core(ZipStreamError::LimitExceeded {
            limit: "max_entry_size",
            ..
        }))
    ));
    Ok(())
}

#[tokio::test]
async fn response_propagates_dos_time_overflow_during_prediction() -> Result {
    let mut file = ZipFile::new(Arc::new(RawSource::new("old")), Some("old.txt".into()))?;
    file.set_last_modified(laravel_rust_zipstream::ZipTimestamp::from_unix_timestamp(0));
    let result = ZipBuilder::new(ZipStreamConfig::default())
        .add_file(file)?
        .response()
        .await;
    assert!(matches!(
        result,
        Err(Error::Core(ZipStreamError::DosTimeOverflow { .. }))
    ));
    Ok(())
}

#[test]
fn core_writer_rejects_network_and_device_paths() {
    let mut zip =
        laravel_rust_zipstream::ZipStream::new(Vec::new(), laravel_rust_zipstream::ArchiveOptions::default())
            .expect("writer");
    for bad in [
        r"\\server\share\file.txt",
        "//server/share/file.txt",
        r"\\.\pipe\x",
    ] {
        assert!(matches!(
            zip.add_file_from_path("a.txt", bad, laravel_rust_zipstream::EntryOptions::default()),
            Err(ZipStreamError::FileNotReadable)
        ));
    }
}
