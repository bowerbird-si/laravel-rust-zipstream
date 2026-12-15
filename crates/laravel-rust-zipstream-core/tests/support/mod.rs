use std::{io::Write, process::Command};

use flate2::{Decompress, FlushDecompress, Status};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

pub fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    let (a, b) = (u16_at(bytes, offset), u16_at(bytes, offset + 2));
    u32::from(a) | (u32::from(b) << 16)
}

pub fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    let (a, b) = (u32_at(bytes, offset), u32_at(bytes, offset + 4));
    u64::from(a) | (u64::from(b) << 32)
}

fn extra_fields(mut extra: &[u8]) -> Vec<(u16, &[u8])> {
    let mut fields = Vec::new();
    while !extra.is_empty() {
        let end = 4 + usize::from(u16_at(extra, 2));
        fields.push((u16_at(extra, 0), &extra[4..end]));
        extra = &extra[end..];
    }
    fields
}

fn expanded_fields(fields: [u32; 3], extra: &[(u16, &[u8])]) -> [u64; 3] {
    let mut expanded = fields.map(u64::from);
    if let Some((_, values)) = extra.iter().find(|(tag, _)| *tag == 1) {
        let mut start = 0;
        for (raw, value) in fields.into_iter().zip(&mut expanded) {
            if raw == u32::MAX {
                *value = u64_at(values, start);
                start += 8;
            }
        }
        assert_eq!(start, values.len());
    }
    expanded
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

fn extract(method: u16, payload: &[u8], size: u64) -> Vec<u8> {
    if method == 0 {
        assert_eq!(payload.len() as u64, size);
        return payload.to_vec();
    }

    assert_eq!(method, 8);
    let mut decoder = Decompress::new(false);
    let mut extracted = vec![0; size as usize + 1];
    let status = decoder.decompress(payload, &mut extracted, FlushDecompress::Finish);
    assert!(matches!(status, Ok(Status::StreamEnd)), "{status:?}");
    assert_eq!(decoder.total_in(), payload.len() as u64);
    assert_eq!(decoder.total_out(), size);
    extracted.truncate(size as usize);
    extracted
}

fn inspect_entry(bytes: &[u8], pos: usize, cd_start: usize) -> (Value, usize, usize, usize) {
    assert_eq!(u32_at(bytes, pos), 0x0201_4b50);
    let version = u16_at(bytes, pos + 6);
    let flags = u16_at(bytes, pos + 8);
    let method = u16_at(bytes, pos + 10);
    let crc = u32_at(bytes, pos + 16);
    let name_end = pos + 46 + usize::from(u16_at(bytes, pos + 28));
    let extra_end = name_end + usize::from(u16_at(bytes, pos + 30));
    let comment_end = extra_end + usize::from(u16_at(bytes, pos + 32));
    let name = text(&bytes[pos + 46..name_end]);
    let extra = extra_fields(&bytes[name_end..extra_end]);
    let [size, compressed, offset] = expanded_fields(
        [
            u32_at(bytes, pos + 24),
            u32_at(bytes, pos + 20),
            u32_at(bytes, pos + 42),
        ],
        &extra,
    );

    let start = offset as usize;
    assert_eq!(u32_at(bytes, start), 0x0403_4b50);
    assert_eq!(u16_at(bytes, start + 4), version);
    assert_eq!(u16_at(bytes, start + 6), flags);
    assert_eq!(u16_at(bytes, start + 8), method);
    assert_eq!(u16_at(bytes, start + 10), u16_at(bytes, pos + 12));
    assert_eq!(u16_at(bytes, start + 12), u16_at(bytes, pos + 14));
    let local_name_end = start + 30 + usize::from(u16_at(bytes, start + 26));
    let data_start = local_name_end + usize::from(u16_at(bytes, start + 28));
    let local_name = text(&bytes[start + 30..local_name_end]);
    assert_eq!(local_name, name);
    let local_extra = extra_fields(&bytes[local_name_end..data_start]);

    let data_end = data_start + compressed as usize;
    let payload = extract(method, &bytes[data_start..data_end], size);
    assert_eq!(crc32fast::hash(&payload), crc);

    let zero = flags & 8 != 0;
    let mut entry_end = data_end;
    let descriptor = if zero {
        assert_eq!(u32_at(bytes, data_end), 0x0807_4b50);
        let zip64 = version == 45;
        let (descriptor_compressed, descriptor_size) = if zip64 {
            entry_end += 24;
            (u64_at(bytes, data_end + 8), u64_at(bytes, data_end + 16))
        } else {
            entry_end += 16;
            (
                u64::from(u32_at(bytes, data_end + 8)),
                u64::from(u32_at(bytes, data_end + 12)),
            )
        };
        let descriptor_crc = u32_at(bytes, data_end + 4);
        assert_eq!(
            (descriptor_crc, descriptor_compressed, descriptor_size),
            (crc, compressed, size)
        );
        json!({
            "zip64": zip64, "crc32": format!("{descriptor_crc:08x}"),
            "compressed_size": descriptor_compressed, "uncompressed_size": descriptor_size,
        })
    } else {
        assert_eq!(u32_at(bytes, start + 14), crc);
        // The local ZIP64 extra can also contain the offset. In the small conformance
        // archives all local size values fit in their ordinary fields.
        if compressed < u64::from(u32::MAX) {
            assert_eq!(u64::from(u32_at(bytes, start + 18)), compressed);
        }
        if size < u64::from(u32::MAX) {
            assert_eq!(u64::from(u32_at(bytes, start + 22)), size);
        }
        Value::Null
    };
    assert!(entry_end <= cd_start);
    let entry = json!({
        "name": name, "lfh_name": local_name, "comment": text(&bytes[extra_end..comment_end]),
        "is_directory": name.ends_with('/'),
        "version_made_by": u16_at(bytes, pos + 4), "version_needed": version,
        "lfh_version_needed": u16_at(bytes, start + 4),
        "flags": flags, "has_zero_header": zero, "has_efs": flags & 2048 != 0,
        "compression_method": method, "crc32": format!("{crc:08x}"),
        "compressed_size": compressed, "uncompressed_size": size,
        "lfh_crc32": format!("{:08x}", u32_at(bytes, start + 14)),
        "lfh_compressed_size": u32_at(bytes, start + 18),
        "lfh_uncompressed_size": u32_at(bytes, start + 22),
        "external_attributes": u32_at(bytes, pos + 38),
        "lfh_extra_tags": local_extra.iter().map(|(tag, _)| *tag).collect::<Vec<_>>(),
        "cd_extra_tags": extra.iter().map(|(tag, _)| *tag).collect::<Vec<_>>(),
        "data_descriptor": descriptor,
        "extracted_size": payload.len(),
        "extracted_sha256": hex(&Sha256::digest(&payload)),
        "dos_time": u16_at(bytes, pos + 12), "dos_date": u16_at(bytes, pos + 14),
    });
    (entry, comment_end, start, entry_end)
}

pub fn inspect(bytes: &[u8]) -> Value {
    let eocd = (0..=bytes.len() - 22).rev().find(|&at| {
        u32_at(bytes, at) == 0x0605_4b50 && at + 22 + usize::from(u16_at(bytes, at + 20)) == bytes.len()
    });
    let Some(eocd) = eocd else { panic!("no EOCD") };
    let locator = eocd
        .checked_sub(20)
        .filter(|&at| u32_at(bytes, at) == 0x0706_4b50);
    let (count, cd_size, cd_start, cd_end) = if let Some(locator) = locator {
        let end = u64_at(bytes, locator + 8) as usize;
        assert_eq!(u32_at(bytes, end), 0x0606_4b50);
        assert_eq!(end + 12 + u64_at(bytes, end + 4) as usize, locator);
        (
            u64_at(bytes, end + 32),
            u64_at(bytes, end + 40),
            u64_at(bytes, end + 48),
            end,
        )
    } else {
        (
            u64::from(u16_at(bytes, eocd + 10)),
            u64::from(u32_at(bytes, eocd + 12)),
            u64::from(u32_at(bytes, eocd + 16)),
            eocd,
        )
    };

    let cd_start = cd_start as usize;
    let mut cd_pos = cd_start;
    let mut local_pos = 0;
    let mut entries = Vec::new();
    for _ in 0..count {
        let (entry, next, local_start, local_end) = inspect_entry(bytes, cd_pos, cd_start);
        assert_eq!(local_start, local_pos);
        local_pos = local_end;
        cd_pos = next;
        entries.push(entry);
    }
    assert_eq!(cd_pos, cd_end);
    assert_eq!(local_pos, cd_start);
    assert_eq!(cd_pos - cd_start, cd_size as usize);
    json!({
        "entry_count": count, "archive_comment": text(&bytes[eocd + 22..]),
        "has_zip64_eocd": locator.is_some(), "has_zip64_locator": locator.is_some(),
        "entries": entries, "total_bytes": bytes.len(),
    })
}

pub fn check_unzip(bytes: &[u8], empty: bool, utf8_names: bool) -> std::io::Result<()> {
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(bytes)?;
    let mut unzip = Command::new("unzip");
    unzip.arg("-t");
    if utf8_names {
        // Info-ZIP 6.0 interprets EFS differently in the local and central records.
        // Test the payload here and compare both UTF-8 filenames in the inspector.
        unzip.arg("-UU");
    }
    match unzip.arg(file.path()).output() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => {
            let result = result?;
            let stdout = text(&result.stdout);
            // Info-ZIP issues a warning for a valid archive containing no files.
            assert!(
                result.status.success()
                    || (empty && result.status.code() == Some(1) && stdout.contains("zipfile is empty")),
                "{stdout} {}",
                text(&result.stderr),
            );
            Ok(())
        }
    }
}
