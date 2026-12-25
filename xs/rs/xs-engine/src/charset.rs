//! `--iconv`: names between this side's charset and the wire's, which is UTF-8, through the
//! system's `iconv`. Without the option names are bytes, and nothing here runs.
//!
//! A name that cannot be converted is that file's error (exit 23), and it is left out, by
//! the sender or the receiver.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::io;

use xs_wire::OutputEvent;

use crate::protocol::Options;

#[cfg_attr(target_os = "macos", link(name = "iconv"))]
extern "C" {
    fn iconv_open(to: *const c_char, from: *const c_char) -> *mut c_void;
    fn iconv(
        cd: *mut c_void,
        input: *mut *mut c_char,
        in_left: *mut usize,
        output: *mut *mut c_char,
        out_left: *mut usize,
    ) -> usize;
    fn iconv_close(cd: *mut c_void) -> c_int;
}

const WIRE: &[u8] = b"UTF-8";

struct Converter(*mut c_void);

impl Converter {
    fn open(from: &[u8], to: &[u8]) -> Option<Converter> {
        let (from, to) = (CString::new(from).ok()?, CString::new(to).ok()?);
        // SAFETY: both names are NUL-terminated and live through the call.
        let cd = unsafe { iconv_open(to.as_ptr(), from.as_ptr()) };
        (cd as isize != -1).then_some(Converter(cd))
    }

    fn convert(&self, text: &[u8]) -> io::Result<Vec<u8>> {
        let mut out = vec![0u8; text.len() * 4 + 16];
        let mut input = text.as_ptr() as *mut c_char;
        let mut in_left = text.len();
        let mut output = out.as_mut_ptr().cast::<c_char>();
        let mut out_left = out.len();
        // SAFETY: the first call puts the descriptor in its initial state; the second reads
        // `in_left` bytes of `text` (iconv does not write through its input) and writes at
        // most `out_left` into `out`.
        let result = unsafe {
            iconv(self.0, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            let result = iconv(self.0, &mut input, &mut in_left, &mut output, &mut out_left);
            // Back to the initial shift state, for charsets that have one.
            if result != usize::MAX {
                iconv(self.0, std::ptr::null_mut(), std::ptr::null_mut(), &mut output, &mut out_left);
            }
            result
        };
        if result == usize::MAX {
            return Err(io::Error::last_os_error());
        }
        // Some systems put something like it in place of what the charset has no way to write:
        // two names could become one.
        if result > 0 {
            return Err(io::Error::from_raw_os_error(libc::EILSEQ));
        }
        out.truncate(out.len() - out_left);
        Ok(out)
    }
}

impl Drop for Converter {
    fn drop(&mut self) {
        // SAFETY: opened by `open` and closed once.
        unsafe { iconv_close(self.0) };
    }
}

type Pair = (Vec<u8>, Vec<u8>);

thread_local! {
    static OPEN: RefCell<HashMap<Pair, Option<Converter>>> = RefCell::new(HashMap::new());
}

fn convert(from: &[u8], to: &[u8], text: &[u8]) -> io::Result<Vec<u8>> {
    OPEN.with(|open| {
        let mut open = open.borrow_mut();
        let converter = open.entry((from.to_vec(), to.to_vec())).or_insert_with(|| Converter::open(from, to));
        match converter {
            Some(converter) => converter.convert(text),
            None => Err(io::Error::from(io::ErrorKind::Unsupported)),
        }
    })
}

/// The charset `name` stands for: `.` is the locale's.
pub fn resolve(name: &[u8]) -> Vec<u8> {
    if name != b"." && !name.is_empty() {
        return name.to_vec();
    }
    // SAFETY: `setlocale` runs before any other thread reads the locale (both callers settle
    // the options first), and `nl_langinfo` returns a string that lives until the next call.
    unsafe {
        libc::setlocale(libc::LC_CTYPE, c"".as_ptr());
        CStr::from_ptr(libc::nl_langinfo(libc::CODESET)).to_bytes().to_vec()
    }
}

/// Whether names can be converted at all; rsync's words when not (exit 4).
pub fn check(charset: &[u8]) -> Result<(), String> {
    if Converter::open(charset, WIRE).is_some() && Converter::open(WIRE, charset).is_some() {
        Ok(())
    } else {
        Err(format!("iconv_open(\"UTF-8\", \"{}\") failed", String::from_utf8_lossy(charset)))
    }
}

/// A name of this side's for the wire.
pub fn to_wire<'t>(opts: &Options, text: &'t [u8]) -> io::Result<Cow<'t, [u8]>> {
    match &opts.iconv {
        Some(charset) if !text.is_empty() => convert(charset, WIRE, text).map(Cow::Owned),
        _ => Ok(Cow::Borrowed(text)),
    }
}

