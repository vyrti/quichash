//! Lossless storage of file paths in text database rows.
//!
//! File names are arbitrary bytes on Unix and arbitrary UTF-16 code units on
//! Windows, so a path is not always valid UTF-8. Writers keep such paths
//! intact instead of replacing the invalid parts with U+FFFD, and readers
//! treat every line as bytes so the original name comes back unchanged.
//!
//! QuicHash rows whose path is not valid UTF-8, or contains a line break, are
//! marked with a leading `\` (the GNU coreutils convention) and their path
//! field uses the escapes `\\`, `\n`, `\r` and `\xHH`. Hashdeep rows store the
//! path bytes unchanged, which is what hashdeep itself does.
//!
//! On Windows the bytes of a path are its WTF-8 encoding, so an unpaired
//! surrogate survives the round trip as well.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};

/// Read one line as raw bytes into `buf`, without its `\n` or `\r\n` ending.
///
/// Returns `Ok(false)` at the end of the input.
pub(crate) fn read_line_bytes<R: BufRead + ?Sized>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> io::Result<bool> {
    buf.clear();
    if reader.read_until(b'\n', buf)? == 0 {
        return Ok(false);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(true)
}

/// One database line, viewable as text while keeping its original bytes.
pub(crate) struct RawLine<'a> {
    bytes: &'a [u8],
    text: Cow<'a, str>,
}

impl<'a> RawLine<'a> {
    /// Wrap the bytes of one line, without its line ending.
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        let text = match std::str::from_utf8(bytes) {
            Ok(text) => Cow::Borrowed(text),
            Err(_) => {
                // Replace each invalid byte with one ASCII character so that
                // byte offsets in the text match offsets in `bytes`.
                let mut text = String::with_capacity(bytes.len());
                for chunk in bytes.utf8_chunks() {
                    text.push_str(chunk.valid());
                    text.extend(std::iter::repeat_n('?', chunk.invalid().len()));
                }
                Cow::Owned(text)
            }
        };
        Self { bytes, text }
    }

    /// The line as text. Bytes that are not valid UTF-8 appear as `?`.
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// The original bytes of `field`, which must be a suffix of [`Self::text`].
    ///
    /// Only the last field of a row can hold a file name, so this is how
    /// parsers recover a path without the `?` placeholders.
    pub(crate) fn trailing_bytes(&self, field: &str) -> &'a [u8] {
        debug_assert!(self.text.ends_with(field));
        &self.bytes[self.bytes.len() - field.len()..]
    }
}

/// Bytes of a path as written to a database.
///
/// On Unix these are the raw bytes of the name. On Windows they are its
/// WTF-8 encoding, which is UTF-8 unless the name has an unpaired surrogate.
pub(crate) fn path_bytes(path: &Path) -> Cow<'_, [u8]> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Cow::Borrowed(path.as_os_str().as_bytes())
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        Cow::Owned(wide_to_wtf8(path.as_os_str().encode_wide()))
    }
    #[cfg(not(any(unix, windows)))]
    {
        match path.to_string_lossy() {
            Cow::Borrowed(text) => Cow::Borrowed(text.as_bytes()),
            Cow::Owned(text) => Cow::Owned(text.into_bytes()),
        }
    }
}

/// Build a path from bytes produced by [`path_bytes`] or read from a database.
pub(crate) fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return crate::path_utils::parse_database_path(text);
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        match wtf8_to_wide(bytes) {
            Some(wide) => PathBuf::from(std::ffi::OsString::from_wide(&wide)),
            // Bytes from another platform with no Windows equivalent.
            None => PathBuf::from(String::from_utf8_lossy(bytes).into_owned()),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
    }
}

/// Path field of a QuicHash row, and whether the row must be marked escaped.
///
/// A path that is valid UTF-8 without line breaks is written unchanged, so
/// existing databases keep their exact format.
pub(crate) fn encode_quichash_path(path: &Path) -> (Cow<'_, str>, bool) {
    if let Some(text) = path.to_str()
        && !text.contains(['\n', '\r'])
    {
        return (Cow::Borrowed(text), false);
    }
    let bytes = path_bytes(path);
    let mut escaped = String::with_capacity(bytes.len() + 8);
    for chunk in bytes.utf8_chunks() {
        for character in chunk.valid().chars() {
            match character {
                '\\' => escaped.push_str("\\\\"),
                '\n' => escaped.push_str("\\n"),
                '\r' => escaped.push_str("\\r"),
                other => escaped.push(other),
            }
        }
        for byte in chunk.invalid() {
            let _ = write!(escaped, "\\x{byte:02x}");
        }
    }
    (Cow::Owned(escaped), true)
}

