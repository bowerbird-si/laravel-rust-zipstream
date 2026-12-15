use crate::{ZipStreamError, error::invalid};

/// PHP's `ZipStream::sendHttpHeaders` options.
#[derive(Debug, Clone)]
pub struct HttpHeaderOptions {
    /// PHP's optional `outputName`.
    pub output_name: Option<String>,
    /// PHP's `contentDisposition`, defaulting to attachment.
    pub content_disposition: String,
    /// PHP's `contentType`, defaulting to application/x-zip.
    pub content_type: String,
    /// Predicted archive length, when available.
    pub content_length: Option<u64>,
    /// Whether to send PHP's public cache headers. Defaults to false.
    pub public_cache: bool,
}

impl Default for HttpHeaderOptions {
    fn default() -> Self {
        Self {
            output_name: None,
            content_disposition: "attachment".into(),
            content_type: "application/x-zip".into(),
            content_length: None,
            public_cache: false,
        }
    }
}

impl HttpHeaderOptions {
    /// Opts in to PHP's public download caching headers.
    ///
    /// ```
    /// use laravel_rust_zipstream_core::HttpHeaderOptions;
    /// assert!(HttpHeaderOptions::default().public_cache(true).public_cache);
    /// ```
    pub fn public_cache(mut self, enabled: bool) -> Self {
        self.public_cache = enabled;
        self
    }
}

/// Builds PHP's `ZipStream::sendHttpHeaders` response header pairs.
///
/// ```
/// use laravel_rust_zipstream_core::{HttpHeaderOptions, build_http_headers};
/// let headers = build_http_headers(&HttpHeaderOptions::default())?;
/// assert_eq!(headers[0].1, "application/x-zip");
/// # Ok::<(), laravel_rust_zipstream_core::ZipStreamError>(())
/// ```
pub fn build_http_headers(
    options: &HttpHeaderOptions,
) -> Result<Vec<(&'static str, String)>, ZipStreamError> {
    for (field, value) in [
        ("content_type", &options.content_type),
        ("content_disposition", &options.content_disposition),
    ] {
        if value.bytes().any(|byte| byte.is_ascii_control()) {
            return Err(invalid(field, "contains a control character"));
        }
    }
    let mut disposition = options.content_disposition.clone();
    if let Some(name) = &options.output_name {
        let safe: String = name
            .chars()
            .filter(|ch| !ch.is_ascii_control() && !matches!(ch, '"' | '\'' | '\\' | ';'))
            .collect();
        disposition.push_str("; filename*=UTF-8''");
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        for byte in safe.trim().bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                disposition.push(char::from(byte));
            } else {
                disposition.push('%');
                disposition.push(char::from(HEX[usize::from(byte >> 4)]));
                disposition.push(char::from(HEX[usize::from(byte & 0x0f)]));
            }
        }
    }
    let mut headers = vec![
        ("Content-Type", options.content_type.clone()),
        ("Content-Disposition", disposition),
    ];
    if options.public_cache {
        headers.push(("Pragma", "public".into()));
        headers.push(("Cache-Control", "public, must-revalidate".into()));
    } else {
        headers.push(("Cache-Control", "private, no-store".into()));
    }
    headers.push(("Content-Transfer-Encoding", "binary".into()));
    if let Some(length) = options.content_length {
        headers.push(("Content-Length", length.to_string()));
        headers.push(("X-Accel-Buffering", "no".into()));
    }
    Ok(headers)
}
