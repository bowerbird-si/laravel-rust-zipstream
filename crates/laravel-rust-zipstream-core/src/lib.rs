//! Framework-free ZIP and ZIP64 creation, corresponding to PHP's `ZipStream\ZipStream`.
//!
//! ```
//! use laravel_rust_zipstream_core::{ArchiveOptions, EntryOptions, ZipStream};
//!
//! let mut zip = ZipStream::new(Vec::new(), ArchiveOptions::default())?;
//! zip.add_file("hello.txt", b"Hello", EntryOptions::default())?;
//! let size = zip.finish()?;
//! assert_eq!(size, zip.into_inner().len() as u64);
//! # Ok::<(), laravel_rust_zipstream_core::ZipStreamError>(())
//! ```
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod config;
mod conflict;
mod encoder;
mod error;
mod format;
mod headers;
mod path;
mod time;
mod writer;

pub use config::{
    ArchiveOptions, CompressionMethod, ConflictStrategy, EntryOptions, Limits, MAX_CHUNK_SIZE,
    MIN_CHUNK_SIZE, OperationMode, validate_chunk_size,
};
pub use conflict::{EntryNameRegistry, NameRegistration};
pub use encoder::{PrecalculatedMeta, PredictedEntry, ZipArchiveEncoder, predict_archive_size};
pub use error::ZipStreamError;
pub use headers::{HttpHeaderOptions, build_http_headers};
pub use path::{sanitize_directory_name, sanitize_entry_name};
pub use time::{DosDateTime, ZipTimestamp};
pub use writer::ZipStream;
