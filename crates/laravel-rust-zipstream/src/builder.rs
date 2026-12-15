use std::{
    collections::{BTreeMap, HashSet},
    fmt::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

use bytes::Bytes;
use futures_util::{StreamExt, future::try_join3};
use laravel::{
    context::Context,
    http::Streamed,
    storage::{self, Disk},
};
use md5::{Digest, Md5};
use tokio::{
    fs::File,
    io::{AsyncSeekExt, AsyncWriteExt},
};

use crate::{
    ArchiveOptions, CompressionMethod, EntryNameRegistry, EntryOptions, HttpHeaderOptions, LocalSource,
    NameRegistration, OperationMode, PrecalculatedMeta, PredictedEntry, RawSource, RemoteSource,
    SourceStream, ZipArchiveEncoder, ZipFactory, ZipFile, ZipSizePredictionFailed,
    ZipStreamAdapterError as Error, ZipStreamConfig, ZipStreamError, ZipStreamed, ZipStreaming,
    build_http_headers,
    output::{Destination, DiskWrite, Sink, local_target},
    predict_archive_size, sanitize_directory_name, sanitize_entry_name,
    sources::file_stream,
};

/// PHP's `STS\ZipStream\Facades\Zip`.
pub struct Zip;

impl Zip {
    /// Creates a builder using PHP's `Zip::create()` defaults and the current Laravel configuration.
    ///
    /// ```
    /// use laravel_rust_zipstream::Zip;
    /// assert_eq!(Zip::create(Some("reports")).output_name(), "reports.zip");
    /// ```
    pub fn create(name: Option<&str>) -> ZipBuilder {
        let mut builder = if Context::current().is_some() {
            let config = laravel::config();
            let builder = ZipBuilder::new(config.get::<ZipStreamConfig>().cloned().unwrap_or_default());
            match config.get::<Arc<ZipFactory>>() {
                Some(factory) => builder.with_factory(factory.clone()),
                None => builder,
            }
        } else {
            ZipBuilder::new(ZipStreamConfig::default())
        };
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            builder = builder.set_name(name);
        }
        builder
    }
}

/// PHP's `STS\ZipStream\Builder` for queuing files and streaming an archive.
///
/// ```
/// use laravel_rust_zipstream::Zip;
/// let archive = Zip::create(None).add_raw("notes", "notes.txt")?;
/// assert!(archive.has("notes.txt"));
/// # Ok::<(), laravel_rust_zipstream::ZipStreamAdapterError>(())
/// ```
pub struct ZipBuilder {
    config: ZipStreamConfig,
    factory: Arc<ZipFactory>,
    output_name: String,
    comment: String,
    meta: BTreeMap<String, String>,
    names: EntryNameRegistry,
    directory_names: EntryNameRegistry,
    keys: HashSet<String>,
    files: Vec<ZipFile>,
    directories: Vec<String>,
    cache: Option<Destination>,
    callback: Option<Box<dyn FnOnce(u64) + Send>>,
    final_size: u64,
}

impl ZipBuilder {
    /// Creates PHP's `Builder` with the supplied configuration.
    pub fn new(config: ZipStreamConfig) -> Self {
        let names = EntryNameRegistry::new(config.conflict_strategy, config.case_insensitive_conflicts);
        Self {
            config,
            factory: Arc::new(ZipFactory::default()),
            output_name: "download.zip".into(),
            comment: String::new(),
            meta: BTreeMap::new(),
            directory_names: names.clone(),
            names,
            keys: HashSet::new(),
            files: Vec::new(),
            directories: Vec::new(),
            cache: None,
            callback: None,
            final_size: 0,
        }
    }

    /// Overrides the PHP-equivalent `Factory` used for source selection.
    pub fn with_factory(mut self, factory: Arc<ZipFactory>) -> Self {
        self.factory = factory;
        self
    }

    /// Sets PHP's `Builder::setName()`, appending `.zip` when needed.
    pub fn set_name(mut self, name: impl Into<String>) -> Self {
        self.output_name = name.into();
        if !self.output_name.ends_with(".zip") {
            self.output_name.push_str(".zip");
        }
        self
    }

    /// Returns PHP's `Builder::getOutputName()`.
    pub fn output_name(&self) -> &str {
        &self.output_name
    }

    /// Queues in-memory bytes, as in PHP's `Builder::addRaw()`.
    pub fn add_raw(self, data: impl Into<Bytes>, zip_path: impl Into<String>) -> Result<Self, Error> {
        self.add_file(ZipFile::new(
            Arc::new(RawSource::new(data)),
            Some(zip_path.into()),
        )?)
    }

