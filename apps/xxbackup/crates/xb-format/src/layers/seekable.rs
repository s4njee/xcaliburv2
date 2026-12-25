use super::PartCodec;
use crate::{invalid, snapshot::Object};
use std::io::{self, Read, Seek, SeekFrom, Write};

const FRAME: usize = 1 << 20;
const BLOCK: usize = 1 << 17;
const TABLE_MAGIC: u32 = 0x184d_2a5e;
const FOOTER_MAGIC: u32 = 0x8f92_eab1;
/// Frames a thread compresses before its output is written. Several parts are
/// compressed at once, and each needs twice this for every processor.
const RUN: usize = 1;
const MAX_FRAMES: usize = 1 << 22;

pub(super) struct V1;

impl PartCodec for V1 {
    fn encode(&self, input: &mut dyn Read, output: &mut dyn Write, auto: bool) -> io::Result<()> {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let mut compressors = (0..threads)
            .map(|_| zstd::bulk::Compressor::new(3))
            .collect::<io::Result<Vec<_>>>()?;
        // Each compressor takes a run of frames. Frames are independent, so
        // the bytes do not depend on the number of threads.
        let mut batch = vec![0; threads * RUN * FRAME];
        let mut sizes = Vec::new();
        loop {
            let len = fill(input, &mut batch)?;
            if len == 0 {
                break;
            }
            if sizes.len() + len.div_ceil(FRAME) > MAX_FRAMES {
                return Err(invalid("too many zstd frames"));
            }
            let runs = std::thread::scope(|scope| {
                let workers: Vec<_> = batch[..len]
                    .chunks(RUN * FRAME)
                    .zip(&mut compressors)
                    .map(|(run, compressor)| scope.spawn(|| compress(run, compressor, auto)))
                    .collect();
                workers
                    .into_iter()
                    .map(|worker| worker.join().expect("compressing does not panic"))
                    .collect::<io::Result<Vec<_>>>()
            })?;
            for (bytes, frames) in runs {
                output.write_all(&bytes)?;
                sizes.extend(frames);
            }
            if len < batch.len() {
                break;
            }
        }
        if sizes.is_empty() {
            return Err(invalid("empty zstd part"));
        }
        output.write_all(&TABLE_MAGIC.to_le_bytes())?;
        output.write_all(&(sizes.len() as u32 * 8 + 9).to_le_bytes())?;
        for &(stored, decoded) in &sizes {
            output.write_all(&stored.to_le_bytes())?;
            output.write_all(&decoded.to_le_bytes())?;
        }
        output.write_all(&(sizes.len() as u32).to_le_bytes())?;
        output.write_all(&[0])?;
        output.write_all(&FOOTER_MAGIC.to_le_bytes())
    }

    fn open(&self, input: Box<dyn Object>) -> io::Result<Box<dyn Object>> {
        Ok(Box::new(Reader::open(input)?))
    }
}

