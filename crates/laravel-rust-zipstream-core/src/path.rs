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
    let trimmed = segment.trim_end_matches(' ');
    if matches!(trimmed, "" | "." | "..") || segment.trim_end_matches([' ', '.']).is_empty() {
        return Err(invalid_name("empty or traversal segment"));
    }
    Ok(())
}

fn check_len(len: usize) -> Result<(), ZipStreamError> {
    if len > u16::MAX as usize {
        return Err(invalid_name("exceeds 65535 bytes"));
    }
    Ok(())
}
