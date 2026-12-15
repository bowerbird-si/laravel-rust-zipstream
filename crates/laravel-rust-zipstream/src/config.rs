use std::{path::PathBuf, time::Duration};

use laravel::{
    config::{Env, Section},
    time::ExactDuration,
};

use crate::{
    ArchiveOptions, CompressionMethod, ConflictStrategy, Limits, RemoteFetchPolicy, ZipArchiveEncoder,
};

/// Invalid settings for PHP's `config/zipstream.php`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("{0}")]
pub struct ConfigError(String);

/// Application settings corresponding to PHP's `config/zipstream.php`.
///
/// ```
/// use laravel_rust_zipstream::ZipStreamConfig;
/// assert!(ZipStreamConfig::default().predict_size);
/// ```
#[derive(Debug, Clone, Section)]
#[non_exhaustive]
pub struct ZipStreamConfig {
    /// PHP's `predict_size` flag.
    #[env(with = read_predict_size, default = true)]
    pub predict_size: bool,
    /// PHP's `ascii_filenames` flag.
    #[env(with = read_ascii_filenames, default = true)]
    pub ascii_filenames: bool,
    /// PHP's `case_insensitive_conflicts` flag.
    #[env(with = read_case_insensitive_conflicts, default = true)]
    pub case_insensitive_conflicts: bool,
    /// PHP's `enableZip64` option.
    #[env(with = read_enable_zip64, default = true)]
    pub enable_zip64: bool,
    /// PHP's `defaultEnableZeroHeader` option.
    #[env(with = read_enable_zero_header, default = true)]
    pub enable_zero_header: bool,
    /// Enables PHP's `HttpFile` sources. Defaults to false.
    #[env(with = read_allow_remote_files, default = false)]
    pub allow_remote_files: bool,
    /// Allows cleartext HTTP for PHP's `HttpFile` sources. Defaults to false.
    #[env(with = read_allow_insecure_http_remote_files, default = false)]
    pub allow_insecure_http_remote_files: bool,

    /// PHP's `compression_method` option.
    #[env(with = read_compression_method, default = CompressionMethod::Store)]
    pub compression_method: CompressionMethod,
    /// PHP's `defaultDeflateLevel` option.
    #[env("ZIPSTREAM_DEFLATE_LEVEL", default = 6)]
    pub deflate_level: u32,
    /// PHP's `conflict_strategy` option.
    #[env(with = read_conflict_strategy, default = ConflictStrategy::Skip)]
    pub conflict_strategy: ConflictStrategy,
    /// Comma-separated hostname and domain suffix allowlist for PHP's `HttpFile`.
    #[env(with = read_allowed_hosts)]
    pub allowed_remote_hosts: Vec<String>,
    /// Allowed directories for PHP's `LocalFile` and local outputs.
    #[env(with = read_allowed_roots)]
    pub allowed_roots: Vec<PathBuf>,
    /// Maximum queued entries, including directories.
    #[env("ZIPSTREAM_MAX_ENTRIES", default = 100_000)]
    pub max_entries: usize,
    /// Maximum combined central directory record and archive comment bytes.
    #[env("ZIPSTREAM_MAX_METADATA_BYTES", default = 16_777_216)]
    pub max_metadata_bytes: usize,
    /// Maximum uncompressed bytes per entry.
    #[env("ZIPSTREAM_MAX_ENTRY_SIZE")]
    pub max_entry_size: Option<u64>,
    /// Maximum aggregate uncompressed bytes.
    #[env("ZIPSTREAM_MAX_TOTAL_SIZE")]
    pub max_total_size: Option<u64>,
    /// Buffer size for reads and ZIP encoding.
    #[env("ZIPSTREAM_CHUNK_SIZE", default = 65_536)]
    pub chunk_size: usize,
    /// Time limit in seconds for DNS and connection setup for PHP's `HttpFile`.
    #[env("ZIPSTREAM_REMOTE_CONNECT_TIMEOUT", seconds, default = 5)]
    pub remote_connect_timeout: ExactDuration,
    /// Time limit in seconds for an idle read from PHP's `HttpFile`.
    #[env("ZIPSTREAM_REMOTE_READ_TIMEOUT", seconds, default = 30)]
    pub remote_read_timeout: ExactDuration,
    /// Redirect limit for PHP's `HttpFile`.
    #[env("ZIPSTREAM_REMOTE_MAX_REDIRECTS", default = 5)]
    pub remote_max_redirects: usize,
    #[env(with = invalid_env)]
    invalid_env: Option<&'static str>,
}

