use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};

use bytes::Bytes;
use futures_util::{Stream, StreamExt, stream};
use laravel::{context::Context, storage::Disk};
use laravel_rust_zipstream_core::validate_chunk_size;
use md5::{Digest, Md5};
use tokio::{fs::File, io::AsyncReadExt};

use crate::{
    CompressionMethod, EntryOptions, RemoteFetchPolicy, ZipStreamAdapterError as Error, ZipStreamConfig,
    ZipStreamError, ZipTimestamp,
    remote::{head_content_length, open_remote_stream},
    validate_remote_url,
};

/// An asynchronous byte stream corresponding to PHP's `FileContract::getFileStream()`.
pub type SourceStream = Pin<Box<dyn Stream<Item = Result<Bytes, Error>> + Send>>;

/// A PHP `FileContract` operation waiting on asynchronous I/O.
pub type SourceFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>;

/// PHP's `FileContract` for opening a source stream and optionally predicting its size.
pub trait ZipSource: Send + Sync {
    /// Returns PHP's `File::getSource()` identifier for fingerprinting.
    fn source_id(&self) -> &str;

    /// Returns the filename derived from PHP's `File::getSource()`.
    fn default_zip_path(&self) -> Result<String, Error>;

    /// Indicates whether PHP's `File::calculateFilesize()` can run without reading the stream.
    fn can_predict_size(&self) -> bool;

    /// Computes the size like PHP's `File::calculateFilesize()`.
    fn calculate_size(&self) -> SourceFuture<'_, Option<u64>>;

    /// Opens PHP's `File::getFileStream()` with the requested chunk size and optional byte limit.
    fn open_stream(&self, chunk_size: usize, max_bytes: Option<u64>) -> SourceFuture<'_, SourceStream>;

    /// Provides PHP's original `File::getSource()` bytes for binary fingerprints.
    fn fingerprint_source(&self) -> &[u8] {
        self.source_id().as_bytes()
    }

    /// Returns the synchronous size used by PHP's `File::getFingerprint()`, when available.
    fn fingerprint_size(&self) -> Result<Option<u64>, Error> {
        Ok(None)
    }

    /// Returns the number of payload bytes retained in memory by this source.
    fn retained_bytes(&self) -> u64 {
        0
    }
}

/// A queued entry corresponding to PHP's `Models\File`.
#[derive(Clone)]
pub struct ZipFile {
    source: Arc<dyn ZipSource>,
    zip_path: String,
    known_size: Option<u64>,
    pub(crate) options: EntryOptions,
}

impl ZipFile {
    /// Wraps a PHP-equivalent source and selects its ZIP path.
    pub fn new(source: Arc<dyn ZipSource>, zip_path: Option<String>) -> Result<Self, Error> {
        let zip_path = match zip_path {
            Some(path) if !path.is_empty() => path,
            _ => source.default_zip_path()?,
        };
        let known_size = source.fingerprint_size()?;
        Ok(Self {
            source,
            zip_path,
            known_size,
            options: EntryOptions::default(),
        })
    }

    /// Returns PHP's `File::getZipPath()`.
    pub fn zip_path(&self) -> &str {
        &self.zip_path
    }

    /// Sets PHP's `File::setZipPath()`. The builder normalizes it on insertion.
    pub fn set_zip_path(&mut self, path: impl Into<String>) -> &mut Self {
        self.zip_path = path.into();
        self
    }

    /// Returns the basename, corresponding to PHP's `File::getName()`.
    pub fn name(&self) -> &str {
        self.zip_path.rsplit('/').next().unwrap_or(&self.zip_path)
    }

    /// Returns PHP's `File::getComment()`.
    pub fn comment(&self) -> &str {
        &self.options.comment
    }

    /// Sets PHP's `File::setComment()`.
    pub fn set_comment(&mut self, comment: impl Into<String>) -> &mut Self {
        self.options.comment = comment.into();
        self
    }

