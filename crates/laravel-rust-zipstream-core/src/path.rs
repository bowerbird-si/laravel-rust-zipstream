use crate::ZipStreamError;

fn bad_character(ch: char) -> bool {
    ch.is_ascii_control() || matches!(ch, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
}

fn invalid_name(reason: &'static str) -> ZipStreamError {
    ZipStreamError::InvalidEntryName { reason }
}

/// Normalizes a relative file name, corresponding to PHP's `File::filterFilename` and
/// Laravel's `File::getZipPath`. Rejects traversal segments and unsafe characters.
///
/// ```
/// use laravel_rust_zipstream_core::sanitize_entry_name;
/// assert_eq!(sanitize_entry_name("//café//naïve.txt", true)?, "cafe/naive.txt");
/// # Ok::<(), laravel_rust_zipstream_core::ZipStreamError>(())
/// ```
pub fn sanitize_entry_name(raw: &str, ascii_filenames: bool) -> Result<String, ZipStreamError> {
    sanitize(raw, ascii_filenames, false)
}

/// Normalizes a directory name for PHP's `ZipStream::addDirectory` and appends one slash.
pub fn sanitize_directory_name(raw: &str, ascii_filenames: bool) -> Result<String, ZipStreamError> {
    sanitize(raw, ascii_filenames, true)
}

fn sanitize(raw: &str, ascii: bool, directory: bool) -> Result<String, ZipStreamError> {
    if raw.chars().any(bad_character) {
        return Err(invalid_name("contains a disallowed character"));
    }

    let mut name = String::new();
    for segment in raw.split('/').filter(|segment| !segment.is_empty()) {
        validate_segment(segment)?;
        if !name.is_empty() {
            name.push('/');
        }
        let start = name.len();
        if ascii {
            for ch in segment.chars() {
                if ch.is_ascii() {
                    name.push(ch);
                } else if let Some(replacement) = deunicode::deunicode_char(ch) {
                    name.extend(
                        replacement
                            .chars()
                            .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, ' ' | '_' | '.' | '-')),
                    );
                }
                check_len(name.len())?;
            }
            validate_segment(&name[start..])?;
        } else {
            check_len(start.saturating_add(segment.len()))?;
            name.push_str(segment);
        }
    }

    if name.is_empty() {
        return Err(invalid_name("empty path"));
    }
    if directory {
        name.push('/');
    }
    check_len(name.len())?;
    Ok(name)
}

fn validate_segment(segment: &str) -> Result<(), ZipStreamError> {
    if matches!(segment, "" | "." | "..") {
        return Err(invalid_name("empty or traversal segment"));
    }
    if segment.ends_with(['.', ' ']) {
        return Err(invalid_name("segment ends with a dot or space"));
    }
    let stem = segment.split('.').next().unwrap_or("").trim_end_matches(' ');
    let reserved = ["CON", "CONIN$", "CONOUT$", "PRN", "AUX", "NUL"]
        .iter()
        .any(|device| stem.eq_ignore_ascii_case(device));
    let numbered_device = {
        let mut chars = stem.chars();
        let last = chars.next_back();
        let prefix = chars.as_str();
        matches!(last, Some('1'..='9' | '\u{00b9}' | '\u{00b2}' | '\u{00b3}'))
            && (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
    };
    if reserved || numbered_device {
        return Err(invalid_name("reserved Windows device name"));
    }
    Ok(())
}

fn check_len(len: usize) -> Result<(), ZipStreamError> {
    if len > u16::MAX as usize {
        return Err(invalid_name("exceeds 65535 bytes"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_extended_windows_device_names() {
        for bad in [
            "CONIN$",
            "conout$.txt",
            "COM\u{00b9}.txt",
            "LPT\u{00b3}",
            "com\u{00b2}",
        ] {
            assert!(sanitize_entry_name(bad, false).is_err(), "{bad:?}");
            assert!(sanitize_entry_name(bad, true).is_err(), "{bad:?} (ascii)");
        }
    }
}
