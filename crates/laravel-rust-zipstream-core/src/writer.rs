use std::{
    fs::{File, Metadata, OpenOptions},
    io::{self, Cursor, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use crate::{
    ArchiveOptions, CompressionMethod, EntryOptions, OperationMode, PrecalculatedMeta, ZipArchiveEncoder,
    ZipStreamError, ZipTimestamp,
    encoder::Prepared,
    error::{add, invalid},
};

type Callback = Box<dyn Fn() -> Result<Box<dyn Read>, ZipStreamError> + Send + Sync>;

enum Source {
    Bytes(Vec<u8>),
    Path(PathBuf),
    Callback(Callback),
    Directory,
}

struct ReplayEntry {
    name: String,
    options: EntryOptions,
    source: Source,
}

/// Synchronous writer corresponding to PHP's `ZipStream\ZipStream`.
///
/// Source reads and compression use bounded buffers. The writer retains central directory
/// records until `finish` and replayable source descriptions during simulation.
/// Simulating `add_file` retains a copy of the input bytes for replay.
pub struct ZipStream<W> {
    writer: W,
    encoder: ZipArchiveEncoder,
    options: ArchiveOptions,
    input: Vec<u8>,
    output: Vec<u8>,
    replay: Vec<ReplayEntry>,
    simulation_size: Option<u64>,
}

impl<W: Write> ZipStream<W> {
    /// Starts PHP's `ZipStream::__construct` with a Rust output writer.
    pub fn new(writer: W, options: ArchiveOptions) -> Result<Self, ZipStreamError> {
        let encoder = ZipArchiveEncoder::new(options.clone())?;
        Ok(Self {
            writer,
            encoder,
            options,
            input: Vec::new(),
            output: Vec::new(),
            replay: Vec::new(),
            simulation_size: None,
        })
    }

    /// Adds bytes as in PHP's `ZipStream::addFile`.
    pub fn add_file(&mut self, name: &str, data: &[u8], options: EntryOptions) -> Result<(), ZipStreamError> {
        if self.options.operation_mode == OperationMode::Normal {
            return self.add_file_from_seekable_reader(name, Cursor::new(data), options);
        }

        let options = with_timestamp(options);
        let entry = self.encoder.prepare(name, &options, false)?;
        let normalized = entry.name().to_owned();
        let size = (data.len() as u64).min(entry.read_cap());
        self.simulate(entry, Some(size), || Ok(Cursor::new(data)))?;
        self.record(
            &normalized,
            options,
            Source::Bytes(data[..size as usize].to_vec()),
        );
        Ok(())
    }

    /// Adds a one-pass reader as in PHP's `ZipStream::addFileFromStream`.
    /// Requires zero headers. Use a callback to replay the source after simulation.
    pub fn add_file_from_reader<R: Read>(
        &mut self,
        name: &str,
        reader: R,
        options: EntryOptions,
    ) -> Result<(), ZipStreamError> {
        let entry = self.prepare_reader(name, &options)?;
        if !entry.zero_header() {
            return Err(invalid(
                "enable_zero_header",
                "use a seekable reader or a callback",
            ));
        }
        self.write_source(entry, reader, None)
    }

    /// Adds a seekable reader as in PHP's `ZipStream::addFileFromStream`.
    /// When zero headers are disabled, measures the payload and seeks back to the initial position.
    /// Use a callback to replay the source after simulation.
    pub fn add_file_from_seekable_reader<R: Read + Seek>(
        &mut self,
        name: &str,
        reader: R,
        options: EntryOptions,
    ) -> Result<(), ZipStreamError> {
        let entry = self.prepare_reader(name, &options)?;
        self.write_seekable(entry, reader)
    }

    fn prepare_reader(&self, name: &str, options: &EntryOptions) -> Result<Prepared, ZipStreamError> {
        let entry = self.encoder.prepare(name, options, false)?;
        if self.options.operation_mode != OperationMode::Normal {
            return Err(ZipStreamError::SimulationFileUnknown);
        }
        Ok(entry)
    }

    fn write_seekable(
        &mut self,
        entry: Prepared,
        mut reader: impl Read + Seek,
    ) -> Result<(), ZipStreamError> {
        let meta = if entry.zero_header() {
            None
        } else {
            let position = reader.stream_position()?;
            let meta = self.measure(&entry, &mut reader)?;
            reader.seek(SeekFrom::Start(position))?;
            Some(meta)
        };
        self.write_source(entry, reader, meta)
    }

    /// Adds a regular file as in PHP's `ZipStream::addFileFromPath`.
    /// Defaults to the file modification time and rejects special files.
    pub fn add_file_from_path(
        &mut self,
        name: &str,
        path: impl AsRef<Path>,
        mut options: EntryOptions,
    ) -> Result<(), ZipStreamError> {
        self.encoder.ensure_idle()?;
        let path = path.as_ref();
        if matches!(
            path.to_string_lossy().as_bytes(),
            [b'\\' | b'/', b'\\' | b'/', ..]
        ) {
            return Err(ZipStreamError::FileNotReadable);
        }
        let metadata = regular_metadata(std::fs::metadata(path))?;
        if options.last_modified.is_none() {
            options.last_modified = metadata.modified().ok().map(ZipTimestamp::from_system_time);
        }
        let options = with_timestamp(options);
        let entry = self.encoder.prepare(name, &options, false)?;
        let normalized = entry.name().to_owned();
        let size = metadata.len().min(entry.read_cap());
        self.encoder.check_size(size)?;
        if self.options.operation_mode == OperationMode::Normal {
            return self.write_seekable(entry, open_regular(path)?);
        }

        self.simulate(entry, Some(size), || open_regular(path))?;
        self.record(&normalized, options, Source::Path(path.to_owned()));
        Ok(())
    }

    /// Adds a source factory as in PHP's `ZipStream::addFileFromCallback`.
    ///
    /// The callback must return a fresh reader on each call. Replay and precalculated
    /// headers can call the factory again. Strict simulation uses PHP's `exactSize` as
    /// the size of a stored source without calling the factory.
    pub fn add_file_from_callback<F, R>(
        &mut self,
        name: &str,
        callback: F,
        options: EntryOptions,
    ) -> Result<(), ZipStreamError>
    where
        F: Fn() -> Result<R, ZipStreamError> + Send + Sync + 'static,
        R: Read + 'static,
    {
        let options = with_timestamp(options);
        let entry = self.encoder.prepare(name, &options, false)?;
        let normalized = entry.name().to_owned();
        if self.options.operation_mode == OperationMode::Normal {
            return self.write_factory(entry, callback);
        }

        self.simulate(entry, options.exact_size, &callback)?;
        self.record(
            &normalized,
            options,
            Source::Callback(Box::new(move || {
                callback().map(|reader| Box::new(reader) as Box<dyn Read>)
            })),
        );
        Ok(())
    }

    fn write_factory<R: Read>(
        &mut self,
        entry: Prepared,
        factory: impl Fn() -> Result<R, ZipStreamError>,
    ) -> Result<(), ZipStreamError> {
        let mut reader = factory()?;
        let meta = if entry.zero_header() {
            None
        } else {
            let meta = self.measure(&entry, &mut reader)?;
            reader = factory()?;
            Some(meta)
        };
        self.write_source(entry, reader, meta)
    }

    /// Adds a stored empty directory as in PHP's `ZipStream::addDirectory`.
    pub fn add_directory(&mut self, name: &str, options: EntryOptions) -> Result<(), ZipStreamError> {
        let options = with_timestamp(options);
        let normalized = crate::sanitize_directory_name(name, self.options.ascii_filenames)?;
        self.encoder
            .add_directory(&normalized, &options, &mut self.output)?;
        if self.options.operation_mode == OperationMode::Normal {
            return self.flush_output();
        }
        self.record(&normalized, options, Source::Directory);
        Ok(())
    }

    fn record(&mut self, name: &str, options: EntryOptions, source: Source) {
        self.replay.push(ReplayEntry {
            name: name.into(),
            options,
            source,
        });
    }

    fn simulate<R: Read>(
        &mut self,
        entry: Prepared,
        known_size: Option<u64>,
        open: impl FnOnce() -> Result<R, ZipStreamError>,
    ) -> Result<(), ZipStreamError> {
        if entry.method() == CompressionMethod::Store
            && let Some(size) = known_size
        {
            return self.encoder.record_virtual(entry, size);
        }
        if self.options.operation_mode == OperationMode::SimulateStrict {
            return Err(ZipStreamError::SimulationFileUnknown);
        }
        let meta = self.measure(&entry, open()?)?;
        self.encoder.record_measured(entry, meta)
    }

    fn measure(&mut self, entry: &Prepared, reader: impl Read) -> Result<PrecalculatedMeta, ZipStreamError> {
        let mut payload = entry.processor();
        let mut compression_buffer = vec![0; self.options.limits.chunk_size];
        self.input.resize(self.options.limits.chunk_size, 0);
        read_chunks(
            reader,
            &mut self.input,
            entry.read_cap(),
            self.encoder.remaining_budget(),
            |chunk, size| {
                self.encoder.check_size(size)?;
                payload.push(chunk, &mut compression_buffer, |_| {})
            },
        )?;
        entry.validate_exact(payload.size())?;
        payload.finish(&mut compression_buffer, |_| {})
    }

    fn write_source(
        &mut self,
        entry: Prepared,
        reader: impl Read,
        meta: Option<PrecalculatedMeta>,
    ) -> Result<(), ZipStreamError> {
        let cap = entry.read_cap();
        let budget = self.encoder.remaining_budget();
        self.encoder.start_prepared(entry, meta, &mut self.output)?;
        self.flush_output()?;

        let result = self.stream_payload(reader, cap, budget);
        if result.is_err() {
            self.encoder.abort();
            self.output.clear();
        }
        result
    }

    fn stream_payload(&mut self, reader: impl Read, cap: u64, budget: u64) -> Result<(), ZipStreamError> {
        self.input.resize(self.options.limits.chunk_size, 0);
        read_chunks(reader, &mut self.input, cap, budget, |chunk, _| {
            self.encoder.write_entry_data(chunk, &mut self.output)?;
            self.writer.write_all(&self.output)?;
            self.output.clear();
            Ok(())
        })?;
        self.encoder.finish_entry(&mut self.output)?;
        self.flush_output()
    }

    fn flush_output(&mut self) -> Result<(), ZipStreamError> {
        let result = self.writer.write_all(&self.output);
        self.output.clear();
        if result.is_err() {
            self.encoder.abort();
        }
        Ok(result?)
    }

    /// Finishes an archive or returns its simulated size, as in PHP's `ZipStream::finish`.
    pub fn finish(&mut self) -> Result<u64, ZipStreamError> {
        let size = self.encoder.finish_to(|bytes| self.writer.write_all(bytes))?;
        if self.options.operation_mode != OperationMode::Normal {
            self.simulation_size = Some(size);
        }
        Ok(size)
    }

    /// Replays a finished simulation and returns the emitted length, as in PHP's
    /// `ZipStream::executeSimulation`.
    pub fn execute_simulation(&mut self) -> Result<u64, ZipStreamError> {
        let Some(expected) = self.simulation_size.take() else {
            if self.options.operation_mode == OperationMode::Normal {
                return Err(ZipStreamError::AlreadyFinished);
            }
            return Err(ZipStreamError::SimulationNotFinished);
        };

        self.options.operation_mode = OperationMode::Normal;
        self.encoder = ZipArchiveEncoder::new(self.options.clone())?;
        for entry in std::mem::take(&mut self.replay) {
            let result = match entry.source {
                Source::Bytes(bytes) => self.add_file(&entry.name, &bytes, entry.options),
                Source::Path(path) => self.add_file_from_path(&entry.name, path, entry.options),
                Source::Callback(callback) => {
                    self.add_file_from_callback(&entry.name, callback, entry.options)
                }
                Source::Directory => self.add_directory(&entry.name, entry.options),
            };
            if let Err(error) = result {
                self.encoder.abort();
                return Err(error);
            }
        }
        let actual = self.encoder.archive_size()?;
        if actual != expected {
            self.encoder.abort();
            return Err(ZipStreamError::FileSizeIncorrect { expected, actual });
        }
        self.finish()
    }

    /// Returns the output writer.
    pub fn into_inner(self) -> W {
        self.writer
    }
}

fn with_timestamp(mut options: EntryOptions) -> EntryOptions {
    options.last_modified.get_or_insert_with(ZipTimestamp::now_utc);
    options
}

fn read_chunks(
    mut reader: impl Read,
    input: &mut [u8],
    cap: u64,
    budget: u64,
    mut consume: impl FnMut(&[u8], u64) -> Result<(), ZipStreamError>,
) -> Result<(), ZipStreamError> {
    let mut total = 0;
    while total < cap {
        let read_len = (input.len() as u64)
            .min(cap - total)
            .min(budget.saturating_sub(total).saturating_add(1));
        let count = match reader.read(&mut input[..read_len as usize]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            break;
        }
        let chunk = input[..read_len as usize]
            .get(..count)
            .ok_or_else(|| io::Error::other("reader returned an invalid byte count"))?;
        total = add(total, count as u64, "entry size")?;
        consume(chunk, total)?;
    }
    Ok(())
}

fn file_access_error(error: io::Error) -> ZipStreamError {
    if error.kind() == io::ErrorKind::NotFound {
        ZipStreamError::FileNotFound
    } else {
        ZipStreamError::FileNotReadable
    }
}

fn regular_metadata(metadata: io::Result<Metadata>) -> Result<Metadata, ZipStreamError> {
    let metadata = metadata.map_err(file_access_error)?;
    if !metadata.is_file() {
        return Err(ZipStreamError::NotRegularFile);
    }
    Ok(metadata)
}

fn open_regular(path: &Path) -> Result<File, ZipStreamError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A path can become a FIFO between the metadata check and open.
        options.custom_flags((rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::NOCTTY).bits() as i32);
    }
    let file = options.open(path).map_err(file_access_error)?;
    regular_metadata(file.metadata())?;
    Ok(file)
}
