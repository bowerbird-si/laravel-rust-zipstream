//! Input validation, limits, and streaming regression tests.

mod support;

use std::{
    io::{self, Read, Write},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use laravel_rust_zipstream_core::{
    ArchiveOptions, CompressionMethod, EntryOptions, HttpHeaderOptions, Limits, OperationMode,
    PredictedEntry, ZipArchiveEncoder, ZipStream, ZipStreamError, ZipTimestamp, build_http_headers,
    predict_archive_size, sanitize_directory_name, sanitize_entry_name,
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn store_options() -> ArchiveOptions {
    ArchiveOptions::default().default_compression_method(CompressionMethod::Store)
}

#[test]
fn rejects_unsafe_paths() -> Result {
    for name in [
        "../evil",
        "a/../../evil",
        "a/../b",
        "./a",
        "a/./b",
        "a\\b",
        "C:\\evil",
        "C:evil",
        "a\0b",
        "a\u{1f}b",
        "a\u{7f}b",
        "",
        "/",
        "///",
        "a:b",
        "a*b",
        "a?b",
        "a\"b",
        "a<b",
        "a>b",
        "a|b",
        "a/.. /b",
        "report.",
        "report ",
        "dir./file.txt",
        "CON",
        "con.txt",
        "NUL.tar.gz",
        "LPT1.pdf",
        "com9",
        "dir/AuX .txt",
        "dir/PRN.txt",
        "a/ . /b/  ",
    ] {
        for ascii in [false, true] {
            for result in [
                sanitize_entry_name(name, ascii),
                sanitize_directory_name(name, ascii),
            ] {
                assert!(
                    matches!(result, Err(ZipStreamError::InvalidEntryName { .. })),
                    "{name:?}"
                );
            }
        }
    }
    for name in ["．", "．．", "a/．．/x", "\u{10ffff}", "ＣＯＮ.txt"] {
        assert!(
            matches!(
                sanitize_entry_name(name, true),
                Err(ZipStreamError::InvalidEntryName { .. })
            ),
            "{name:?}"
        );
    }
    assert_eq!(sanitize_entry_name("a／b：c？d", true)?, "abcd");
    assert_eq!(sanitize_entry_name("a//b/", false)?, "a/b");
    assert_eq!(sanitize_directory_name("//a//b///", false)?, "a/b/");
    assert_eq!(sanitize_entry_name(&"é".repeat(32_767), false)?.len(), 65_534);
    assert!(sanitize_entry_name(&"é".repeat(32_768), false).is_err());
    assert!(sanitize_directory_name(&"a".repeat(65_535), false).is_err());
    Ok(())
}

#[test]
fn sanitizes_http_filename_and_rejects_control_in_headers() -> Result {
    let values = build_http_headers(&HttpHeaderOptions {
        output_name: Some("  café\"';\\\r\n\0\t.zip ".into()),
        content_length: Some(125),
        ..HttpHeaderOptions::default()
    })?;
    assert_eq!(values[1].1, "attachment; filename*=UTF-8''caf%C3%A9.zip");
    assert_eq!(values[4], ("Content-Length", "125".into()));
    assert_eq!(values[5], ("X-Accel-Buffering", "no".into()));
    for value in ["a\r\nInjected: yes", "a\0b", "a\tb"] {
        let options = HttpHeaderOptions {
            content_type: value.into(),
            ..HttpHeaderOptions::default()
        };
        assert!(matches!(
            build_http_headers(&options),
            Err(ZipStreamError::InvalidOption {
                field: "content_type",
                ..
            })
        ));
        let options = HttpHeaderOptions {
            content_disposition: value.into(),
            ..HttpHeaderOptions::default()
        };
        assert!(matches!(
            build_http_headers(&options),
            Err(ZipStreamError::InvalidOption {
                field: "content_disposition",
                ..
            })
        ));
    }
    Ok(())
}

#[test]
fn enforces_count_size_comment_and_buffer_limits() -> Result {
    for size in [4095, 1_048_577] {
        let options = store_options().limits(Limits {
            chunk_size: size,
            ..Limits::default()
        });
        assert!(matches!(
            ZipArchiveEncoder::new(options),
            Err(ZipStreamError::InvalidOption {
                field: "chunk_size",
                ..
            })
        ));
    }
    for size in [4096, 1_048_576] {
        ZipArchiveEncoder::new(store_options().limits(Limits {
            chunk_size: size,
            ..Limits::default()
        }))?;
    }
    let mut zip = ZipStream::new(
        Vec::new(),
        store_options().limits(Limits {
            max_entries: 1,
            max_comment_bytes: 3,
            ..Limits::default()
        }),
    )?;
    assert!(matches!(
        zip.add_directory("folder", EntryOptions::default().comment("long")),
        Err(ZipStreamError::LimitExceeded {
            limit: "max_comment_bytes",
            max: 3
        })
    ));
    zip.add_directory("folder", EntryOptions::default())?;
    assert!(matches!(
        zip.add_directory("another", EntryOptions::default()),
        Err(ZipStreamError::LimitExceeded {
            limit: "max_entries",
            max: 1
        })
    ));
    zip.finish()?;

    for (limits, expected) in [
        (
            Limits {
                max_entry_size: Some(3),
                ..Limits::default()
            },
            "max_entry_size",
        ),
        (
            Limits {
                max_total_size: Some(4),
                ..Limits::default()
            },
            "max_total_size",
        ),
    ] {
        let mut zip = ZipStream::new(Vec::new(), store_options().limits(limits))?;
        zip.add_file("prefix", b"xx", EntryOptions::default())?;
        let read = Arc::new(AtomicUsize::new(0));
        let result = zip.add_file_from_reader(
            "overflow",
            Repeating {
                left: 100_000,
                read: read.clone(),
            },
            EntryOptions::default(),
        );
        assert!(matches!(result, Err(ZipStreamError::LimitExceeded { limit, .. }) if limit == expected));
        assert_eq!(
            read.load(Ordering::Relaxed),
            if expected == "max_entry_size" { 4 } else { 3 }
        );
        assert!(matches!(zip.finish(), Err(ZipStreamError::AlreadyFinished)));
        assert!(!zip.into_inner().windows(4).any(|window| window == b"PK\x05\x06"));
    }
    Ok(())
}

#[test]
fn exact_size_caps_reader_and_short_source_aborts() -> Result {
    let mut zip = ZipStream::new(Vec::new(), store_options())?;
    let read = Arc::new(AtomicUsize::new(0));
    zip.add_file_from_reader(
        "capped",
        Repeating {
            left: 60,
            read: read.clone(),
        },
        EntryOptions::default().exact_size(7),
    )?;
    assert_eq!(read.load(Ordering::Relaxed), 7);
    let result = zip.add_file_from_reader("short", &b"123"[..], EntryOptions::default().exact_size(5));
    assert!(matches!(
        result,
        Err(ZipStreamError::FileSizeIncorrect {
            expected: 5,
            actual: 3
        })
    ));
    assert!(matches!(zip.finish(), Err(ZipStreamError::AlreadyFinished)));
    Ok(())
}

#[test]
fn zip64_size_and_offset_prediction() -> Result {
    let options = store_options().default_enable_zero_header(false);
    let disabled = options.clone().enable_zip64(false);
    let max = u64::from(u32::MAX);
    let entry = |name, size| PredictedEntry {
        name,
        size,
        options: EntryOptions::default(),
        directory: false,
    };
    let single = [entry("a", max - 36)];
    assert_eq!(predict_archive_size(&disabled, &single)?, max - 1 + 47 + 22);
    assert!(matches!(
        predict_archive_size(&disabled, &[entry("a", max - 35)]),
        Err(ZipStreamError::Overflow { .. })
    ));

    let single = [entry("a", max)];
    assert_eq!(
        predict_archive_size(&options, &single)?,
        max + 35 + 20 + 47 + 20 + 76 + 22
    );
    assert!(matches!(
        predict_archive_size(&disabled, &single),
        Err(ZipStreamError::Overflow { .. })
    ));

    let pair = [entry("a", max - 35), entry("b", 0)];
    assert_eq!(
        predict_archive_size(&options, &pair)?,
        max + 35 + 47 * 2 + 12 + 76 + 22
    );
    assert!(matches!(
        predict_archive_size(&disabled, &pair),
        Err(ZipStreamError::Overflow { .. })
    ));
    assert!(matches!(
        predict_archive_size(&options, &[entry("a", u64::MAX)]),
        Err(ZipStreamError::Overflow { .. })
    ));
    Ok(())
}

#[test]
fn zip64_entry_count_threshold() -> Result {
    let options = store_options().default_enable_zero_header(false);
    let disabled = options.clone().enable_zip64(false);
    let entries = vec![
        PredictedEntry {
            name: "x",
            size: 0,
            options: EntryOptions::default(),
            directory: true
        };
        65_535
    ];
    let below = predict_archive_size(&disabled, &entries[..65_534])?;
    assert_eq!(below, 65_534 * 84 + 22);
    assert!(matches!(
        predict_archive_size(&disabled, &entries),
        Err(ZipStreamError::Overflow { .. })
    ));

    let mut zip = ZipStream::new(Vec::new(), options.clone())?;
    let time = ZipTimestamp::from_unix_timestamp(315_532_800);
    for _ in &entries {
        zip.add_directory("x", EntryOptions::default().last_modified(time))?;
    }
    let predicted = predict_archive_size(&options, &entries)?;
    assert_eq!(zip.finish()?, predicted);
    assert_eq!(predicted, below + 84 + 76);
    let bytes = zip.into_inner();
    let end = bytes.len() - 98;
    assert_eq!(support::u32_at(&bytes, end), 0x0606_4b50);
    assert_eq!(support::u64_at(&bytes, end + 32), 65_535);
    assert_eq!(support::u64_at(&bytes, end + 40), 65_535 * 48);
    assert_eq!(support::u64_at(&bytes, end + 48), 65_535 * 36);
    assert_eq!(support::u32_at(&bytes, end + 56), 0x0706_4b50);
    assert_eq!(support::u64_at(&bytes, end + 64), end as u64);
    assert_eq!(support::u16_at(&bytes, bytes.len() - 12), u16::MAX);
    Ok(())
}

#[test]
fn callbacks_replay_after_simulation() -> Result {
    for (mode, method, measured_calls) in [
        (OperationMode::SimulateStrict, CompressionMethod::Store, 0),
        (OperationMode::SimulateLax, CompressionMethod::Deflate, 1),
    ] {
        let mut zip = ZipStream::new(
            Vec::new(),
            store_options()
                .operation_mode(mode)
                .default_compression_method(method),
        )?;
        let calls = Arc::new(AtomicUsize::new(0));
        let factory_calls = calls.clone();
        let callback = move || {
            factory_calls.fetch_add(1, Ordering::Relaxed);
            Ok(&b"abc"[..])
        };
        zip.add_file_from_callback("callback.txt", callback, EntryOptions::default().exact_size(3))?;
        assert_eq!(calls.load(Ordering::Relaxed), measured_calls);
        assert!(matches!(
            zip.execute_simulation(),
            Err(ZipStreamError::SimulationNotFinished)
        ));
        let size = zip.finish()?;
        assert_eq!(zip.execute_simulation()?, size);
        assert_eq!(zip.into_inner().len() as u64, size);
        assert_eq!(calls.load(Ordering::Relaxed), measured_calls + 1);
    }
    Ok(())
}

#[test]
fn replay_length_changes_abort_before_central_directory() -> Result {
    let mut zip = ZipStream::new(
        Vec::new(),
        store_options().operation_mode(OperationMode::SimulateLax),
    )?;
    let calls = AtomicUsize::new(0);
    zip.add_file_from_callback(
        "changing",
        move || {
            let first = calls.fetch_add(1, Ordering::Relaxed) == 0;
            Ok(if first { &b"a"[..] } else { &b"abcd"[..] })
        },
        EntryOptions::default(),
    )?;
    zip.finish()?;
    assert!(matches!(
        zip.execute_simulation(),
        Err(ZipStreamError::FileSizeIncorrect { .. })
    ));
    assert!(matches!(zip.finish(), Err(ZipStreamError::AlreadyFinished)));
    assert!(!zip.into_inner().windows(4).any(|window| window == b"PK\x05\x06"));
    Ok(())
}

#[test]
fn rejects_special_local_files() -> Result {
    let dir = tempfile::tempdir()?;
    let mut zip = ZipStream::new(Vec::new(), store_options())?;
    assert!(matches!(
        zip.add_file_from_path("dir", dir.path(), EntryOptions::default()),
        Err(ZipStreamError::NotRegularFile)
    ));
    #[cfg(unix)]
    {
        let pipe = dir.path().join("pipe");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &pipe,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::RUSR,
            0,
        )?;
        assert!(matches!(
            zip.add_file_from_path("fifo", pipe, EntryOptions::default()),
            Err(ZipStreamError::NotRegularFile)
        ));
    }
    Ok(())
}

#[test]
fn rejects_dos_upper_bound_and_invalid_dates() -> Result {
    assert_eq!(
        ZipTimestamp::from_ymd_hms(2107, 12, 31, 23, 59, 59)?
            .to_dos()?
            .dos_date,
        0xff9f
    );
    assert!(matches!(
        ZipTimestamp::from_ymd_hms(2108, 1, 1, 0, 0, 0)?.to_dos(),
        Err(ZipStreamError::DosTimeOverflow { .. })
    ));
    assert!(ZipTimestamp::from_ymd_hms(2100, 2, 29, 0, 0, 0).is_err());
    assert!(ZipTimestamp::from_ymd_hms(2000, 2, 29, 0, 0, 0)?.to_dos().is_ok());
    Ok(())
}

struct Repeating {
    left: usize,
    read: Arc<AtomicUsize>,
}

impl Read for Repeating {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        assert!(buffer.len() <= 65_536);
        let count = self.left.min(buffer.len());
        buffer[..count].fill(b'z');
        self.left -= count;
        self.read.fetch_add(count, Ordering::Relaxed);
        Ok(count)
    }
}