/// [`to_wire`] for what only the output shows: unconverted when it cannot be.
pub fn to_wire_or_same<'t>(opts: &Options, text: &'t [u8]) -> Cow<'t, [u8]> {
    to_wire(opts, text).unwrap_or(Cow::Borrowed(text))
}

/// A path from the wire in this side's charset, name by name. One it has no way to write
/// stays as it came.
pub fn from_wire(opts: &Options, text: Vec<u8>) -> Vec<u8> {
    let Some(charset) = &opts.iconv else { return text };
    let mut out = Vec::with_capacity(text.len());
    for (index, name) in text.split(|&byte| byte == b'/').enumerate() {
        if index > 0 {
            out.push(b'/');
        }
        match convert(WIRE, charset, name) {
            Ok(name) => out.extend(name),
            Err(_) => out.extend(name),
        }
    }
    out
}

/// Whether this side can write the name, or what a link points to, that it was sent as `text`;
/// if not, that is said, of `name`.
pub fn writable(opts: &Options, what: &str, name: &[u8], text: &[u8]) -> bool {
    let Some(charset) = &opts.iconv else { return true };
    match convert(WIRE, charset, text) {
        Ok(_) => true,
        Err(error) => {
            cannot("receiver", what, name, &error);
            false
        }
    }
}

pub fn cannot(side: &str, what: &str, name: &[u8], error: &io::Error) {
    crate::errors::report(
        crate::errors::PARTIAL,
        &format!(
            "[{side}] cannot convert {what}: {} ({})",
            String::from_utf8_lossy(&crate::output::escape_name(name, false)),
            crate::errors::describe(error)
        ),
    );
}

/// The charset the far side names its files in, which the client uses for the paths and lists
/// it hands over whole. None when only the far side can tell (`.`), or nothing is converted.
pub fn far(opts: &Options) -> Option<(&[u8], &[u8])> {
    let far = opts.peer_iconv.as_deref().filter(|far| *far != b"." && !far.is_empty())?;
    Some((opts.iconv.as_deref()?, far))
}

/// The far side's names from this side's, and back: what a client does for the paths and
/// lists it hands over or is handed whole.
pub fn between(from: &[u8], to: &[u8], text: &[u8]) -> Vec<u8> {
    convert(from, to, text).unwrap_or_else(|_| text.to_vec())
}

/// An output event's names, on their way out or in.
pub fn event_to_wire(opts: &Options, mut event: OutputEvent) -> OutputEvent {
    if opts.iconv.is_some() {
        for name in [&mut event.path, &mut event.source, &mut event.target] {
            *name = to_wire_or_same(opts, name).into_owned();
        }
    }
    event
}

pub fn event_from_wire(opts: &Options, mut event: OutputEvent) -> OutputEvent {
    if let Some(charset) = &opts.iconv {
        for name in [&mut event.path, &mut event.source, &mut event.target] {
            *name = between(WIRE, charset, name);
        }
    }
    event
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_go_through_utf8_and_back() {
        let latin = Options { iconv: Some(b"ISO-8859-1".to_vec()), ..Options::default() };
        let wire = to_wire(&latin, b"caf\xe9").unwrap().into_owned();
        assert_eq!(wire, "caf\u{e9}".as_bytes());
        assert_eq!(from_wire(&latin, wire), b"caf\xe9");
        let utf8 = Options { iconv: Some(b"UTF-8".to_vec()), ..Options::default() };
        assert!(to_wire(&utf8, b"caf\xe9").is_err());
        let plain = Options::default();
        assert_eq!(to_wire(&plain, b"caf\xe9").unwrap().as_ref(), b"caf\xe9");
        assert!(check(b"no-such-charset").is_err() && check(b"latin1").is_ok());
        assert_eq!(between(b"latin1", b"UTF-8", b"\xe9"), "\u{e9}".as_bytes());
    }
}
