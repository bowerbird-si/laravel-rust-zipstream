//! Laravel for Rust adapter for PHP's `stechstudio/laravel-zipstream`.
//!
//! ```no_run
//! # async fn example() -> Result<(), laravel_rust_zipstream::ZipStreamAdapterError> {
//! use laravel_rust_zipstream::Zip;
//! Zip::create(Some("reports"))
//!     .add_raw("Quarterly report", "report.txt")?
//!     .save_to(".")
//!     .await?;
//! # Ok(())
//! # }
//! ```
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod builder;
mod config;
mod error;
mod events;
mod output;
mod provider;
mod remote;
mod sources;

pub use builder::{Zip, ZipBuilder};
pub use config::{ConfigError, ZipStreamConfig};
pub use error::ZipStreamAdapterError;
pub use events::{ZipSizePredictionFailed, ZipStreamed, ZipStreaming};
pub use laravel_rust_zipstream_core::*;
pub use provider::ZipStreamServiceProvider;
pub use remote::{RemoteFetchPolicy, is_public_ip, validate_remote_url};
pub use sources::{
    DiskSource, LocalSource, RawSource, RemoteSource, SourceFuture, SourceMatcher, SourceStream, ZipFactory,
    ZipFile, ZipSource,
};

/// Returns the Rust package version.
pub const fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