fn fill(input: &mut dyn Read, buffer: &mut [u8]) -> io::Result<usize> {
    let mut len = 0;
    while len < buffer.len() {
        match input.read(&mut buffer[len..]) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(len)
}

/// The stored and the plain size of each frame.
type FrameSizes = Vec<(u32, u32)>;

/// Compress a run of frames. Returns the bytes and each (stored, decoded) size.
fn compress(
    run: &[u8],
    compressor: &mut zstd::bulk::Compressor<'_>,
    auto: bool,
) -> io::Result<(Vec<u8>, FrameSizes)> {
    let mut bytes = Vec::with_capacity(run.len());
    let mut sizes = Vec::with_capacity(RUN);
    for frame in run.chunks(FRAME) {
        let compressed = compressor.compress(frame)?;
        let size = if auto && compressed.len() * 100 > frame.len() * 97 {
            raw_frame(&mut bytes, frame)?
        } else {
            bytes.extend_from_slice(&compressed);
            compressed.len()
        };
        sizes.push((size as u32, frame.len() as u32));
    }
    Ok((bytes, sizes))
}

fn raw_frame(output: &mut dyn Write, bytes: &[u8]) -> io::Result<usize> {
    output.write_all(&0xfd2f_b528u32.to_le_bytes())?;
    // Single-segment frame with a four-byte content size and raw blocks.
    output.write_all(&[0xa0])?;
    output.write_all(&(bytes.len() as u32).to_le_bytes())?;
    let blocks = bytes.chunks(BLOCK);
    let count = blocks.len();
    for (i, block) in blocks.enumerate() {
        let header = (block.len() as u32) << 3 | u32::from(i + 1 == count);
        output.write_all(&header.to_le_bytes()[..3])?;
        output.write_all(block)?;
    }
    Ok(9 + bytes.len() + 3 * count)
}

fn number(input: &mut dyn Read) -> io::Result<u32> {
    let mut bytes = [0; 4];
    input.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

struct Frame {
    offset: u64,
    stored: usize,
    decoded: usize,
}

struct Reader {
    input: Box<dyn Object>,
    frames: Vec<Frame>,
    size: u64,
    pos: u64,
    cache: Option<(usize, Vec<u8>)>,
    decoder: zstd::bulk::Decompressor<'static>,
}

impl Reader {
    fn open(mut input: Box<dyn Object>) -> io::Result<Self> {
        let end = input.seek(SeekFrom::End(0))?;
        let footer = end
            .checked_sub(9)
            .ok_or_else(|| invalid("missing zstd seek table"))?;
        input.seek(SeekFrom::Start(footer))?;
        let count = number(&mut input)? as usize;
        let mut descriptor = [0];
        input.read_exact(&mut descriptor)?;
        if count == 0
            || count > MAX_FRAMES
            || descriptor[0] != 0
            || number(&mut input)? != FOOTER_MAGIC
        {
            return Err(invalid("invalid zstd seek footer"));
        }
        let table = footer
            .checked_sub(count as u64 * 8 + 8)
            .ok_or_else(|| invalid("truncated zstd seek table"))?;
        input.seek(SeekFrom::Start(table))?;
        if number(&mut input)? != TABLE_MAGIC || number(&mut input)? as usize != count * 8 + 9 {
            return Err(invalid("invalid zstd seek table header"));
        }
        let mut offset = 0;
        let mut size = 0;
        let mut frames = Vec::with_capacity(count);
        for i in 0..count {
            let stored = number(&mut input)? as usize;
            let decoded = number(&mut input)? as usize;
            if !(1..=FRAME).contains(&decoded)
                || (i + 1 != count && decoded != FRAME)
                || !(1..=zstd::zstd_safe::compress_bound(decoded)).contains(&stored)
                || offset + stored as u64 > table
            {
                return Err(invalid("invalid zstd seek frame size"));
            }
            frames.push(Frame {
                offset,
                stored,
                decoded,
            });
            offset += stored as u64;
            size += decoded as u64;
        }
        if offset != table {
            return Err(invalid("zstd seek table does not cover the stream"));
        }
        let mut decoder = zstd::bulk::Decompressor::new()?;
        decoder.set_parameter(zstd::zstd_safe::DParameter::WindowLogMax(20))?;
        Ok(Self {
            input,
            frames,
            size,
            pos: 0,
            cache: None,
            decoder,
        })
    }
}

impl Read for Reader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() || self.pos >= self.size {
            return Ok(0);
        }
        let index = (self.pos / FRAME as u64) as usize;
        if self.cache.as_ref().is_none_or(|(i, _)| *i != index) {
            let frame = &self.frames[index];
            self.input.seek(SeekFrom::Start(frame.offset))?;
            let mut bytes = vec![0; frame.stored];
            self.input.read_exact(&mut bytes)?;
            if zstd::zstd_safe::find_frame_compressed_size(&bytes) != Ok(bytes.len()) {
                return Err(invalid("zstd frame does not match seek table"));
            }
            let decoded = self.decoder.decompress(&bytes, frame.decoded)?;
            if decoded.len() != frame.decoded {
                return Err(invalid("decoded frame does not match seek table"));
            }
            self.cache = Some((index, decoded));
        }
        let offset = (self.pos % FRAME as u64) as usize;
        let mut bytes = &self.cache.as_ref().unwrap().1[offset..];
        let n = bytes.read(output)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Reader {
    fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
        self.pos = match target {
            SeekFrom::Start(pos) => Some(pos),
            SeekFrom::Current(delta) => self.pos.checked_add_signed(delta),
            SeekFrom::End(delta) => self.size.checked_add_signed(delta),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid decoded offset"))?;
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Metadata, PartReader, PartWriter, SealedPart};
    use std::io::Cursor;
    use std::ops::Range;
    use std::sync::{Arc, Mutex};

    struct Measured {
        input: Cursor<Vec<u8>>,
        reads: Arc<Mutex<Vec<Range<u64>>>>,
    }

    impl Read for Measured {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            let offset = self.input.position();
            let n = self.input.read(bytes)?;
            self.reads.lock().unwrap().push(offset..offset + n as u64);
            Ok(n)
        }
    }

    impl Seek for Measured {
        fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
            self.input.seek(target)
        }
    }

    #[test]
    fn auto_writes_raw_blocks_and_a_member_reads_only_its_two_frames() {
        let mut noise = vec![0; FRAME - 3072];
        let mut seed = 0x84a1_2543u32;
        for byte in &mut noise {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *byte = seed as u8;
        }
        let mut part: Option<SealedPart> = None;
        let mut writer = PartWriter::new(16 << 20, |sealed| {
            part = Some(sealed);
            Ok(())
        })
        .unwrap();
        writer
            .append("noise", Metadata::default(), noise.as_slice())
            .unwrap();
        let record = writer
            .append("selected", Metadata::default(), [83; 8192].as_slice())
            .unwrap();
        writer
            .append(
                "padding",
                Metadata::default(),
                vec![0; 3 * FRAME].as_slice(),
            )
            .unwrap();
        writer.finish().unwrap();

        let mut part = part.unwrap();
        let mut tar = Vec::new();
        part.tar.read_to_end(&mut tar).unwrap();
        let mut encoded = Vec::new();
        V1.encode(&mut tar.as_slice(), &mut encoded, true).unwrap();
        assert_eq!(zstd::stream::decode_all(encoded.as_slice()).unwrap(), tar);
        assert_eq!(encoded[4], 0xa0);
        assert_eq!(encoded[9] & 6, 0);
        let reads = Arc::new(Mutex::new(Vec::new()));
        let reader = Reader::open(Box::new(Measured {
            input: Cursor::new(encoded),
            reads: Arc::clone(&reads),
        }))
        .unwrap();
        assert!(reader.frames[1].stored < 1024);
        let offsets: Vec<_> = reader.frames.iter().map(|frame| frame.offset).collect();
        reads.lock().unwrap().clear();
        let mut reader = PartReader::from_index(reader, &part.sidecar, false).unwrap();
        assert!(reads.lock().unwrap().is_empty());
        let mut restored = Vec::new();
        reader
            .read_at(record.header_offset, 8192, &mut restored)
            .unwrap();
        assert_eq!(restored, [83; 8192]);
        let touched: Vec<_> = reads
            .lock()
            .unwrap()
            .iter()
            .map(|read| read.start)
            .collect();
        assert_eq!(touched, offsets[..2]);
    }

    #[test]
    fn rejects_a_seek_table_that_does_not_cover_its_frames() {
        let mut encoded = Vec::new();
        V1.encode(&mut [1; 512].as_slice(), &mut encoded, false)
            .unwrap();
        let size_entry = encoded.len() - 17;
        encoded[size_entry] -= 1;
        assert!(Reader::open(Box::new(Cursor::new(encoded))).is_err());
    }
}
