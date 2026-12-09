//! Chunked storage for millions of nodes: growing never copies or doubles what's there (a
//! `Vec` briefly holds twice its size while it grows; spike D0).

const CHUNK_BITS: u32 = 16;
const CHUNK: usize = 1 << CHUNK_BITS;

/// A vector of `T` in fixed 64 Ki-element chunks, indexed by `u32`.
#[derive(Debug, Clone)]
pub struct ChunkVec<T> {
    chunks: Vec<Vec<T>>,
    len: usize,
}

impl<T> Default for ChunkVec<T> {
    fn default() -> Self {
        Self {
            chunks: Vec::new(),
            len: 0,
        }
    }
}

impl<T: Copy + Default> ChunkVec<T> {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn push(&mut self, v: T) -> u32 {
        let i = self.len;
        self.set(i as u32, v);
        i as u32
    }

    /// Set element `i`, growing with defaults as needed (the scanner writes children at the
    /// indices its workers reserved, which can arrive out of order).
    pub fn set(&mut self, i: u32, v: T) {
        let i = i as usize;
        let (c, o) = (i >> CHUNK_BITS, i & (CHUNK - 1));
        while self.chunks.len() <= c {
            let mut chunk = Vec::with_capacity(CHUNK);
            chunk.resize(CHUNK, T::default());
            self.chunks.push(chunk);
        }
        self.chunks[c][o] = v;
        self.len = self.len.max(i + 1);
    }

    pub fn get(&self, i: u32) -> T {
        let i = i as usize;
        debug_assert!(i < self.len, "index {i} out of {}", self.len);
        self.chunks[i >> CHUNK_BITS][i & (CHUNK - 1)]
    }

    pub fn get_mut(&mut self, i: u32) -> &mut T {
        let i = i as usize;
        debug_assert!(i < self.len);
        &mut self.chunks[i >> CHUNK_BITS][i & (CHUNK - 1)]
    }

    /// Bytes held, including the unused tail of the last chunk.
    pub fn bytes(&self) -> usize {
        self.chunks.len() * CHUNK * std::mem::size_of::<T>()
    }
}

const NAME_CHUNK: usize = 4 << 20;

/// Names packed into 4 MiB byte chunks; a name never straddles two. Offsets are global byte
/// positions (`chunk × 4 MiB + offset`), so a `u32` addresses 4 GiB of names.
#[derive(Debug, Default, Clone)]
pub struct NameArena {
    chunks: Vec<Vec<u8>>,
}

impl NameArena {
    pub fn push(&mut self, name: &[u8]) -> u32 {
        let fits = self
            .chunks
            .last()
            .is_some_and(|c| c.len() + name.len() <= NAME_CHUNK);
        if !fits {
            self.chunks
                .push(Vec::with_capacity(NAME_CHUNK.max(name.len())));
        }
        let c = self.chunks.len() - 1;
        let chunk = &mut self.chunks[c];
        let off = c * NAME_CHUNK + chunk.len();
        chunk.extend_from_slice(name);
        u32::try_from(off).expect("4 GiB of names")
    }

    pub fn get(&self, off: u32, len: u16) -> &[u8] {
        let off = off as usize;
        let (c, o) = (off / NAME_CHUNK, off % NAME_CHUNK);
        &self.chunks[c][o..o + len as usize]
    }

    pub fn bytes(&self) -> usize {
        self.chunks.iter().map(Vec::capacity).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_vec_sets_out_of_order_and_across_chunks() {
        let mut v: ChunkVec<u64> = ChunkVec::default();
        v.set(70_000, 7);
        v.set(3, 3);
        assert_eq!(v.len(), 70_001);
        assert_eq!((v.get(70_000), v.get(3), v.get(10)), (7, 3, 0));
        *v.get_mut(3) += 1;
        assert_eq!(v.get(3), 4);
        assert_eq!(v.push(9), 70_001);
    }

    #[test]
    fn names_never_straddle_chunks() {
        let mut a = NameArena::default();
        let big = vec![b'x'; NAME_CHUNK - 3];
        let first = a.push(&big);
        let second = a.push(b"hello");
        assert_eq!(a.get(first, 0), b"");
        assert_eq!(a.get(second, 5), b"hello");
        assert_eq!(second as usize, NAME_CHUNK, "moved to the next chunk");
    }
}