    /// Queues PHP's `LocalFile`.
    pub fn add_local(self, path: impl Into<PathBuf>, zip_path: Option<String>) -> Result<Self, Error> {
        let source = LocalSource::new(path, self.config.allowed_roots.clone());
        self.add_file(ZipFile::new(Arc::new(source), zip_path)?)
    }

    /// Queues PHP's `HttpFile`, subject to explicit opt-in and URL validation.
    pub fn add_remote(self, url: impl Into<String>, zip_path: Option<String>) -> Result<Self, Error> {
        let source = RemoteSource::new(url, self.config.to_remote_policy())?;
        self.add_file(ZipFile::new(Arc::new(source), zip_path)?)
    }

    /// Queues a Laravel Storage entry, as in PHP's `Builder::addFromDisk()`.
    pub fn add_from_disk(
        self,
        disk: Disk,
        path: impl Into<String>,
        zip_path: Option<String>,
    ) -> Result<Self, Error> {
        let file = self.factory.make_from_disk(disk, path, zip_path)?;
        self.add_file(file)
    }

    /// Resolves a named Laravel Storage disk for PHP's `Builder::addFromDisk()`.
    pub fn add_from_disk_name(
        self,
        disk_name: &str,
        path: impl Into<String>,
        zip_path: Option<String>,
    ) -> Result<Self, Error> {
        if Context::current().is_none() {
            return Err(Error::UnsupportedSourceDisk);
        }
        self.add_from_disk(
            storage::disk(disk_name).map_err(|_| Error::UnsupportedSourceDisk)?,
            path,
            zip_path,
        )
    }

    /// Uses PHP's `Factory::make()` rules to queue a source.
    pub fn add(self, source: &str, zip_path: Option<String>) -> Result<Self, Error> {
        let file = self.factory.make(source, zip_path, &self.config)?;
        self.add_file(file)
    }

    /// Queues a PHP-equivalent `Models\File` with its per-entry options.
    pub fn add_file(mut self, mut file: ZipFile) -> Result<Self, Error> {
        let name = sanitize_entry_name(file.zip_path(), self.config.ascii_filenames)?;
        match self.names.register(&name)? {
            NameRegistration::Insert { name, .. } => {
                self.check_entry_count()?;
                self.keys.insert(self.key(&name));
                file.set_zip_path(name);
                self.files.push(file);
            }
            NameRegistration::Replace { index, name } => {
                file.set_zip_path(name);
                self.files[index] = file;
            }
            _ => {}
        }
        Ok(self)
    }

    /// Queues an empty directory as in PHP's `Builder::addDirectory()`.
    pub fn add_directory(mut self, name: impl Into<String>) -> Result<Self, Error> {
        let name = sanitize_directory_name(&name.into(), self.config.ascii_filenames)?;
        match self.directory_names.register(&name)? {
            NameRegistration::Insert { name, .. } => {
                self.check_entry_count()?;
                self.keys.insert(self.key(&name));
                self.directories.push(name);
            }
            NameRegistration::Replace { index, name } => self.directories[index] = name,
            _ => {}
        }
        Ok(self)
    }

    /// Checks the queue for a ZIP path, corresponding to PHP's `Builder::has()`.
    pub fn has(&self, zip_path: &str) -> bool {
        sanitize_entry_name(zip_path, self.config.ascii_filenames).is_ok_and(|name| {
            self.keys.contains(&self.key(&name)) || self.keys.contains(&self.key(&format!("{name}/")))
        })
    }

    /// Sets PHP's `Builder::setComment()`.
    pub fn set_comment(mut self, comment: impl Into<String>) -> Self {
        self.comment = comment.into();
        self
    }

    /// Returns PHP's `Builder::getComment()`.
    pub fn comment(&self) -> &str {
        &self.comment
    }

    /// Sets string metadata, corresponding to PHP's `Builder::setMeta()`.
    pub fn set_meta(mut self, meta: BTreeMap<String, String>) -> Self {
        self.meta = meta;
        self
    }

    /// Returns PHP's `Builder::getMeta()`.
    pub fn meta(&self) -> &BTreeMap<String, String> {
        &self.meta
    }

    /// Returns PHP's `Builder::getFiles()`.
    pub fn files(&self) -> &[ZipFile] {
        &self.files
    }

