//! Rust port of stechstudio/laravel-zipstream: streaming ZIP and ZIP64 archive downloads.
//!
//! Upstream: <https://github.com/stechstudio/laravel-zipstream>
//!
//! ```
//! assert_eq!(laravel_rust_zipstream::version(), env!("CARGO_PKG_VERSION"));
//! ```
#![forbid(unsafe_code)]
#![deny(missing_docs)]

/// The version of this crate.
///
/// ```
/// assert!(!laravel_rust_zipstream::version().is_empty());
/// ```
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert_eq!(super::version(), env!("CARGO_PKG_VERSION"));
    }
}
