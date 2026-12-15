#![no_main]
#![forbid(unsafe_code)]

use laravel_rust_zipstream_core::{sanitize_directory_name, sanitize_entry_name};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    let path = String::from_utf8_lossy(bytes);
    for ascii in [false, true] {
        let file = sanitize_entry_name(&path, ascii);
        let directory = sanitize_directory_name(&path, ascii);
        for (result, is_dir) in [(file, false), (directory, true)] {
            if let Ok(name) = result {
                assert!(!name.is_empty() && !name.starts_with('/'));
                assert_eq!(name.ends_with('/'), is_dir);
                assert!(name.len() <= usize::from(u16::MAX));
                assert!(!ascii || name.is_ascii());
                assert!(!name.chars().any(|ch| {
                    ch.is_ascii_control() || matches!(ch, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                }));
                for segment in name.trim_end_matches('/').split('/') {
                    assert!(!matches!(segment.trim_end_matches(' '), "" | "." | ".."));
                }
            }
        }
    }
});
