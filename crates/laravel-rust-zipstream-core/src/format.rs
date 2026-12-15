use crate::{CompressionMethod, DosDateTime, ZipStreamError, encoder::PrecalculatedMeta, error::add};

const VERSION_MADE_BY: u16 = 0x0603;
const VERSION_ZIP64: u16 = 45;
const EFS: u16 = 0x0800;
const ZERO_HEADER: u16 = 0x0008;
const EXTERNAL_FILE_ATTRIBUTES: u32 = 32;
pub(crate) const MAX_32: u64 = u32::MAX as u64;
pub(crate) const MAX_16: u64 = u16::MAX as u64;

fn u16_le(out: &mut Vec<u8>, value: u16) {
    out.extend(value.to_le_bytes());
}

fn u32_le(out: &mut Vec<u8>, value: u32) {
    out.extend(value.to_le_bytes());
}

fn u64_le(out: &mut Vec<u8>, value: u64) {
    out.extend(value.to_le_bytes());
}

pub(crate) struct EntryHeader<'a> {
    pub name: &'a str,
    pub comment: &'a str,
    pub time: DosDateTime,
    pub method: CompressionMethod,
    pub zero_header: bool,
    pub zip64: bool,
    pub offset: u64,
}

pub(crate) struct Layout {
    fields: [Option<u64>; 3],
    version: u16,
}

impl Layout {
    fn extra_size(&self) -> usize {
        let count = self.fields.iter().flatten().count();
        if count == 0 { 0 } else { 4 + 8 * count }
    }

    fn emit_extra(&self, out: &mut Vec<u8>) {
        let size = self.extra_size();
        if size != 0 {
            u16_le(out, 0x0001);
            u16_le(out, (size - 4) as u16);
            for &value in self.fields.iter().flatten() {
                u64_le(out, value);
            }
        }
    }

    pub(crate) fn descriptor_size(&self) -> u64 {
        if self.version == VERSION_ZIP64 { 24 } else { 16 }
    }

    pub(crate) fn descriptor(&self, out: &mut Vec<u8>, meta: PrecalculatedMeta) {
        u32_le(out, 0x0807_4b50);
        u32_le(out, meta.crc32);
        if self.version == VERSION_ZIP64 {
            u64_le(out, meta.compressed_size);
            u64_le(out, meta.uncompressed_size);
        } else {
            u32_le(out, meta.compressed_size as u32);
            u32_le(out, meta.uncompressed_size as u32);
        }
    }
}

impl EntryHeader<'_> {
    pub(crate) fn layout(&self, meta: PrecalculatedMeta, local: bool) -> Result<Layout, ZipStreamError> {
        let force = local && self.zero_header && self.zip64;
        let fields = [
            (force || meta.uncompressed_size > MAX_32).then_some(meta.uncompressed_size),
            (force || meta.compressed_size > MAX_32).then_some(meta.compressed_size),
            (self.offset > MAX_32).then_some(self.offset),
        ];
        let needs_zip64 = fields.iter().any(Option::is_some);
        if needs_zip64 && !self.zip64 {
            return Err(ZipStreamError::Overflow { context: "ZIP entry" });
        }
        let version = if needs_zip64 {
            VERSION_ZIP64
        } else {
            match self.method {
                CompressionMethod::Store => 10,
                CompressionMethod::Deflate => 20,
            }
        };
        Ok(Layout { fields, version })
    }

    pub(crate) fn local_size(&self, layout: &Layout) -> u64 {
        (30 + self.name.len() + layout.extra_size() + 4) as u64
    }

    pub(crate) fn central_size(&self, layout: &Layout) -> u64 {
        (46 + self.name.len() + layout.extra_size() + self.comment.len()) as u64
    }

    fn common(&self, out: &mut Vec<u8>, version: u16, meta: PrecalculatedMeta, layout: &Layout) {
        u16_le(out, version);
        u16_le(out, EFS | if self.zero_header { ZERO_HEADER } else { 0 });
        u16_le(out, self.method as u16);
        u16_le(out, self.time.dos_time);
        u16_le(out, self.time.dos_date);
        u32_le(out, meta.crc32);
        u32_le(
            out,
            if layout.fields[1].is_some() {
                u32::MAX
            } else {
                meta.compressed_size as u32
            },
        );
        u32_le(
            out,
            if layout.fields[0].is_some() {
                u32::MAX
            } else {
                meta.uncompressed_size as u32
            },
        );
        u16_le(out, self.name.len() as u16);
    }

    pub(crate) fn local(&self, out: &mut Vec<u8>, layout: &Layout, meta: PrecalculatedMeta) {
        u32_le(out, 0x0403_4b50);
        self.common(out, layout.version, meta, layout);
        u16_le(out, (layout.extra_size() + 4) as u16);
        out.extend(self.name.as_bytes());
        layout.emit_extra(out);
        u16_le(out, 0x5653);
        u16_le(out, 0);
    }

    pub(crate) fn central(&self, layout: &Layout, local: &Layout, meta: PrecalculatedMeta) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.central_size(layout) as usize);
        u32_le(&mut out, 0x0201_4b50);
        u16_le(&mut out, VERSION_MADE_BY);
        self.common(&mut out, local.version, meta, layout);
        u16_le(&mut out, layout.extra_size() as u16);
        u16_le(&mut out, self.comment.len() as u16);
        u16_le(&mut out, 0);
        u16_le(&mut out, 0);
        u32_le(&mut out, EXTERNAL_FILE_ATTRIBUTES);
        u32_le(&mut out, self.offset.min(MAX_32) as u32);
        out.extend(self.name.as_bytes());
        layout.emit_extra(&mut out);
        out.extend(self.comment.as_bytes());
        out
    }
}

