/// PHP's `ZipStreaming` event, dispatched before the archive emits bytes.
#[derive(Debug, Clone, laravel::event::Event)]
pub struct ZipStreaming {
    /// PHP's `Builder::getOutputName()`.
    pub output_name: String,
    /// Predicted archive length, when available.
    pub predicted_size: Option<u64>,
    /// Number of queued files and directories.
    pub entry_count: usize,
}

/// PHP's `ZipStreamed` event, dispatched after writing the archive.
#[derive(Debug, Clone, laravel::event::Event)]
pub struct ZipStreamed {
    /// PHP's `Builder::getOutputName()`.
    pub output_name: String,
    /// PHP's `Builder::getFinalSize()`.
    pub bytes_sent: u64,
    /// Number of written files and directories.
    pub entry_count: usize,
}

/// PHP's `ZipSizePredictionFailed` event, dispatched when simulation fails.
#[derive(Debug, Clone, laravel::event::Event)]
pub struct ZipSizePredictionFailed {
    /// PHP's `Builder::getOutputName()`.
    pub output_name: String,
    /// Sanitized error message.
    pub reason: String,
}