    /// Returns the known size, corresponding to PHP's `File::getFilesize()`.
    pub fn filesize(&self) -> Option<u64> {
        self.known_size
    }

    /// Sets the exact payload size, corresponding to PHP's `File::setFilesize()`.
    pub fn set_filesize(&mut self, size: impl Into<Option<u64>>) -> &mut Self {
        self.known_size = size.into();
        self
    }

    /// Reports whether PHP's `File::hasKnownFilesize()` is true.
    pub fn has_known_filesize(&self) -> bool {
        self.known_size.is_some()
    }

    /// Overrides PHP's per-file `compressionMethod`.
    pub fn set_compression_method(&mut self, method: CompressionMethod) -> &mut Self {
        self.options.compression_method = Some(method);
        self
    }

    /// Overrides PHP's per-file `deflateLevel`.
    pub fn set_deflate_level(&mut self, level: u32) -> &mut Self {
        self.options.deflate_level = Some(level);
        self
    }

    /// Sets PHP's per-file `lastModificationDateTime`.
    pub fn set_last_modified(&mut self, time: ZipTimestamp) -> &mut Self {
        self.options.last_modified = Some(time);
        self
    }

    /// Computes PHP's `File::getFingerprint()`.
    pub fn fingerprint(&self) -> String {
        self.fingerprint_with_size(self.known_size)
    }

    pub(crate) fn fingerprint_with_size(&self, size: Option<u64>) -> String {
        let mut hash = Md5::new();
        hash.update(self.source.fingerprint_source());
        hash.update(self.zip_path.as_bytes());
        if let Some(size) = size {
            hash.update(size.to_string());
        }
        hash.update(self.comment().as_bytes());
        hex::encode(hash.finalize())
    }

    pub(crate) fn source(&self) -> &dyn ZipSource {
        self.source.as_ref()
    }
}

/// In-memory data corresponding to PHP's `TempFile`.
pub struct RawSource(Bytes);

impl RawSource {
    /// Creates PHP's `TempFile` from an in-memory buffer.
    pub fn new(data: impl Into<Bytes>) -> Self {
        Self(data.into())
    }
}

impl ZipSource for RawSource {
    fn source_id(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or_default()
    }

    fn default_zip_path(&self) -> Result<String, Error> {
        Err(Error::FilenameMissing)
    }

    fn can_predict_size(&self) -> bool {
        true
    }

    fn calculate_size(&self) -> SourceFuture<'_, Option<u64>> {
        Box::pin(async { self.fingerprint_size() })
    }

    fn open_stream(&self, chunk_size: usize, max_bytes: Option<u64>) -> SourceFuture<'_, SourceStream> {
        Box::pin(async move {
            validate_chunk_size(chunk_size)?;
            check_source_size(self.0.len() as u64, max_bytes)?;
            let source: SourceStream = Box::pin(stream::unfold(self.0.clone(), move |mut data| async move {
                (!data.is_empty()).then(|| {
                    let chunk = data.split_to(data.len().min(chunk_size));
                    (Ok(chunk), data)
                })
            }));
            Ok(source)
        })
    }

    fn fingerprint_source(&self) -> &[u8] {
        &self.0
    }

    fn fingerprint_size(&self) -> Result<Option<u64>, Error> {
        Ok(Some(self.0.len() as u64))
    }

    fn retained_bytes(&self) -> u64 {
        self.0.len() as u64
    }
}

/// A regular local file corresponding to PHP's `LocalFile`.
#[derive(Clone)]
pub struct LocalSource {
    path: PathBuf,
    id: String,
    allowed_roots: Vec<PathBuf>,
}

impl LocalSource {
    /// Creates PHP's `LocalFile`. Each open validates the path against the allowed roots.
    pub fn new(path: impl Into<PathBuf>, allowed_roots: Vec<PathBuf>) -> Result<Self, Error> {
        let path = path.into();
        let id = path.to_string_lossy().into_owned();
        reject_network_or_device_path(&id)?;
        Ok(Self {
            path,
            id,
            allowed_roots,
        })
    }

