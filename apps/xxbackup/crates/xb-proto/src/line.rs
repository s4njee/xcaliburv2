use serde::Serialize;
use serde::de::DeserializeOwned;
use std::io::{self, BufRead, Read, Write};

/// Longer lines are refused before they fill the memory.
pub const MAX_LINE: usize = 1 << 20;

/// `None` when the other side is done. The inner error is a line that makes no
/// sense, after which the next one can be read.
pub fn read_line<T: DeserializeOwned>(
    input: &mut impl BufRead,
) -> io::Result<Option<serde_json::Result<T>>> {
    let mut line = Vec::new();
    let read = input
        .take(MAX_LINE as u64 + 1)
        .read_until(b'\n', &mut line)?;
    if read == 0 {
        return Ok(None);
    }
    if line.pop() != Some(b'\n') {
        let (kind, message) = if read > MAX_LINE {
            (io::ErrorKind::InvalidData, "the line is too long")
        } else {
            (io::ErrorKind::UnexpectedEof, "the line is cut off")
        };
        return Err(io::Error::new(kind, message));
    }
    Ok(Some(serde_json::from_slice(&line)))
}

pub fn write_line(output: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    output.write_all(&line)?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Line, Message};
    use proptest::prelude::*;

    #[test]
    fn long_and_cut_lines_are_errors() {
        let long = vec![b'1'; MAX_LINE + 10];
        let error = read_line::<u64>(&mut &long[..]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        let error = read_line::<u64>(&mut &b"12"[..]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        let mut two = &b"x\n12\n"[..];
        assert!(read_line::<u64>(&mut two).unwrap().unwrap().is_err());
        assert_eq!(read_line::<u64>(&mut two).unwrap().unwrap().unwrap(), 12);
        assert!(read_line::<u64>(&mut two).unwrap().is_none());
    }

    proptest! {
        #[test]
        fn any_bytes_can_be_read(bytes: Vec<u8>) {
            let _ = read_line::<Message>(&mut &bytes[..]);
            let _ = read_line::<Line>(&mut &bytes[..]);
        }
    }
}