impl ZipStreamConfig {
    /// Validates the PHP-equivalent configuration and adapter limits.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if let Some(name) = self.invalid_env {
            return Err(ConfigError(format!("invalid {name}")));
        }
        if Duration::from(self.remote_connect_timeout).is_zero()
            || Duration::from(self.remote_read_timeout).is_zero()
        {
            return Err(ConfigError("remote timeouts must be positive".into()));
        }
        ZipArchiveEncoder::new(self.to_archive_options())
            .map(|_| ())
            .map_err(|error| ConfigError(error.to_string()))
    }

    /// Converts PHP-style configuration to core `ZipStream` options.
    pub fn to_archive_options(&self) -> ArchiveOptions {
        ArchiveOptions::default()
            .default_compression_method(self.compression_method)
            .default_deflate_level(self.deflate_level)
            .enable_zip64(self.enable_zip64)
            .default_enable_zero_header(self.enable_zero_header)
            .ascii_filenames(self.ascii_filenames)
            .limits(Limits {
                max_entries: self.max_entries,
                max_metadata_bytes: self.max_metadata_bytes,
                max_entry_size: self.max_entry_size,
                max_total_size: self.max_total_size,
                chunk_size: self.chunk_size,
                ..Limits::default()
            })
    }

    /// Converts the configuration to the policy for PHP's `HttpFile`.
    pub fn to_remote_policy(&self) -> RemoteFetchPolicy {
        RemoteFetchPolicy::default()
            .enabled(self.allow_remote_files)
            .allow_http(self.allow_insecure_http_remote_files)
            .allowed_hosts(self.allowed_remote_hosts.clone())
            .connect_timeout(self.remote_connect_timeout.into())
            .read_timeout(self.remote_read_timeout.into())
            .max_redirects(self.remote_max_redirects)
            .max_response_bytes(self.max_entry_size)
    }
}

fn read_bool(env: &Env, key: &str) -> Option<bool> {
    let value: String = env.get(key)?;
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" | "" => Some(false),
        _ => None,
    }
}

fn read_predict_size(env: &Env) -> Option<bool> {
    read_bool(env, "ZIPSTREAM_PREDICT_SIZE")
}

fn read_ascii_filenames(env: &Env) -> Option<bool> {
    read_bool(env, "ZIPSTREAM_ASCII_FILENAMES")
}

fn read_case_insensitive_conflicts(env: &Env) -> Option<bool> {
    read_bool(env, "ZIPSTREAM_CASE_INSENSITIVE_CONFLICTS")
}

fn read_enable_zip64(env: &Env) -> Option<bool> {
    read_bool(env, "ZIPSTREAM_ENABLE_ZIP64")
}

fn read_enable_zero_header(env: &Env) -> Option<bool> {
    read_bool(env, "ZIPSTREAM_ENABLE_ZERO_HEADER")
}

fn read_allow_remote_files(env: &Env) -> Option<bool> {
    read_bool(env, "ZIPSTREAM_ALLOW_REMOTE_FILES")
}

fn read_allow_insecure_http_remote_files(env: &Env) -> Option<bool> {
    read_bool(env, "ZIPSTREAM_ALLOW_INSECURE_HTTP")
}

fn read_compression_method(env: &Env) -> Option<CompressionMethod> {
    let value: String = env.get("ZIPSTREAM_COMPRESSION_METHOD")?;
    match value.trim().to_ascii_lowercase().as_str() {
        "store" => Some(CompressionMethod::Store),
        "deflate" => Some(CompressionMethod::Deflate),
        _ => None,
    }
}