#[derive(Default)]
struct BoundedSink(Vec<u8>);

impl Write for BoundedSink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        assert!(bytes.len() <= 65_536);
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn streams_eight_mib_with_bounded_io_and_verified_crc() -> Result {
    let size = 8 * 1024 * 1024;
    for method in [CompressionMethod::Store, CompressionMethod::Deflate] {
        let mut zip = ZipStream::new(
            BoundedSink::default(),
            store_options().default_compression_method(method),
        )?;
        let read = Arc::new(AtomicUsize::new(0));
        zip.add_file_from_reader(
            "large.bin",
            Repeating {
                left: size,
                read: read.clone(),
            },
            EntryOptions::default(),
        )?;
        assert_eq!(read.load(Ordering::Relaxed), size);
        zip.finish()?;
        let bytes = zip.into_inner().0;
        let archive = support::inspect(&bytes);
        let entry = &archive["entries"][0];
        let mut crc = crc32fast::Hasher::new();
        for _ in 0..size / 4096 {
            crc.update(&[b'z'; 4096]);
        }
        assert_eq!(entry["crc32"], format!("{:08x}", crc.finalize()));
        assert_eq!(entry["extracted_size"], size);
        support::check_unzip(&bytes, false, false)?;
    }
    Ok(())
}

#[test]
fn sink_failure_closes_writer() -> Result {
    struct FailsAfter {
        remaining: usize,
        bytes: Vec<u8>,
    }
    impl Write for FailsAfter {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if self.remaining == 0 {
                return Err(io::Error::other("simulated write error"));
            }
            let count = self.remaining.min(data.len());
            self.remaining -= count;
            self.bytes.extend_from_slice(&data[..count]);
            Ok(count)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut zip = ZipStream::new(
        FailsAfter {
            remaining: 70,
            bytes: Vec::new(),
        },
        store_options(),
    )?;
    let result = zip.add_file("payload", &[0; 100], EntryOptions::default());
    assert!(matches!(result, Err(ZipStreamError::Io(_))));
    assert!(matches!(zip.finish(), Err(ZipStreamError::AlreadyFinished)));
    assert_eq!(zip.into_inner().bytes.len(), 70);
    Ok(())
}

#[test]
fn http_headers_are_private_by_default() -> Result {
    let headers = build_http_headers(&HttpHeaderOptions::default())?;
    assert!(headers.contains(&("Cache-Control", "private, no-store".into())));
    assert!(headers.iter().all(|(name, _)| *name != "Pragma"));
    Ok(())
}

#[test]
fn archive_comment_rejects_embedded_eocd_signature() -> Result {
    assert!(matches!(
        ZipArchiveEncoder::new(store_options().comment("prefixPK\x05\x06suffix")),
        Err(ZipStreamError::InvalidOption {
            field: "comment",
            reason: "must not contain the ZIP end-of-central-directory signature",
        })
    ));
    let mut zip = ZipStream::new(Vec::new(), store_options().comment("normal comment"))?;
    zip.finish()?;
    assert!(zip.into_inner().ends_with(b"normal comment"));
    Ok(())
}

#[test]
fn limits_total_central_directory_bytes_and_archive_comment() -> Result {
    let options = store_options().comment("ok").limits(Limits {
        max_metadata_bytes: 50,
        ..Limits::default()
    });
    let mut encoder = ZipArchiveEncoder::new(options.clone())?;
    let mut bytes = Vec::new();
    encoder.add_directory("a", &EntryOptions::default(), &mut bytes)?;
    assert!(matches!(
        encoder.add_directory("b", &EntryOptions::default(), &mut bytes),
        Err(ZipStreamError::LimitExceeded {
            limit: "max_metadata_bytes",
            max: 50
        })
    ));
    assert!(matches!(
        encoder.finish(&mut bytes),
        Err(ZipStreamError::AlreadyFinished)
    ));
    assert!(matches!(
        predict_archive_size(
            &options,
            &[PredictedEntry {
                name: "x",
                size: u64::from(u32::MAX),
                options: EntryOptions::default(),
                directory: false,
            }]
        ),
        Err(ZipStreamError::LimitExceeded {
            limit: "max_metadata_bytes",
            max: 50
        })
    ));
    Ok(())
}
