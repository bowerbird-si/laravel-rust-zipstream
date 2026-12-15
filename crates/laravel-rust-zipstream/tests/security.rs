//! Defensive checks for path handling, remote policy and response limits.

use std::{net::IpAddr, sync::Arc, time::Duration};

use bytes::Bytes;
use futures_util::stream;
use laravel::{Application, http::Streamed, storage, testing::MakesHttpRequests};
use laravel_rust_zipstream::{
    RemoteFetchPolicy, RemoteSource, SourceFuture, SourceStream, Zip, ZipBuilder, ZipFile, ZipSource,
    ZipStreamAdapterError as Error, ZipStreamConfig, ZipStreamError, is_public_ip, validate_remote_url,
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
