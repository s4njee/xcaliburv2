//! WIN-C01. Private Windows preview index. This only reads and writes cache
//! bytes. The Windows media walker still needs its own no-recall implementation.

use super::{Cache, Cached, Item, media};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
};
use xx_core::{dirs, path_codec, windows_path::validate_persisted_path};

const FILE: &str = "gallery.windows-v2.idx";
const MAGIC: &[u8] = b"xxgallery2\n";
const FRAME_BYTES: usize = 4 + 8 + 8 + 8 + 1;
const MAX_BYTES: usize = 128 * 1024 * 1024;

impl Cache {
    /// An absent, obsolete or damaged index is a cache miss, never a partial hit.
    pub fn load_in(dir: &Path) -> Self {
        let Ok(file) = fs::File::open(dir.join(FILE)) else {
            return Self::default();
        };
        let mut bytes = Vec::new();
        if file
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() > MAX_BYTES
        {
            return Self::default();
        }
        decode(&bytes).unwrap_or_default()
    }

    pub fn load_default() -> io::Result<Self> {
        Ok(Self::load_in(&dirs::windows::cache_dir()?))
    }

    pub fn save_default(items: &[Item]) -> io::Result<()> {
        Self::save_in(&dirs::windows::cache_dir()?, items)
    }

    /// Stage a complete index under its private name. A failed save leaves the old file intact.
    pub fn save_in(dir: &Path, items: &[Item]) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let mut staged = tempfile::NamedTempFile::new_in(dir)?;
        {
            let mut out = BufWriter::new(staged.as_file_mut());
            let mut size = MAGIC.len();
            let mut seen = HashSet::new();
            out.write_all(MAGIC)?;
            for item in items {
                validate_persisted_path(&item.path)?;
                if media(&item.path) != Some(item.video) || !seen.insert(&item.path) {
                    return Err(invalid("Invalid or duplicate Windows Gallery entry"));
                }
                let path = path_codec::encode(item.path.as_os_str())
                    .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
                size += FRAME_BYTES + path.len();
                if size > MAX_BYTES {
                    return Err(invalid("Windows Gallery index exceeds the size limit"));
                }
                let path_len = u32::try_from(path.len())
                    .map_err(|_| invalid("Gallery path token is too large"))?;
                out.write_all(&path_len.to_le_bytes())?;
                out.write_all(&path)?;
                out.write_all(&item.size.to_le_bytes())?;
                out.write_all(&item.mtime.to_le_bytes())?;
                out.write_all(&item.taken.to_le_bytes())?;
                let state = match item.online_only {
                    true => 2,
                    false => u8::from(item.dated),
                };
                out.write_all(&[state])?;
            }
            out.flush()?;
        }
        staged.as_file().sync_all()?;
        staged.persist(dir.join(FILE)).map_err(|err| err.error)?;
        Ok(())
    }
}

fn decode(bytes: &[u8]) -> Option<Cache> {
    let mut rest = bytes.strip_prefix(MAGIC)?;
    let mut map = HashMap::new();
    while !rest.is_empty() {
        let (len, after_length) = rest.split_first_chunk::<4>()?;
        let (path, meta) = after_length.split_at_checked(u32::from_le_bytes(*len) as usize)?;
        let path = PathBuf::from(path_codec::decode(path).ok()?);
        validate_persisted_path(&path).ok()?;
        media(&path)?;
        let (size, meta) = meta.split_first_chunk::<8>()?;
        let (mtime, meta) = meta.split_first_chunk::<8>()?;
        let (taken, meta) = meta.split_first_chunk::<8>()?;
        let (&state, next) = meta.split_first()?;
        if state > 2
            || map
                .insert(
                    path,
                    Cached {
                        size: u64::from_le_bytes(*size),
                        mtime: i64::from_le_bytes(*mtime),
                        taken: i64::from_le_bytes(*taken),
                        dated: state == 1,
                        online_only: state == 2,
                    },
                )
                .is_some()
        {
            return None;
        }
        rest = next;
    }
    Some(Cache { map })
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