    /// Returns PHP's `Builder::getDirectories()` as normalized paths with trailing slashes.
    pub fn directories(&self) -> &[String] {
        &self.directories
    }

    /// Returns PHP's `Builder::getFinalSize()`. Consuming output methods report this size
    /// through their return value, completion event or `then` callback.
    pub fn final_size(&self) -> u64 {
        self.final_size
    }

    /// Computes PHP's `Builder::getFingerprint()` for the queued sources and metadata.
    pub fn fingerprint(&self) -> Result<String, Error> {
        let mut fingerprints: Vec<_> = self.files.iter().map(ZipFile::fingerprint).collect();
        fingerprints.sort_unstable();
        let mut hash = Md5::new();
        for fingerprint in fingerprints {
            hash.update(fingerprint);
        }
        hash.update(self.output_name.as_bytes());
        hash.update(self.comment.as_bytes());
        let mut serialized = format!("a:{}:{{", self.meta.len());
        for (key, value) in &self.meta {
            // PHP converts canonical integer array keys to integers.
            if let Ok(index) = key.parse::<i64>()
                && index.to_string() == *key
            {
                let _ = write!(serialized, "i:{index};");
            } else {
                let _ = write!(serialized, "s:{}:\"{key}\";", key.len());
            }
            let _ = write!(serialized, "s:{}:\"{value}\";", value.len());
        }
        serialized.push('}');
        hash.update(serialized);
        Ok(hex::encode(hash.finalize()))
    }

    /// Checks whether PHP's `Builder::canPredictZipSize()` can simulate the queued entries.
    pub fn can_predict_zip_size(&self) -> bool {
        self.config.predict_size
            && self.config.compression_method == CompressionMethod::Store
            && self.files.iter().all(|file| {
                file.options.compression_method != Some(CompressionMethod::Deflate)
                    && (file.has_known_filesize() || file.source().can_predict_size())
            })
    }

    /// Resolves unknown sizes and simulates PHP's archive size prediction.
    pub async fn predict_size(&mut self) -> Result<Option<u64>, Error> {
        if !self.can_predict_zip_size() {
            return Ok(None);
        }
        for file in &mut self.files {
            if !file.has_known_filesize() {
                let Some(size) = file.source().calculate_size().await? else {
                    return Ok(None);
                };
                file.set_filesize(size);
            }
        }
        let files = self.files.iter().map(|file| PredictedEntry {
            name: file.zip_path(),
            options: entry_options(file),
            size: file.filesize().unwrap_or_default(),
            directory: false,
        });
        let dirs = self.directories.iter().map(|name| PredictedEntry {
            name,
            options: EntryOptions::default(),
            size: 0,
            directory: true,
        });
        Ok(Some(predict_archive_size(
            &self.archive_options(),
            &files.chain(dirs).collect::<Vec<_>>(),
        )?))
    }

    /// Adds PHP's `Builder::cache()` local output tee.
    pub fn cache(mut self, path: impl Into<PathBuf>) -> Result<Self, Error> {
        let path = local_target(&path.into(), &self.config.allowed_roots)?;
        self.cache = Some(Destination::Local(path));
        Ok(self)
    }

    /// Adds PHP's `Builder::cacheToDisk()` Laravel Storage tee.
    pub fn cache_to_disk(mut self, disk: Disk, path: impl Into<String>) -> Self {
        self.cache = Some(Destination::Storage(disk, path.into()));
        self
    }

