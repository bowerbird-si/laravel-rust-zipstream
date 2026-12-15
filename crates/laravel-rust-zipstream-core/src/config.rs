use crate::{ZipStreamError, ZipTimestamp, error::invalid};

/// PHP's `ZipStream\CompressionMethod`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
#[repr(u16)]
pub enum CompressionMethod {
    /// PHP's `CompressionMethod::STORE`.
    Store = 0,
    /// PHP's `CompressionMethod::DEFLATE`, encoded as raw DEFLATE.
    Deflate = 8,
}

/// PHP's `ZipStream\OperationMode`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OperationMode {
    /// PHP's `OperationMode::NORMAL`, which emits archive bytes.
    #[default]
    Normal,
    /// PHP's `OperationMode::SIMULATE_STRICT`, which requires known sizes.
    SimulateStrict,
    /// PHP's `OperationMode::SIMULATE_LAX`, which may read sources to measure sizes.
    SimulateLax,
}

/// Conflict policy for the Laravel ZIP builder's `Queue::addItem`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConflictStrategy {
    /// Keep the first entry.
    #[default]
    Skip,
    /// Use the most recently queued entry.
    Replace,
    /// Use a numeric suffix to create a unique path.
    Rename,
}

/// Safety limits on archive construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// Maximum number of entries, including directories.
    pub max_entries: usize,
    /// Maximum uncompressed bytes per entry.
    pub max_entry_size: Option<u64>,
    /// Maximum aggregate uncompressed bytes.
    pub max_total_size: Option<u64>,
    /// Processing buffer size in bytes, in the range 4 KiB to 1 MiB.
    pub chunk_size: usize,
    /// Byte limit applied to each entry comment and the archive comment.
    pub max_comment_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_entries: 100_000,
            max_entry_size: None,
            max_total_size: None,
            chunk_size: 65_536,
            max_comment_bytes: 65_535,
        }
    }
}

/// PHP's `ZipStream::__construct` archive options.
///
/// ```
/// use laravel_rust_zipstream_core::{ArchiveOptions, CompressionMethod};
/// let options = ArchiveOptions::default().default_compression_method(CompressionMethod::Store);
/// assert!(options.enable_zip64);
/// ```
#[derive(Debug, Clone)]
pub struct ArchiveOptions {
    /// PHP's `operationMode`.
    pub operation_mode: OperationMode,
    /// PHP's `comment`.
    pub comment: String,
    /// PHP's `defaultCompressionMethod`.
    pub default_compression_method: CompressionMethod,
    /// PHP's `defaultDeflateLevel`, between 0 and 9.
    pub default_deflate_level: u32,
    /// PHP's `enableZip64`.
    pub enable_zip64: bool,
    /// PHP's `defaultEnableZeroHeader`.
    pub default_enable_zero_header: bool,
    /// Laravel ZIP builder's `ascii_filenames` option.
    pub ascii_filenames: bool,
    /// Safety limits for the archive.
    pub limits: Limits,
}

impl Default for ArchiveOptions {
    fn default() -> Self {
        Self {
            operation_mode: OperationMode::Normal,
            comment: String::new(),
            default_compression_method: CompressionMethod::Deflate,
            default_deflate_level: 6,
            enable_zip64: true,
            default_enable_zero_header: true,
            ascii_filenames: false,
            limits: Limits::default(),
        }
    }
}

/// PHP's `ZipStream::addFile` entry options.
///
/// ```
/// use laravel_rust_zipstream_core::EntryOptions;
/// let options = EntryOptions::default().exact_size(5);
/// assert_eq!(options.exact_size, Some(5));
/// ```
#[derive(Debug, Clone, Default)]
pub struct EntryOptions {
    /// PHP's `comment`.
    pub comment: String,
    /// PHP's `compressionMethod`.
    pub compression_method: Option<CompressionMethod>,
    /// PHP's `deflateLevel`, between 0 and 9.
    pub deflate_level: Option<u32>,
    /// PHP's `lastModificationDateTime`.
    pub last_modified: Option<ZipTimestamp>,
    /// PHP's `maxSize`, which truncates the source.
    pub max_size: Option<u64>,
    /// PHP's `exactSize`, which caps reads and requires that many bytes.
    pub exact_size: Option<u64>,
    /// PHP's `enableZeroHeader`.
    pub enable_zero_header: Option<bool>,
}