fn read_conflict_strategy(env: &Env) -> Option<ConflictStrategy> {
    let value: String = env.get("ZIPSTREAM_CONFLICT_STRATEGY")?;
    match value.trim().to_ascii_lowercase().as_str() {
        "skip" => Some(ConflictStrategy::Skip),
        "replace" => Some(ConflictStrategy::Replace),
        "rename" => Some(ConflictStrategy::Rename),
        _ => None,
    }
}

fn read_list(env: &Env, key: &str) -> Vec<String> {
    let value: String = env.get(key).unwrap_or_default();
    value
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect()
}

fn read_allowed_hosts(env: &Env) -> Option<Vec<String>> {
    Some(read_list(env, "ZIPSTREAM_ALLOWED_REMOTE_HOSTS"))
}

fn read_allowed_roots(env: &Env) -> Option<Vec<PathBuf>> {
    Some(
        read_list(env, "ZIPSTREAM_ALLOWED_ROOTS")
            .into_iter()
            .map(PathBuf::from)
            .collect(),
    )
}

fn invalid_env(env: &Env) -> Option<&'static str> {
    let checks = [
        ("ZIPSTREAM_PREDICT_SIZE", read_predict_size(env).is_some()),
        ("ZIPSTREAM_ASCII_FILENAMES", read_ascii_filenames(env).is_some()),
        (
            "ZIPSTREAM_CASE_INSENSITIVE_CONFLICTS",
            read_case_insensitive_conflicts(env).is_some(),
        ),
        ("ZIPSTREAM_ENABLE_ZIP64", read_enable_zip64(env).is_some()),
        (
            "ZIPSTREAM_ENABLE_ZERO_HEADER",
            read_enable_zero_header(env).is_some(),
        ),
        (
            "ZIPSTREAM_ALLOW_REMOTE_FILES",
            read_allow_remote_files(env).is_some(),
        ),
        (
            "ZIPSTREAM_ALLOW_INSECURE_HTTP",
            read_allow_insecure_http_remote_files(env).is_some(),
        ),
        (
            "ZIPSTREAM_COMPRESSION_METHOD",
            read_compression_method(env).is_some(),
        ),
        (
            "ZIPSTREAM_CONFLICT_STRATEGY",
            read_conflict_strategy(env).is_some(),
        ),
        (
            "ZIPSTREAM_DEFLATE_LEVEL",
            env.get::<u32>("ZIPSTREAM_DEFLATE_LEVEL").is_some(),
        ),
        (
            "ZIPSTREAM_MAX_ENTRIES",
            env.get::<usize>("ZIPSTREAM_MAX_ENTRIES").is_some(),
        ),
        (
            "ZIPSTREAM_MAX_METADATA_BYTES",
            env.get::<usize>("ZIPSTREAM_MAX_METADATA_BYTES").is_some(),
        ),
        (
            "ZIPSTREAM_CHUNK_SIZE",
            env.get::<usize>("ZIPSTREAM_CHUNK_SIZE").is_some(),
        ),
        (
            "ZIPSTREAM_REMOTE_MAX_REDIRECTS",
            env.get::<usize>("ZIPSTREAM_REMOTE_MAX_REDIRECTS").is_some(),
        ),
        (
            "ZIPSTREAM_MAX_ENTRY_SIZE",
            env.get::<u64>("ZIPSTREAM_MAX_ENTRY_SIZE").is_some(),
        ),
        (
            "ZIPSTREAM_MAX_TOTAL_SIZE",
            env.get::<u64>("ZIPSTREAM_MAX_TOTAL_SIZE").is_some(),
        ),
        (
            "ZIPSTREAM_REMOTE_CONNECT_TIMEOUT",
            env.get::<u64>("ZIPSTREAM_REMOTE_CONNECT_TIMEOUT").is_some(),
        ),
        (
            "ZIPSTREAM_REMOTE_READ_TIMEOUT",
            env.get::<u64>("ZIPSTREAM_REMOTE_READ_TIMEOUT").is_some(),
        ),
    ];
    checks
        .into_iter()
        .find_map(|(name, valid)| (!valid && env.get::<String>(name).is_some()).then_some(name))
}