    fn open(&self) -> Result<std::fs::File, Error> {
        let path = canonical_source(&self.path, &self.allowed_roots)?;
        if !std::fs::symlink_metadata(&path).map_err(read_error)?.is_file() {
            return Err(ZipStreamError::NotRegularFile.into());
        }
        let file = open_local(&path).map_err(read_error)?;
        if !file.metadata().map_err(read_error)?.is_file() {
            return Err(ZipStreamError::NotRegularFile.into());
        }
        Ok(file)
    }
}

impl ZipSource for LocalSource {
    fn source_id(&self) -> &str {
        &self.id
    }

    fn default_zip_path(&self) -> Result<String, Error> {
        basename(&self.path)
    }

    fn can_predict_size(&self) -> bool {
        true
    }

    fn calculate_size(&self) -> SourceFuture<'_, Option<u64>> {
        Box::pin(async move {
            let source = self.clone();
            tokio::task::spawn_blocking(move || source.fingerprint_size())
                .await
                .map_err(|_| ZipStreamError::FileNotReadable)?
        })
    }

    fn open_stream(&self, chunk_size: usize, max_bytes: Option<u64>) -> SourceFuture<'_, SourceStream> {
        Box::pin(async move {
            validate_chunk_size(chunk_size)?;
            let source = self.clone();
            let file = tokio::task::spawn_blocking(move || source.open())
                .await
                .map_err(|_| ZipStreamError::FileNotReadable)??;
            check_source_size(file.metadata().map_err(read_error)?.len(), max_bytes)?;
            Ok(file_stream(File::from_std(file), chunk_size, max_bytes))
        })
    }

    fn fingerprint_size(&self) -> Result<Option<u64>, Error> {
        Ok(Some(self.open()?.metadata().map_err(read_error)?.len()))
    }
}

fn read_error(error: std::io::Error) -> Error {
    if error.kind() == std::io::ErrorKind::NotFound {
        ZipStreamError::FileNotFound.into()
    } else {
        ZipStreamError::FileNotReadable.into()
    }
}

fn canonical_source(path: &Path, roots: &[PathBuf]) -> Result<PathBuf, Error> {
    reject_network_or_device_path(&path.to_string_lossy())?;
    let path = path.canonicalize().map_err(read_error)?;
    check_roots(&path, roots)?;
    Ok(path)
}

pub(crate) fn check_roots(canonical: &Path, roots: &[PathBuf]) -> Result<(), Error> {
    if roots.is_empty()
        || roots.iter().any(|root| {
            reject_network_or_device_path(&root.to_string_lossy()).is_ok()
                && root.canonicalize().is_ok_and(|root| canonical.starts_with(root))
        })
    {
        Ok(())
    } else {
        Err(Error::PathOutsideAllowedRoots)
    }
}

#[cfg(unix)]
fn open_local(path: &Path) -> std::io::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags, openat};

    let name = path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
    let dir = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let parent = open_directory(dir)?;
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    Ok(openat(&parent, name, flags, Mode::empty())?.into())
}

#[cfg(unix)]
pub(crate) fn open_directory(path: &Path) -> std::io::Result<rustix::fd::OwnedFd> {
    use rustix::fs::{Mode, OFlags, open, openat};

    // Walk the canonical path without following a symlink introduced after canonicalization.
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::DIRECTORY;
    let mut parent = open("/", flags, Mode::empty())?;
    for segment in path.iter().skip(1) {
        parent = openat(&parent, segment, flags, Mode::empty())?;
    }
    Ok(parent)
}

