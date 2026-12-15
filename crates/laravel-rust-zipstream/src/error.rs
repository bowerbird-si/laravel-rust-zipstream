use crate::ZipStreamError;

/// An archive or source failure in PHP's `STS\ZipStream` builder.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ZipStreamAdapterError {
    /// An error from the underlying PHP-equivalent ZIP encoder.
    #[error(transparent)]
    Core(#[from] ZipStreamError),
    /// Invalid settings from PHP's `config/zipstream.php` or the adapter.
    #[error("invalid zipstream configuration: {0}")]
    Config(String),
    /// PHP's `FilenameMissingException`.
    #[error("a ZIP entry name is required for this source")]
    FilenameMissing,
    /// PHP's `HttpFile` requires explicit opt-in in this adapter.
    #[error("remote ZIP sources are disabled")]
    RemoteFetchingDisabled,
    /// PHP's `HttpFile` URL or resolved address violates the remote policy.
    #[error("remote ZIP source blocked: {reason}")]
    SsrfBlocked {
        /// The policy check that failed.
        reason: &'static str,
    },
    /// PHP's `HttpFile` exceeded the configured redirect limit.
    #[error("remote ZIP source exceeded the redirect limit ({max})")]
    TooManyRedirects {
        /// Maximum allowed redirects.
        max: usize,
    },
    /// PHP's `HttpFile` received an unsuccessful HTTP response.
    #[error("remote ZIP source returned HTTP {status}")]
    RemoteHttpStatus {
        /// HTTP status code.
        status: u16,
    },
    /// PHP's `HttpFile` could not fetch its source.
    #[error("remote ZIP fetch failed: {reason}")]
    RemoteFetchFailed {
        /// The stage of the fetch that failed.
        reason: &'static str,
    },
    /// PHP's `LocalFile` or local output is outside the configured roots.
    #[error("ZIP path is outside the allowed local roots")]
    PathOutsideAllowedRoots,
    /// PHP's `NotWritableException`.
    #[error("ZIP destination is not writable")]
    NotWritable,
    /// PHP's `UnsupportedSourceDiskException`.
    #[error("ZIP source disk is unavailable")]
    UnsupportedSourceDisk,
    /// A Laravel Storage operation failed.
    #[error("ZIP storage operation failed: {0}")]
    Storage(String),
    /// An input/output operation failed. Display omits the underlying message.
    #[error("ZIP input/output operation failed")]
    Io(#[from] std::io::Error),
}