/// Decode the path field of an escaped QuicHash row.
pub(crate) fn decode_quichash_path(field: &[u8]) -> Result<PathBuf, String> {
    let mut decoded = Vec::with_capacity(field.len());
    let mut bytes = field.iter().copied();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            decoded.push(byte);
            continue;
        }
        match bytes.next() {
            Some(b'\\') => decoded.push(b'\\'),
            Some(b'n') => decoded.push(b'\n'),
            Some(b'r') => decoded.push(b'\r'),
            Some(b'x') => {
                let value = bytes
                    .next()
                    .and_then(hex_value)
                    .zip(bytes.next().and_then(hex_value))
                    .map(|(high, low)| (high << 4) | low)
                    .ok_or_else(|| "path escape '\\x' needs two hex digits".to_owned())?;
                decoded.push(value);
            }
            Some(other) => {
                return Err(format!(
                    "unsupported path escape '\\{}'",
                    [other].escape_ascii()
                ));
            }
            None => return Err("escaped path ends with a backslash".to_owned()),
        }
    }
    if decoded.is_empty() {
        return Err("escaped path is empty".to_owned());
    }
    Ok(path_from_bytes(&decoded))
}

/// A path as text for serialized output such as JSON.
///
/// Valid UTF-8 is kept unchanged; every other byte is written as `\xHH`, so
/// two names that differ only in such bytes stay distinguishable.
pub(crate) fn path_text(path: &Path) -> Cow<'_, str> {
    if let Some(text) = path.to_str() {
        return Cow::Borrowed(text);
    }
    let bytes = path_bytes(path);
    let mut shown = String::with_capacity(bytes.len() + 8);
    for chunk in bytes.utf8_chunks() {
        shown.push_str(chunk.valid());
        for byte in chunk.invalid() {
            let _ = write!(shown, "\\x{byte:02x}");
        }
    }
    Cow::Owned(shown)
}

/// Render a path for people to read in a terminal or text report.
///
/// Like [`path_text`], and control characters are also escaped (`\n`, `\r`,
/// `\t`, otherwise `\xHH` or `\u{HHHH}`), so a file name cannot start a new
/// output line or send terminal escape sequences.
pub(crate) fn display_path(path: &Path) -> Cow<'_, str> {
    let text = path_text(path);
    if !text.chars().any(char::is_control) {
        return text;
    }
    let mut shown = String::with_capacity(text.len() + 8);
    for character in text.chars() {
        match character {
            '\n' => shown.push_str("\\n"),
            '\r' => shown.push_str("\\r"),
            '\t' => shown.push_str("\\t"),
            control if control.is_control() && (control as u32) < 0x80 => {
                let _ = write!(shown, "\\x{:02x}", control as u32);
            }
            control if control.is_control() => {
                let _ = write!(shown, "\\u{{{:04x}}}", control as u32);
            }
            other => shown.push(other),
        }
    }
    Cow::Owned(shown)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Encode UTF-16 code units as WTF-8: UTF-8 that also allows surrogates.
#[cfg(any(windows, test))]
fn wide_to_wtf8(units: impl Iterator<Item = u16>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for unit in char::decode_utf16(units) {
        match unit {
            Ok(character) => {
                let mut buffer = [0; 4];
                bytes.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
            }
            Err(error) => {
                let surrogate = error.unpaired_surrogate();
                bytes.extend_from_slice(&[
                    0xe0 | (surrogate >> 12) as u8,
                    0x80 | ((surrogate >> 6) & 0x3f) as u8,
                    0x80 | (surrogate & 0x3f) as u8,
                ]);
            }
        }
    }
    bytes
}

