use crc32fast::Hasher;
use flate2::{Compress, Compression, FlushCompress, Status};

use crate::{
    ArchiveOptions, CompressionMethod, EntryOptions, OperationMode, ZipStreamError, ZipTimestamp,
    config::{check_limit, validate_level},
    error::{add, invalid},
    format::{EndRecords, EntryHeader, Layout, MAX_32},
    sanitize_directory_name, sanitize_entry_name,
};

/// CRC and byte lengths for PHP's precalculated local header (`enableZeroHeader = false`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PrecalculatedMeta {
    /// CRC32 of the uncompressed payload.
    pub crc32: u32,
    /// Length of the encoded payload.
    pub compressed_size: u64,
    /// Length of the original payload.
    pub uncompressed_size: u64,
}

/// Input to `predict_archive_size`, corresponding to a Laravel ZIP builder entry of known length.
#[derive(Debug, Clone)]
pub struct PredictedEntry<'a> {
    /// Archive path.
    pub name: &'a str,
    /// Options passed to PHP's `ZipStream::addFile` or `ZipStream::addDirectory`.
    pub options: EntryOptions,
    /// Source size before applying `maxSize` and `exactSize`.
    pub size: u64,
    /// Whether to encode a zero-length directory.
    pub directory: bool,
}

/// Predicts the archive size for STORE entries and directories, as in Laravel's
/// `Builder::canPredictZipSize`. Does not read sources.
pub fn predict_archive_size(
    options: &ArchiveOptions,
    entries: &[PredictedEntry<'_>],
) -> Result<u64, ZipStreamError> {
    let mut encoder = ZipArchiveEncoder::new(options.clone().operation_mode(OperationMode::SimulateStrict))?;
    for entry in entries {
        let prepared = encoder.prepare(entry.name, &entry.options, entry.directory)?;
        encoder.record_virtual(prepared, entry.size)?;
    }
    encoder.finish(&mut Vec::new())
}

pub(crate) struct Prepared {
    name: String,
    options: EntryOptions,
    time: crate::DosDateTime,
    method: CompressionMethod,
    level: u32,
    zero_header: bool,
}

impl Prepared {
    fn header(&self, offset: u64, zip64: bool) -> EntryHeader<'_> {
        EntryHeader {
            name: &self.name,
            comment: &self.options.comment,
            time: self.time,
            method: self.method,
            zero_header: self.zero_header,
            zip64,
            offset,
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn method(&self) -> CompressionMethod {
        self.method
    }

    pub(crate) fn zero_header(&self) -> bool {
        self.zero_header
    }

    pub(crate) fn read_cap(&self) -> u64 {
        self.options.read_cap()
    }

    pub(crate) fn validate_exact(&self, size: u64) -> Result<(), ZipStreamError> {
        self.options.validate_exact(size)
    }

    pub(crate) fn processor(&self) -> Payload {
        Payload {
            crc: Hasher::new(),
            size: 0,
            compressed_size: 0,
            deflater: (self.method == CompressionMethod::Deflate)
                .then(|| Compress::new(Compression::new(self.level), false)),
        }
    }
}

pub(crate) struct Payload {
    crc: Hasher,
    size: u64,
    compressed_size: u64,
    deflater: Option<Compress>,
}

impl Payload {
    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    pub(crate) fn push(
        &mut self,
        data: &[u8],
        scratch: &mut [u8],
        mut emit: impl FnMut(&[u8]),
    ) -> Result<(), ZipStreamError> {
        self.size = add(self.size, data.len() as u64, "entry size")?;
        self.crc.update(data);
        if let Some(deflater) = &mut self.deflater {
            compress(deflater, data, scratch, FlushCompress::None, emit)?;
            self.compressed_size = deflater.total_out();
        } else {
            emit(data);
            self.compressed_size = self.size;
        }
        Ok(())
    }

    pub(crate) fn finish(
        mut self,
        scratch: &mut [u8],
        emit: impl FnMut(&[u8]),
    ) -> Result<PrecalculatedMeta, ZipStreamError> {
        if let Some(deflater) = &mut self.deflater {
            compress(deflater, &[], scratch, FlushCompress::Finish, emit)?;
            self.compressed_size = deflater.total_out();
        }
        Ok(PrecalculatedMeta {
            crc32: self.crc.finalize(),
            compressed_size: self.compressed_size,
            uncompressed_size: self.size,
        })
    }
}

fn compress(
    deflater: &mut Compress,
    mut input: &[u8],
    scratch: &mut [u8],
    flush: FlushCompress,
    mut emit: impl FnMut(&[u8]),
) -> Result<(), ZipStreamError> {
    loop {
        let (before_in, before_out) = (deflater.total_in(), deflater.total_out());
        let status = deflater
            .compress(input, scratch, flush)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        let consumed = (deflater.total_in() - before_in) as usize;
        let written = (deflater.total_out() - before_out) as usize;
        emit(&scratch[..written]);
        input = &input[consumed..];
        if status == Status::StreamEnd || (flush == FlushCompress::None && input.is_empty()) {
            return Ok(());
        }
        if consumed == 0 && written == 0 {
            return Err(std::io::Error::other("DEFLATE made no progress").into());
        }
    }
}

struct ActiveEntry {
    prepared: Prepared,
    meta: Option<PrecalculatedMeta>,
    payload: Payload,
    offset: u64,
    local: Layout,
}

/// Incremental archive encoder behind PHP's `ZipStream::addFile` and `ZipStream::finish`.
///
/// Drain the output buffer after each successful call. A failed operation after writing an
/// entry header closes the encoder and prevents writing an end-of-central-directory record.
pub struct ZipArchiveEncoder {
    options: ArchiveOptions,
    scratch: Vec<u8>,
    active: Option<ActiveEntry>,
    offset: u64,
    total_input: u64,
    count: u64,
    central_size: u64,
    central: Vec<Vec<u8>>,
    closed: bool,
}

impl ZipArchiveEncoder {
    /// Starts an archive with PHP's `ZipStream::__construct` options.
    pub fn new(options: ArchiveOptions) -> Result<Self, ZipStreamError> {
        options.validate()?;
        Ok(Self {
            scratch: Vec::new(),
            options,
            active: None,
            offset: 0,
            total_input: 0,
            count: 0,
            central_size: 0,
            central: Vec::new(),
            closed: false,
        })
    }

    pub(crate) fn ensure_idle(&self) -> Result<(), ZipStreamError> {
        if self.closed {
            return Err(ZipStreamError::AlreadyFinished);
        }
        if self.active.is_some() {
            return Err(ZipStreamError::EntryInProgress);
        }
        Ok(())
    }

    pub(crate) fn abort(&mut self) {
        self.closed = true;
        self.active = None;
    }

    pub(crate) fn prepare(
        &self,
        name: &str,
        options: &EntryOptions,
        directory: bool,
    ) -> Result<Prepared, ZipStreamError> {
        self.ensure_idle()?;
        check_limit(
            self.count + 1,
            Some(self.options.limits.max_entries as u64),
            "max_entries",
        )?;
        self.options.limits.validate_entry_comment(&options.comment)?;
        let level = options
            .deflate_level
            .unwrap_or(self.options.default_deflate_level);
        validate_level(level)?;
        let mut options = options.clone();
        let method;
        let zero_header;
        let name = if directory {
            options.max_size = Some(0);
            options.exact_size = Some(0);
            method = CompressionMethod::Store;
            zero_header = false;
            sanitize_directory_name(name, self.options.ascii_filenames)?
        } else {
            method = options
                .compression_method
                .unwrap_or(self.options.default_compression_method);
            zero_header = options
                .enable_zero_header
                .unwrap_or(self.options.default_enable_zero_header);
            sanitize_entry_name(name, self.options.ascii_filenames)?
        };
        if let Some(size) = options.exact_size {
            options.validate_exact(size.min(options.read_cap()))?;
            self.check_size(size)?;
        }
        let time = options
            .last_modified
            .unwrap_or_else(|| {
                if self.simulating() {
                    ZipTimestamp::from_unix_timestamp(315_532_800)
                } else {
                    ZipTimestamp::now_utc()
                }
            })
            .to_dos()?;
        Ok(Prepared {
            name,
            options,
            time,
            method,
            level,
            zero_header,
        })
    }

    pub(crate) fn check_size(&self, size: u64) -> Result<u64, ZipStreamError> {
        check_limit(size, self.options.limits.max_entry_size, "max_entry_size")?;
        let total = add(self.total_input, size, "uncompressed archive size")?;
        check_limit(total, self.options.limits.max_total_size, "max_total_size")?;
        if !self.options.enable_zip64 && size >= MAX_32 {
            return Err(ZipStreamError::Overflow { context: "ZIP entry" });
        }
        Ok(total)
    }

    pub(crate) fn remaining_budget(&self) -> u64 {
        self.options
            .limits
            .max_entry_size
            .unwrap_or(u64::MAX)
            .min(self.options.limits.max_total_size.unwrap_or(u64::MAX) - self.total_input)
            .min(if self.options.enable_zip64 {
                u64::MAX
            } else {
                MAX_32 - 1
            })
    }

    fn simulating(&self) -> bool {
        self.options.operation_mode != OperationMode::Normal
    }

    /// Starts an entry for PHP's `ZipStream::addFile`. Precalculated metadata is required
    /// when the zero-header flag is disabled.
    pub fn start_entry(
        &mut self,
        name: &str,
        options: &EntryOptions,
        meta: Option<PrecalculatedMeta>,
        out: &mut Vec<u8>,
    ) -> Result<(), ZipStreamError> {
        let entry = self.prepare(name, options, false)?;
        self.start_prepared(entry, meta, out)
    }

    pub(crate) fn start_prepared(
        &mut self,
        entry: Prepared,
        meta: Option<PrecalculatedMeta>,
        out: &mut Vec<u8>,
    ) -> Result<(), ZipStreamError> {
        if self.options.operation_mode == OperationMode::SimulateStrict {
            return Err(ZipStreamError::SimulationFileUnknown);
        }
        let header_meta = if entry.zero_header {
            PrecalculatedMeta::default()
        } else {
            meta.ok_or_else(|| invalid("precalculated", "required when zero headers are disabled"))?
        };
        if let Some(meta) = meta {
            self.check_size(meta.uncompressed_size)?;
            entry.options.validate_exact(meta.uncompressed_size)?;
        }
        let offset = self.offset;
        let header = entry.header(offset, self.options.enable_zip64);
        let local = header.layout(header_meta, true)?;
        self.offset = add(self.offset, header.local_size(&local), "local header")?;
        if !self.simulating() {
            header.local(out, &local, header_meta);
        }
        let payload = entry.processor();
        self.active = Some(ActiveEntry {
            prepared: entry,
            meta,
            payload,
            offset,
            local,
        });
        Ok(())
    }

    /// Processes a payload chunk as in PHP's `ZipStream::addFileFromStream`.
    /// Bytes beyond PHP's `maxSize` or `exactSize` are ignored.
    pub fn write_entry_data(&mut self, data: &[u8], out: &mut Vec<u8>) -> Result<(), ZipStreamError> {
        if self.closed {
            return Err(ZipStreamError::AlreadyFinished);
        }
        let Some(mut entry) = self.active.take() else {
            return Err(invalid("entry", "no active entry"));
        };
        let checkpoint = out.len();
        let result = self.write_data(&mut entry, data, out);
        if result.is_ok() {
            self.active = Some(entry);
        } else {
            out.truncate(checkpoint);
            self.abort();
        }
        result
    }

    fn write_data(
        &mut self,
        entry: &mut ActiveEntry,
        data: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), ZipStreamError> {
        let count = (data.len() as u64).min(entry.prepared.read_cap() - entry.payload.size());
        let size = add(entry.payload.size(), count, "entry size")?;
        self.check_size(size)?;
        let emit = !self.simulating();
        if entry.prepared.method == CompressionMethod::Deflate {
            self.scratch.resize(self.options.limits.chunk_size, 0);
        }
        for chunk in data[..count as usize].chunks(self.options.limits.chunk_size) {
            let before = entry.payload.compressed_size;
            entry.payload.push(chunk, &mut self.scratch, |bytes| {
                if emit {
                    out.extend_from_slice(bytes);
                }
            })?;
            self.check_compressed(entry.payload.compressed_size)?;
            self.offset = add(
                self.offset,
                entry.payload.compressed_size - before,
                "archive payload",
            )?;
        }
        Ok(())
    }

    fn check_compressed(&self, size: u64) -> Result<(), ZipStreamError> {
        if !self.options.enable_zip64 && size >= MAX_32 {
            return Err(ZipStreamError::Overflow {
                context: "compressed entry size",
            });
        }
        Ok(())
    }

    /// Completes the active entry, including PHP's optional data descriptor.
    pub fn finish_entry(&mut self, out: &mut Vec<u8>) -> Result<(), ZipStreamError> {
        self.finish_entry_with_metadata(out).map(|_| ())
    }

    /// Completes the entry and returns the CRC and sizes, including in PHP's lax simulation mode.
    /// This metadata can be used to replay the same payload with zero headers disabled.
    pub fn finish_entry_with_metadata(
        &mut self,
        out: &mut Vec<u8>,
    ) -> Result<PrecalculatedMeta, ZipStreamError> {
        if self.closed {
            return Err(ZipStreamError::AlreadyFinished);
        }
        let Some(entry) = self.active.take() else {
            return Err(invalid("entry", "no active entry"));
        };
        let checkpoint = out.len();
        let result = self.finish_active(entry, out);
        if result.is_err() {
            out.truncate(checkpoint);
            self.abort();
        }
        result
    }

    fn finish_active(
        &mut self,
        entry: ActiveEntry,
        out: &mut Vec<u8>,
    ) -> Result<PrecalculatedMeta, ZipStreamError> {
        let emit = !self.simulating();
        let before = entry.payload.compressed_size;
        entry.prepared.options.validate_exact(entry.payload.size())?;
        if entry.prepared.method == CompressionMethod::Deflate {
            self.scratch.resize(self.options.limits.chunk_size, 0);
        }
        let meta = entry.payload.finish(&mut self.scratch, |bytes| {
            if emit {
                out.extend_from_slice(bytes);
            }
        })?;
        if let Some(expected) = entry.meta
            && meta != expected
        {
            if meta.uncompressed_size != expected.uncompressed_size {
                return Err(ZipStreamError::FileSizeIncorrect {
                    expected: expected.uncompressed_size,
                    actual: meta.uncompressed_size,
                });
            }
            return Err(invalid("precalculated", "payload metadata changed"));
        }
        self.offset = add(self.offset, meta.compressed_size - before, "archive payload")?;
        let header = entry.prepared.header(entry.offset, self.options.enable_zip64);
        if entry.prepared.zero_header {
            self.offset = add(self.offset, entry.local.descriptor_size(), "data descriptor")?;
            if emit {
                entry.local.descriptor(out, meta);
            }
        }
        self.record_central(&header, &entry.local, meta)?;
        Ok(meta)
    }

    /// Writes a stored zero-length directory as in PHP's `ZipStream::addDirectory`.
    pub fn add_directory(
        &mut self,
        name: &str,
        options: &EntryOptions,
        out: &mut Vec<u8>,
    ) -> Result<(), ZipStreamError> {
        let entry = self.prepare(name, options, true)?;
        if self.simulating() {
            return self.record_virtual(entry, 0);
        }
        self.start_prepared(entry, Some(PrecalculatedMeta::default()), out)?;
        self.finish_entry(out)
    }

    /// Accounts for a known STORE source in PHP's simulation modes without reading it.
    pub fn simulate_known_entry(
        &mut self,
        name: &str,
        options: &EntryOptions,
        size: u64,
    ) -> Result<(), ZipStreamError> {
        let entry = self.prepare(name, options, false)?;
        self.record_virtual(entry, size)
    }

    pub(crate) fn record_virtual(&mut self, entry: Prepared, size: u64) -> Result<(), ZipStreamError> {
        if !self.simulating() {
            return Err(invalid("operation_mode", "size-only entries require simulation"));
        }
        if entry.method != CompressionMethod::Store {
            return Err(ZipStreamError::SimulationFileUnknown);
        }
        let size = size.min(entry.read_cap());
        entry.options.validate_exact(size)?;
        self.record_measured(
            entry,
            PrecalculatedMeta {
                crc32: 0,
                compressed_size: size,
                uncompressed_size: size,
            },
        )
    }

    pub(crate) fn record_measured(
        &mut self,
        entry: Prepared,
        meta: PrecalculatedMeta,
    ) -> Result<(), ZipStreamError> {
        let header = entry.header(self.offset, self.options.enable_zip64);
        let local = header.layout(
            if entry.zero_header {
                PrecalculatedMeta::default()
            } else {
                meta
            },
            true,
        )?;
        let descriptor = if entry.zero_header {
            local.descriptor_size()
        } else {
            0
        };
        let next = add(self.offset, header.local_size(&local), "local header")?;
        let next = add(next, meta.compressed_size, "archive payload")?;
        let next = add(next, descriptor, "data descriptor")?;
        self.record_central(&header, &local, meta)?;
        self.offset = next;
        Ok(())
    }

    fn record_central(
        &mut self,
        header: &EntryHeader<'_>,
        local: &Layout,
        meta: PrecalculatedMeta,
    ) -> Result<(), ZipStreamError> {
        let total = self.check_size(meta.uncompressed_size)?;
        let layout = header.layout(meta, false)?;
        let size = add(
            self.central_size,
            header.central_size(&layout),
            "central directory size",
        )?;
        self.options
            .limits
            .check_metadata_size(size, self.options.comment.len())?;
        if !self.simulating() {
            self.central.push(header.central(&layout, local, meta));
        }
        self.central_size = size;
        self.total_input = total;
        self.count += 1;
        Ok(())
    }

    /// Appends the central directory and returns the archive length, as in PHP's `ZipStream::finish`.
    pub fn finish(&mut self, out: &mut Vec<u8>) -> Result<u64, ZipStreamError> {
        self.finish_to(|bytes| {
            out.extend_from_slice(bytes);
            Ok(())
        })
    }

    pub(crate) fn archive_size(&self) -> Result<u64, ZipStreamError> {
        self.ensure_idle()?;
        self.end_records()?.total()
    }

    fn end_records(&self) -> Result<EndRecords<'_>, ZipStreamError> {
        EndRecords::new(
            self.count,
            self.offset,
            self.central_size,
            self.options.enable_zip64,
            &self.options.comment,
        )
    }

    pub(crate) fn finish_to(
        &mut self,
        mut write: impl FnMut(&[u8]) -> std::io::Result<()>,
    ) -> Result<u64, ZipStreamError> {
        let (total, records) = self.finish_chunks()?;
        for record in records {
            write(&record)?;
        }
        Ok(total)
    }

    /// Finishes PHP's `ZipStream::finish` and yields each central directory record and the end
    /// record separately for streaming sinks.
    pub fn finish_chunks(&mut self) -> Result<(u64, impl Iterator<Item = Vec<u8>> + use<>), ZipStreamError> {
        self.ensure_idle()?;
        self.closed = true;
        let end = self.end_records()?;
        let total = end.total()?;
        let trailer = if self.simulating() {
            None
        } else {
            let mut trailer = Vec::new();
            end.emit(&mut trailer);
            Some(trailer)
        };
        Ok((
            total,
            std::mem::take(&mut self.central).into_iter().chain(trailer),
        ))
    }
}