    /// Sets PHP's `Builder::then()` callback, run after successful output.
    pub fn then<F: FnOnce(u64) + Send + 'static>(mut self, callback: F) -> Self {
        self.callback = Some(Box::new(callback));
        self
    }

    /// Writes to a local directory, as in PHP's `Builder::saveTo()`.
    pub async fn save_to(mut self, dir_path: impl AsRef<Path>) -> Result<u64, Error> {
        self.validate_output_name()?;
        let path = dir_path.as_ref().join(&self.output_name);
        let predicted = self.predict_for_output().await;
        self.run(Destination::Local(path), predicted).await
    }

    /// Writes to a Laravel Storage disk in an application context, as in PHP's `Builder::saveToDisk()`.
    pub async fn save_to_disk(mut self, disk: Disk, dir_path: &str) -> Result<u64, Error> {
        self.validate_output_name()?;
        let path = if dir_path.is_empty() {
            self.output_name.clone()
        } else {
            format!("{}/{}", dir_path.trim_end_matches('/'), self.output_name)
        };
        let predicted = self.predict_for_output().await;
        self.run(Destination::Storage(disk, path), predicted).await
    }

    /// Creates PHP's `Builder::response()` streamed download.
    pub async fn response(mut self) -> Result<Streamed, Error> {
        self.config
            .validate()
            .map_err(|error| Error::Config(error.to_string()))?;
        let predicted = self.predict_for_output().await;
        let options = HttpHeaderOptions {
            output_name: Some(self.output_name.clone()),
            content_length: predicted,
            ..HttpHeaderOptions::default()
        };
        let headers = build_http_headers(&options)?;
        let mut response = Streamed::channel(move |sender| async move {
            self.run(Destination::Response(sender), predicted).await?;
            Ok(())
        });
        for (key, value) in headers {
            response = response.with_header(key, value);
        }
        Ok(response)
    }

    fn key(&self, name: &str) -> String {
        if self.config.case_insensitive_conflicts {
            name.to_ascii_lowercase()
        } else {
            name.into()
        }
    }

    fn entry_count(&self) -> usize {
        self.files.len() + self.directories.len()
    }

    fn check_entry_count(&self) -> Result<(), Error> {
        if self.entry_count() >= self.config.max_entries {
            return Err(ZipStreamError::LimitExceeded {
                limit: "max_entries",
                max: self.config.max_entries as u64,
            }
            .into());
        }
        Ok(())
    }

    fn validate_output_name(&self) -> Result<(), Error> {
        if self.output_name.contains(['/', '\\']) || sanitize_entry_name(&self.output_name, false).is_err() {
            return Err(Error::NotWritable);
        }
        Ok(())
    }

    fn archive_options(&self) -> ArchiveOptions {
        self.config.to_archive_options().comment(&self.comment)
    }

    async fn predict_for_output(&mut self) -> Option<u64> {
        if !self.can_predict_zip_size() {
            return None;
        }
        let reason = match self.predict_size().await {
            Ok(Some(size)) => return Some(size),
            Ok(None) => "source size is unavailable".into(),
            Err(error) => error.to_string(),
        };
        notify(ZipSizePredictionFailed {
            output_name: self.output_name.clone(),
            reason,
        })
        .await;
        None
    }

    async fn run(mut self, destination: Destination, predicted_size: Option<u64>) -> Result<u64, Error> {
        self.config
            .validate()
            .map_err(|error| Error::Config(error.to_string()))?;
        let (output, disk_output) = destination.open(&self.config.allowed_roots).await?;
        let (cache, disk_cache) = match self.cache.take() {
            Some(cache) => {
                let (cache, disk_cache) = cache.open(&self.config.allowed_roots).await?;
                (Some(cache), disk_cache)
            }
            None => (None, None),
        };
        let entry_count = self.entry_count();
        notify(ZipStreaming {
            output_name: self.output_name.clone(),
            predicted_size,
            entry_count,
        })
        .await;
        let (size, (), ()) = try_join3(
            self.encode(output, cache, predicted_size),
            DiskWrite::run(disk_output),
            DiskWrite::run(disk_cache),
        )
        .await?;
        self.final_size = size;
        notify(ZipStreamed {
            output_name: self.output_name,
            bytes_sent: size,
            entry_count,
        })
        .await;
        if let Some(callback) = self.callback {
            callback(size);
        }
        Ok(size)
    }

    // Only the archive data is shared across await points. The post-processing callback is Send
    // and is passed outside this future, so it need not be Sync.
    fn encode(
        &self,
        output: Sink,
        cache: Option<Sink>,
        predicted: Option<u64>,
    ) -> impl Future<Output = Result<u64, Error>> + Send + use<'_> {
        let options = self.archive_options();
        let files = &self.files;
        let directories = &self.directories;
        encode(options, files, directories, output, cache, predicted)
    }
}

async fn notify(event: impl Send + Sync + 'static) {
    if Context::current().is_some()
        && let Err(error) = laravel::event::dispatch(event).await
    {
        tracing::warn!(error = %error, "ZIP event dispatch failed");
    }
}

fn entry_options(file: &ZipFile) -> EntryOptions {
    let mut options = file.options.clone();
    options.exact_size = file.filesize();
    options
}

