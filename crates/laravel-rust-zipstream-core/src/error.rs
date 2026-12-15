use thiserror::Error;

/// An archive, source, or configuration error corresponding to PHP's `ZipStream\Exception`.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ZipStreamError {
    /// An entry name is unsafe or cannot fit in a ZIP header.
    #[error("invalid ZIP entry name: {reason}")]
    InvalidEntryName {
        /// The rule the name violated.
        reason: &'static str,
    },
    /// A ZIP or HTTP option is invalid.
    #[error("invalid {field}: {reason}")]
    InvalidOption {
        /// The option name.
        field: &'static str,
        /// The rule the option violated.
        reason: &'static str,
    },
    /// PHP's `DosTimeOverflowException`.
    #[error("timestamp is outside the DOS date range")]
    DosTimeOverflow {
        /// UTC seconds from the Unix epoch.
        unix_timestamp: i64,
    },
    /// PHP's `FileNotFoundException`.
    #[error("ZIP source file was not found")]
    FileNotFound,
    /// PHP's `FileNotReadableException`.
    #[error("ZIP source file could not be opened")]
    FileNotReadable,
    /// The local source is not a regular file.
    #[error("ZIP source is not a regular file")]
    NotRegularFile,
    /// PHP's `FileSizeIncorrectException`.
    #[error("expected {expected} bytes but read {actual}")]
    FileSizeIncorrect {
        /// Required byte count.
        expected: u64,
        /// Observed byte count.
        actual: u64,
    },
    /// PHP's `OverflowException`.
    #[error("ZIP field overflow: {context}")]
    Overflow {
        /// The field or calculation that overflowed.
        context: &'static str,
    },
    /// PHP's `SimulationFileUnknownException`.
    #[error("entry size cannot be predicted without reading its source")]
    SimulationFileUnknown,
    /// PHP's `SimulationNotFinishedException`.
    #[error("a finished simulation is required for replay")]
    SimulationNotFinished,
    /// The archive is finished or an operation left it unusable.
    #[error("ZIP archive is closed")]
    AlreadyFinished,
    /// An entry must be finished before beginning another or closing the archive.
    #[error("ZIP entry is still in progress")]
    EntryInProgress,
    /// An application safety limit was exceeded.
    #[error("ZIP limit {limit} exceeded (maximum {max})")]
    LimitExceeded {
        /// The name of the limit.
        limit: &'static str,
        /// The configured maximum.
        max: u64,
    },
    /// Underlying I/O error. Display omits the underlying message.
    #[error("ZIP input/output operation failed")]
    Io(#[from] std::io::Error),
}

pub(crate) fn invalid(field: &'static str, reason: &'static str) -> ZipStreamError {
    ZipStreamError::InvalidOption { field, reason }
}

pub(crate) fn add(a: u64, b: u64, context: &'static str) -> Result<u64, ZipStreamError> {
    a.checked_add(b).ok_or(ZipStreamError::Overflow { context })
}