#[cfg(not(unix))]
fn open_local(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

pub(crate) fn file_stream(file: File, chunk_size: usize, max_bytes: Option<u64>) -> SourceStream {
    Box::pin(stream::try_unfold(
        (file, 0),
        move |(mut file, bytes_read)| async move {
            let mut chunk = vec![0; chunk_size];
            let count = file.read(&mut chunk).await?;
            let bytes_read = count_source_bytes(bytes_read, count, max_bytes)?;
            chunk.truncate(count);
            Ok((count != 0).then(|| (Bytes::from(chunk), (file, bytes_read))))
        },
    ))
}

pub(crate) fn reject_network_or_device_path(path: &str) -> Result<(), Error> {
    let path = path.as_bytes();
    if matches!(path, [b'\\' | b'/', b'\\' | b'/', ..]) {
        return Err(Error::PathOutsideAllowedRoots);
    }
    Ok(())
}

pub(crate) fn require_storage_context() -> Result<(), Error> {
    if Context::current().is_none() {
        return Err(Error::Storage(
            "an active Laravel application context is required for storage disk operations".into(),
        ));
    }
    Ok(())
}

fn basename(path: &Path) -> Result<String, Error> {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .ok_or(Error::FilenameMissing)
}

fn check_source_size(size: u64, max: Option<u64>) -> Result<(), Error> {
    if let Some(max) = max
        && size > max
    {
        return Err(ZipStreamError::LimitExceeded {
            limit: "max_entry_size",
            max,
        }
        .into());
    }
    Ok(())
}

fn count_source_bytes(bytes_read: u64, count: usize, max_bytes: Option<u64>) -> Result<u64, Error> {
    let bytes_read = bytes_read
        .checked_add(count as u64)
        .ok_or(ZipStreamError::Overflow {
            context: "source bytes",
        })?;
    check_source_size(bytes_read, max_bytes)?;
    Ok(bytes_read)
}

/// A Laravel Storage entry corresponding to PHP's `Builder::addFromDisk()`.
pub struct DiskSource {
    disk: Disk,
    path: String,
}

impl DiskSource {
    /// Creates PHP's `addFromDisk()` source.
    pub fn new(disk: Disk, path: impl Into<String>) -> Self {
        Self {
            disk,
            path: path.into(),
        }
    }
}

impl ZipSource for DiskSource {
    fn source_id(&self) -> &str {
        &self.path
    }

    fn default_zip_path(&self) -> Result<String, Error> {
        basename(Path::new(&self.path))
    }

    fn can_predict_size(&self) -> bool {
        true
    }

    fn calculate_size(&self) -> SourceFuture<'_, Option<u64>> {
        Box::pin(async {
            require_storage_context()?;
            self.disk
                .size(&self.path)
                .await
                .map(Some)
                .map_err(|_| Error::Storage("source size lookup failed".into()))
        })
    }

    fn open_stream(&self, chunk_size: usize, max_bytes: Option<u64>) -> SourceFuture<'_, SourceStream> {
        Box::pin(async move {
            validate_chunk_size(chunk_size)?;
            require_storage_context()?;
            let metadata = self
                .disk
                .metadata(&self.path)
                .await
                .map_err(|_| Error::Storage("source metadata lookup failed".into()))?;
            check_source_size(metadata.size, max_bytes)?;
            let file = self
                .disk
                .read_stream(&self.path)
                .await
                .map_err(|_| Error::Storage("source open failed".into()))?;
            check_source_size(file.metadata.size, max_bytes)?;
            let contents: SourceStream = Box::pin(stream::try_unfold(
                (file.stream, 0),
                move |(mut source, bytes_read)| async move {
                    let Some(chunk) = source.next().await else {
                        return Ok(None);
                    };
                    let chunk = chunk.map_err(|_| Error::Storage("source read failed".into()))?;
                    let bytes_read = count_source_bytes(bytes_read, chunk.len(), max_bytes)?;
                    Ok(Some((chunk, (source, bytes_read))))
                },
            ));
            Ok(contents)
        })
    }
}

