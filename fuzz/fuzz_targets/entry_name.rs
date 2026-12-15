#![no_main]
#![forbid(unsafe_code)]

use laravel_rust_zipstream_core::{
    ConflictStrategy, EntryNameRegistry, NameRegistration, sanitize_directory_name, sanitize_entry_name,
};
use libfuzzer_sys::fuzz_target;

fn assert_safe_name(name: &str, ascii: bool, is_dir: bool) {
    assert!(!name.is_empty() && !name.starts_with('/'));
    assert_eq!(name.ends_with('/'), is_dir);
    assert!(name.len() <= usize::from(u16::MAX));
    assert!(!ascii || name.is_ascii());
    assert!(
        !name.chars().any(|ch| {
            ch.is_ascii_control() || matches!(ch, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
    );
    for segment in name.trim_end_matches('/').split('/') {
        assert!(!matches!(segment, "" | "." | ".."));
        assert!(!segment.ends_with(['.', ' ']));
        let stem = segment
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        assert!(!matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL"));
        for number in '1'..='9' {
            assert_ne!(stem, format!("COM{number}"));
            assert_ne!(stem, format!("LPT{number}"));
        }
    }
}

fuzz_target!(|bytes: &[u8]| {
    let path = String::from_utf8_lossy(bytes);
    let paths = || std::iter::once(path.as_ref()).chain(path.split(['\n', '\0']).take(32));
    for ascii in [false, true] {
        let names: Vec<_> = paths()
            .flat_map(|candidate| {
                [
                    (sanitize_entry_name(candidate, ascii), false),
                    (sanitize_directory_name(candidate, ascii), true),
                ]
            })
            .filter_map(|(result, is_dir)| result.ok().map(|name| (name, is_dir)))
            .collect();

        for strategy in [
            ConflictStrategy::Skip,
            ConflictStrategy::Replace,
            ConflictStrategy::Rename,
        ] {
            for case_insensitive in [false, true] {
                let mut registry = EntryNameRegistry::new(strategy, case_insensitive);
                for (name, is_dir) in &names {
                    assert_safe_name(name, ascii, *is_dir);
                    for candidate in [name.clone(), name.to_ascii_uppercase(), name.clone()] {
                        match registry.register(&candidate) {
                            Ok(
                                NameRegistration::Insert { name, .. }
                                | NameRegistration::Replace { name, .. },
                            ) => {
                                assert_safe_name(&name, ascii, *is_dir);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
});