impl ArchiveOptions {
    /// Sets `operationMode`.
    pub fn operation_mode(mut self, value: OperationMode) -> Self {
        self.operation_mode = value;
        self
    }

    /// Sets `comment`.
    pub fn comment(mut self, value: impl Into<String>) -> Self {
        self.comment = value.into();
        self
    }

    /// Sets `defaultCompressionMethod`.
    pub fn default_compression_method(mut self, value: CompressionMethod) -> Self {
        self.default_compression_method = value;
        self
    }

    /// Sets `defaultDeflateLevel`.
    pub fn default_deflate_level(mut self, value: u32) -> Self {
        self.default_deflate_level = value;
        self
    }

    /// Sets `enableZip64`.
    pub fn enable_zip64(mut self, value: bool) -> Self {
        self.enable_zip64 = value;
        self
    }

    /// Sets `defaultEnableZeroHeader`.
    pub fn default_enable_zero_header(mut self, value: bool) -> Self {
        self.default_enable_zero_header = value;
        self
    }

    /// Sets `ascii_filenames`.
    pub fn ascii_filenames(mut self, value: bool) -> Self {
        self.ascii_filenames = value;
        self
    }

    /// Sets `archive safety limits`.
    pub fn limits(mut self, value: Limits) -> Self {
        self.limits = value;
        self
    }
}

impl EntryOptions {
    /// Sets `comment`.
    pub fn comment(mut self, value: impl Into<String>) -> Self {
        self.comment = value.into();
        self
    }

    /// Sets `compressionMethod`.
    pub fn compression_method(mut self, value: CompressionMethod) -> Self {
        self.compression_method = Some(value);
        self
    }

    /// Sets `deflateLevel`.
    pub fn deflate_level(mut self, value: u32) -> Self {
        self.deflate_level = Some(value);
        self
    }

    /// Sets `lastModificationDateTime`.
    pub fn last_modified(mut self, value: ZipTimestamp) -> Self {
        self.last_modified = Some(value);
        self
    }

    /// Sets `maxSize`.
    pub fn max_size(mut self, value: u64) -> Self {
        self.max_size = Some(value);
        self
    }

    /// Sets `exactSize`.
    pub fn exact_size(mut self, value: u64) -> Self {
        self.exact_size = Some(value);
        self
    }

    /// Sets `enableZeroHeader`.
    pub fn enable_zero_header(mut self, value: bool) -> Self {
        self.enable_zero_header = Some(value);
        self
    }
}

impl ArchiveOptions {
    pub(crate) fn validate(&self) -> Result<(), ZipStreamError> {
        if !(4096..=1_048_576).contains(&self.limits.chunk_size) {
            return Err(invalid("chunk_size", "must be between 4096 and 1048576 bytes"));
        }
        validate_level(self.default_deflate_level)?;
        self.validate_comment(&self.comment)
    }

    pub(crate) fn validate_comment(&self, comment: &str) -> Result<(), ZipStreamError> {
        let max = self.limits.max_comment_bytes.min(u16::MAX as usize);
        check_limit(comment.len() as u64, Some(max as u64), "max_comment_bytes")
    }
}

impl EntryOptions {
    pub(crate) fn read_cap(&self) -> u64 {
        self.max_size
            .unwrap_or(u64::MAX)
            .min(self.exact_size.unwrap_or(u64::MAX))
    }

    pub(crate) fn validate_exact(&self, size: u64) -> Result<(), ZipStreamError> {
        if let Some(expected) = self.exact_size
            && size != expected
        {
            return Err(ZipStreamError::FileSizeIncorrect {
                expected,
                actual: size,
            });
        }
        Ok(())
    }
}

pub(crate) fn validate_level(level: u32) -> Result<(), ZipStreamError> {
    if level > 9 {
        return Err(invalid("deflate_level", "must be between 0 and 9"));
    }
    Ok(())
}

pub(crate) fn check_limit(size: u64, max: Option<u64>, limit: &'static str) -> Result<(), ZipStreamError> {
    if let Some(max) = max
        && size > max
    {
        return Err(ZipStreamError::LimitExceeded { limit, max });
    }
    Ok(())
}