/// An opted-in remote source corresponding to PHP's `HttpFile`.
pub struct RemoteSource {
    url: url::Url,
    source: String,
    policy: RemoteFetchPolicy,
}

impl RemoteSource {
    /// Creates PHP's `HttpFile` after checking the URL against the configured policy.
    pub fn new(url: impl Into<String>, policy: RemoteFetchPolicy) -> Result<Self, Error> {
        let source = url.into();
        let url = validate_remote_url(&source, &policy)?;
        Ok(Self { url, source, policy })
    }
}

impl ZipSource for RemoteSource {
    fn source_id(&self) -> &str {
        &self.source
    }

    fn default_zip_path(&self) -> Result<String, Error> {
        self.url
            .path_segments()
            .and_then(|mut segments| segments.next_back())
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .ok_or(Error::FilenameMissing)
    }

    fn can_predict_size(&self) -> bool {
        true
    }

    fn calculate_size(&self) -> SourceFuture<'_, Option<u64>> {
        Box::pin(head_content_length(self.url.as_str(), &self.policy))
    }

    fn open_stream(&self, chunk_size: usize, max_bytes: Option<u64>) -> SourceFuture<'_, SourceStream> {
        Box::pin(async move {
            validate_chunk_size(chunk_size)?;
            open_remote_stream(self.url.as_str(), &self.policy, max_bytes).await
        })
    }
}

/// A source extension for PHP's `Factory::extend()`.
pub trait SourceMatcher: Send + Sync {
    /// Returns a custom source for this input, as in PHP's `Factory::make()`.
    fn make(&self, source: &str) -> Result<Option<Arc<dyn ZipSource>>, Error>;
}

impl<F> SourceMatcher for F
where
    F: Fn(&str) -> Result<Option<Arc<dyn ZipSource>>, Error> + Send + Sync,
{
    fn make(&self, source: &str) -> Result<Option<Arc<dyn ZipSource>>, Error> {
        self(source)
    }
}

/// Ordered source selection corresponding to PHP's `STS\ZipStream\Factory`.
#[derive(Default, Clone)]
pub struct ZipFactory {
    matchers: Vec<Arc<dyn SourceMatcher>>,
}

impl ZipFactory {
    /// Adds a custom source matcher, as in PHP's `Factory::extend()`.
    pub fn extend(&mut self, matcher: impl SourceMatcher + 'static) -> &mut Self {
        self.matchers.push(Arc::new(matcher));
        self
    }

    /// Selects a custom, HTTP, local or raw source as in PHP's `Factory::make()`.
    pub fn make(
        &self,
        source: &str,
        zip_path: Option<String>,
        config: &ZipStreamConfig,
    ) -> Result<ZipFile, Error> {
        reject_network_or_device_path(source)?;
        for matcher in &self.matchers {
            if let Some(source) = matcher.make(source)? {
                return ZipFile::new(source, zip_path);
            }
        }
        let scheme = source.split_once("://").map(|(scheme, _)| scheme);
        let source: Arc<dyn ZipSource> = if scheme
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        {
            Arc::new(RemoteSource::new(source, config.to_remote_policy())?)
        } else {
            match std::fs::symlink_metadata(source) {
                Ok(_) => Arc::new(LocalSource::new(source, config.allowed_roots.clone())?),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    Arc::new(RawSource::new(source.to_owned()))
                }
                Err(error) => return Err(read_error(error)),
            }
        };
        ZipFile::new(source, zip_path)
    }

    /// Selects a Laravel Storage source, corresponding to PHP's `Builder::addFromDisk()`.
    pub fn make_from_disk(
        &self,
        disk: Disk,
        path: impl Into<String>,
        zip_path: Option<String>,
    ) -> Result<ZipFile, Error> {
        ZipFile::new(Arc::new(DiskSource::new(disk, path)), zip_path)
    }
}