/// Decode WTF-8 into UTF-16 code units. Returns `None` for other bytes.
#[cfg(any(windows, test))]
fn wtf8_to_wide(bytes: &[u8]) -> Option<Vec<u16>> {
    let mut units = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let lead = bytes[index];
        let (length, initial) = match lead {
            0x00..=0x7f => (1, u32::from(lead)),
            0xc2..=0xdf => (2, u32::from(lead & 0x1f)),
            0xe0..=0xef => (3, u32::from(lead & 0x0f)),
            0xf0..=0xf4 => (4, u32::from(lead & 0x07)),
            _ => return None,
        };
        let continuation = bytes.get(index + 1..index + length)?;
        let mut code_point = initial;
        for &byte in continuation {
            if byte & 0xc0 != 0x80 {
                return None;
            }
            code_point = (code_point << 6) | u32::from(byte & 0x3f);
        }
        let shortest = match length {
            1 => 0,
            2 => 0x80,
            3 => 0x800,
            _ => 0x1_0000,
        };
        if code_point < shortest || code_point > 0x10_ffff {
            return None;
        }
        if code_point >= 0x1_0000 {
            let offset = code_point - 0x1_0000;
            units.push(0xd800 | (offset >> 10) as u16);
            units.push(0xdc00 | (offset & 0x3ff) as u16);
        } else {
            units.push(code_point as u16);
        }
        index += length;
    }
    Some(units)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(field: &str) -> Result<PathBuf, String> {
        decode_quichash_path(field.as_bytes())
    }

    #[test]
    fn unicode_paths_are_written_unchanged() {
        let path = Path::new("dir\\sub/naïve  name.txt");
        let (field, escaped) = encode_quichash_path(path);
        assert_eq!(field, "dir\\sub/naïve  name.txt");
        assert!(!escaped);
    }

    #[test]
    fn line_breaks_are_escaped_and_restored() {
        let path = Path::new("a\\b\nc\rd");
        let (field, escaped) = encode_quichash_path(path);
        assert!(escaped);
        assert_eq!(field, "a\\\\b\\nc\\rd");
        assert_eq!(decode(&field).unwrap(), path);
    }

    #[test]
    fn malformed_escapes_are_rejected() {
        assert!(decode("name\\").is_err());
        assert!(decode("name\\t").is_err());
        assert!(decode("name\\x4").is_err());
        assert!(decode("name\\xzz").is_err());
        assert!(decode("").is_err());
        assert_eq!(decode("\\x41\\x62c").unwrap(), Path::new("Abc"));
    }

    #[test]
    fn raw_line_keeps_offsets_for_invalid_bytes() {
        let bytes = b"12,abc,name_\xe9\xe8.txt";
        let line = RawLine::new(bytes);
        assert_eq!(line.text(), "12,abc,name_??.txt");
        assert_eq!(line.trailing_bytes("name_??.txt"), b"name_\xe9\xe8.txt");
    }

    #[test]
    fn read_line_bytes_strips_line_endings() {
        let mut input: &[u8] = b"one\r\ntwo\n\xffthree";
        let mut buf = Vec::new();
        assert!(read_line_bytes(&mut input, &mut buf).unwrap());
        assert_eq!(buf, b"one");
        assert!(read_line_bytes(&mut input, &mut buf).unwrap());
        assert_eq!(buf, b"two");
        assert!(read_line_bytes(&mut input, &mut buf).unwrap());
        assert_eq!(buf, b"\xffthree");
        assert!(!read_line_bytes(&mut input, &mut buf).unwrap());
    }

    #[test]
    fn wtf8_round_trips_unpaired_surrogates() {
        let units = [0x61, 0xd800, 0x62, 0xd83d, 0xde00, 0xdfff];
        let bytes = wide_to_wtf8(units.iter().copied());
        assert_eq!(
            bytes,
            b"a\xed\xa0\x80b\xf0\x9f\x98\x80\xed\xbf\xbf".to_vec()
        );
        assert_eq!(wtf8_to_wide(&bytes).unwrap(), units);
    }

    #[test]
    fn wtf8_rejects_other_bytes() {
        assert!(wtf8_to_wide(b"name_\xe9.txt").is_none());
        assert!(wtf8_to_wide(b"\xc0\x80").is_none());
        assert!(wtf8_to_wide(b"\xe0\x80\x80").is_none());
        assert!(wtf8_to_wide(b"\xf4\x90\x80\x80").is_none());
        assert!(wtf8_to_wide(b"\xe2\x82").is_none());
    }

    #[cfg(unix)]
    mod unix {
        use super::super::*;
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        #[test]
        fn non_utf8_names_round_trip() {
            let first = Path::new(OsStr::from_bytes(b"dir/name_\xe9.txt"));
            let second = Path::new(OsStr::from_bytes(b"dir/name_\xe8.txt"));
            let (first_field, escaped) = encode_quichash_path(first);
            let (second_field, _) = encode_quichash_path(second);
            assert!(escaped);
            assert_eq!(first_field, "dir/name_\\xe9.txt");
            assert_ne!(first_field, second_field);
            assert_eq!(decode_quichash_path(first_field.as_bytes()).unwrap(), first);
            assert_eq!(path_from_bytes(&path_bytes(second)), second);
        }

        #[test]
        fn display_shows_invalid_bytes_as_hex() {
            let path = Path::new(OsStr::from_bytes(b"caf\xe9 \xc3\xa9"));
            assert_eq!(display_path(path), "caf\\xe9 é");
            assert_eq!(path_text(path), "caf\\xe9 é");
        }

        #[test]
        fn display_escapes_control_characters() {
            let path = Path::new(OsStr::from_bytes(b"a\nb\rc\td\x1b[31me\xc2\x85"));
            assert_eq!(display_path(path), "a\\nb\\rc\\td\\x1b[31me\\u{0085}");
            // Serialized text leaves control characters to the serializer.
            assert_eq!(path_text(path), "a\nb\rc\td\x1b[31me\u{85}");
            assert_eq!(display_path(Path::new("plain/name.txt")), "plain/name.txt");
        }
    }
}