pub(crate) struct EndRecords<'a> {
    entries: u64,
    offset: u64,
    size: u64,
    central_end: u64,
    zip64: bool,
    comment: &'a str,
}

impl<'a> EndRecords<'a> {
    pub(crate) fn new(
        entries: u64,
        offset: u64,
        size: u64,
        enabled: bool,
        comment: &'a str,
    ) -> Result<Self, ZipStreamError> {
        let zip64 = entries >= MAX_16 || offset > MAX_32 || size > MAX_32;
        if zip64 && !enabled {
            return Err(ZipStreamError::Overflow {
                context: "central directory",
            });
        }
        let central_end = add(offset, size, "end of central directory")?;
        Ok(Self {
            entries,
            offset,
            size,
            central_end,
            zip64,
            comment,
        })
    }

    pub(crate) fn total(&self) -> Result<u64, ZipStreamError> {
        add(
            self.central_end,
            22 + self.comment.len() as u64 + if self.zip64 { 76 } else { 0 },
            "archive size",
        )
    }

    pub(crate) fn emit(&self, out: &mut Vec<u8>) {
        if self.zip64 {
            u32_le(out, 0x0606_4b50);
            u64_le(out, 44);
            u16_le(out, VERSION_MADE_BY);
            u16_le(out, VERSION_ZIP64);
            u32_le(out, 0);
            u32_le(out, 0);
            u64_le(out, self.entries);
            u64_le(out, self.entries);
            u64_le(out, self.size);
            u64_le(out, self.offset);
            u32_le(out, 0x0706_4b50);
            u32_le(out, 0);
            u64_le(out, self.central_end);
            u32_le(out, 1);
        }

        u32_le(out, 0x0605_4b50);
        u16_le(out, 0);
        u16_le(out, 0);
        let entries = self.entries.min(MAX_16) as u16;
        u16_le(out, entries);
        u16_le(out, entries);
        u32_le(out, self.size.min(MAX_32) as u32);
        u32_le(out, self.offset.min(MAX_32) as u32);
        u16_le(out, self.comment.len() as u16);
        out.extend(self.comment.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip64_entry_records_encode_large_sizes_and_offset() -> Result<(), ZipStreamError> {
        let size = MAX_32 + 1;
        let meta = PrecalculatedMeta {
            crc32: 7,
            compressed_size: size,
            uncompressed_size: size + 1,
        };
        let header = EntryHeader {
            name: "x",
            comment: "",
            time: DosDateTime {
                dos_time: 0,
                dos_date: 33,
            },
            method: CompressionMethod::Store,
            zero_header: false,
            zip64: true,
            offset: size + 2,
        };
        let local = header.layout(meta, true)?;
        let central = header.layout(meta, false)?;
        let mut local_record = Vec::new();
        header.local(&mut local_record, &local, meta);
        let central_record = header.central(&central, &local, meta);
        assert_eq!(&local_record[4..6], &VERSION_ZIP64.to_le_bytes());
        assert_eq!(&local_record[18..26], &[0xff; 8]);
        assert_eq!(&central_record[6..8], &VERSION_ZIP64.to_le_bytes());
        assert_eq!(&central_record[20..28], &[0xff; 8]);
        assert_eq!(&central_record[42..46], &[0xff; 4]);
        for extra in [&local_record[31..59], &central_record[47..75]] {
            assert_eq!(&extra[..4], &[1, 0, 24, 0]);
            assert_eq!(&extra[4..12], &(size + 1).to_le_bytes());
            assert_eq!(&extra[12..20], &size.to_le_bytes());
            assert_eq!(&extra[20..28], &(size + 2).to_le_bytes());
        }
        let mut descriptor = Vec::new();
        local.descriptor(&mut descriptor, meta);
        assert_eq!(descriptor.len(), 24);
        assert_eq!(&descriptor[..4], &0x0807_4b50_u32.to_le_bytes());
        assert_eq!(&descriptor[8..16], &size.to_le_bytes());
        assert_eq!(&descriptor[16..24], &(size + 1).to_le_bytes());
        Ok(())
    }

    #[test]
    fn zip64_end_records_encode_large_central_directory() -> Result<(), ZipStreamError> {
        let offset = MAX_32 + 1;
        let size = MAX_32 + 2;
        let end = EndRecords::new(1, offset, size, true, "comment")?;
        let mut bytes = Vec::new();
        end.emit(&mut bytes);
        assert_eq!(end.total()?, offset + size + 105);
        assert_eq!(&bytes[40..48], &size.to_le_bytes());
        assert_eq!(&bytes[48..56], &offset.to_le_bytes());
        assert_eq!(&bytes[64..72], &(offset + size).to_le_bytes());
        assert_eq!(&bytes[88..96], &[0xff; 8]);
        assert!(matches!(
            EndRecords::new(1, offset, 0, false, ""),
            Err(ZipStreamError::Overflow { .. })
        ));
        assert!(matches!(
            EndRecords::new(1, 0, size, false, ""),
            Err(ZipStreamError::Overflow { .. })
        ));
        Ok(())
    }
}