async fn encode(
    options: ArchiveOptions,
    files: &[ZipFile],
    directories: &[String],
    mut output: Sink,
    mut cache: Option<Sink>,
    predicted: Option<u64>,
) -> Result<u64, Error> {
    let mut encoder = ZipArchiveEncoder::new(options.clone())?;
    let mut uncompressed = 0_u64;
    let mut bytes = Vec::new();
    for file in files {
        let entry = entry_options(file);
        let max = options
            .limits
            .max_entry_size
            .into_iter()
            .chain(
                options
                    .limits
                    .max_total_size
                    .map(|size| size.saturating_sub(uncompressed)),
            )
            .min();
        let source = file.source().open_stream(options.limits.chunk_size, max).await?;
        let (mut source, metadata) = if options.default_enable_zero_header {
            (source, None)
        } else {
            let (source, metadata) = spool(source, &options, &entry, file.zip_path(), max).await?;
            (source, Some(metadata))
        };
        encoder.start_entry(file.zip_path(), &entry, metadata, &mut bytes)?;
        emit(&mut output, &mut cache, std::mem::take(&mut bytes)).await?;
        let mut observed = 0_u64;
        while let Some(chunk) = source.next().await {
            let chunk = chunk?;
            observed = count_bytes(observed, chunk.len(), max, entry.exact_size)?;
            for part in chunk.chunks(options.limits.chunk_size) {
                encoder.write_entry_data(part, &mut bytes)?;
                emit(&mut output, &mut cache, std::mem::take(&mut bytes)).await?;
            }
        }
        encoder.finish_entry(&mut bytes)?;
        emit(&mut output, &mut cache, std::mem::take(&mut bytes)).await?;
        uncompressed = uncompressed
            .checked_add(observed)
            .ok_or(ZipStreamError::Overflow {
                context: "total uncompressed size",
            })?;
    }

    for directory in directories {
        encoder.add_directory(directory, &EntryOptions::default(), &mut bytes)?;
        emit(&mut output, &mut cache, std::mem::take(&mut bytes)).await?;
    }
    let (size, records) = encoder.finish_chunks()?;
    if let Some(expected) = predicted
        && expected != size
    {
        return Err(ZipStreamError::FileSizeIncorrect {
            expected,
            actual: size,
        }
        .into());
    }
    for record in records {
        emit(&mut output, &mut cache, record).await?;
    }
    if let Some(cache) = cache {
        cache.finish().await?;
    }
    output.finish().await?;
    Ok(size)
}

fn count_bytes(seen: u64, new: usize, max: Option<u64>, exact: Option<u64>) -> Result<u64, Error> {
    let size = seen.checked_add(new as u64).ok_or(ZipStreamError::Overflow {
        context: "entry size",
    })?;
    if let Some(max) = max
        && size > max
    {
        return Err(ZipStreamError::LimitExceeded {
            limit: "source bytes",
            max,
        }
        .into());
    }
    if let Some(expected) = exact
        && size > expected
    {
        return Err(ZipStreamError::FileSizeIncorrect {
            expected,
            actual: size,
        }
        .into());
    }
    Ok(size)
}

async fn spool(
    mut source: SourceStream,
    options: &ArchiveOptions,
    entry: &EntryOptions,
    path: &str,
    max: Option<u64>,
) -> Result<(SourceStream, PrecalculatedMeta), Error> {
    // Precalculate against the same bytes replayed into the archive, even for one-shot sources.
    let mut sim = ZipArchiveEncoder::new(
        options
            .clone()
            .operation_mode(OperationMode::SimulateLax)
            .default_enable_zero_header(true),
    )?;
    let mut ignored = Vec::new();
    sim.start_entry(path, entry, None, &mut ignored)?;
    let file = tokio::task::spawn_blocking(tempfile::tempfile)
        .await
        .map_err(|_| Error::NotWritable)??;
    let mut file = File::from_std(file);
    let mut observed = 0;
    while let Some(chunk) = source.next().await {
        let chunk = chunk?;
        observed = count_bytes(observed, chunk.len(), max, entry.exact_size)?;
        sim.write_entry_data(&chunk, &mut ignored)?;
        file.write_all(&chunk).await?;
    }
    let metadata = sim.finish_entry_with_metadata(&mut ignored)?;
    file.flush().await?;
    file.rewind().await?;
    Ok((file_stream(file, options.limits.chunk_size), metadata))
}

async fn emit(output: &mut Sink, cache: &mut Option<Sink>, bytes: Vec<u8>) -> Result<(), Error> {
    if !bytes.is_empty() {
        let bytes = Bytes::from(bytes);
        if let Some(cache) = cache {
            cache.write(bytes.clone()).await?;
        }
        output.write(bytes).await?;
    }
    Ok(())
}
