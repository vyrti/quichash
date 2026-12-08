use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use crate::error::HashUtilityError;
use crate::hash::{Algorithm, DigestValue, HashMode};

use super::DatabaseEntry;
use super::path_codec::{self, RawLine};

/// Write a single hash entry to the output writer
/// Format: `<hash>  <algorithm>  <fast_mode>  <filepath>` (two spaces between fields)
///
/// A path that is not valid UTF-8 or contains a line break is escaped, and
/// the row is then prefixed with `\`; see the `path_codec` module.
pub fn write_entry(
    writer: &mut (impl Write + ?Sized),
    hash: &str,
    algorithm: &str,
    fast_mode: bool,
    path: &Path,
) -> io::Result<()> {
    let fast_str = if fast_mode { "fast" } else { "normal" };
    let (path_field, escaped) = path_codec::encode_quichash_path(path);
    let marker = if escaped { "\\" } else { "" };
    writeln!(
        writer,
        "{marker}{hash}  {algorithm}  {fast_str}  {path_field}"
    )
}

pub(crate) fn read_standard_database_from(
    mut reader: Box<dyn BufRead>,
    path: &Path,
) -> Result<HashMap<PathBuf, DatabaseEntry>, HashUtilityError> {
    let mut database = HashMap::new();
    let mut buffer = Vec::new();
    let mut line_num = 0;
    while path_codec::read_line_bytes(&mut reader, &mut buffer).map_err(|error| {
        HashUtilityError::from_io_error(error, "reading database", Some(path.to_owned()))
    })? {
        line_num += 1;
        let line = RawLine::new(&buffer);
        let record = line.text();

        // Skip empty lines
        if record.trim().is_empty() {
            continue;
        }

        // Parse line: split on two spaces
        match parse_row(&line).ok() {
            Some((hash, algorithm, fast_mode, file_path)) => {
                database.insert(
                    file_path,
                    DatabaseEntry {
                        hash,
                        algorithm,
                        fast_mode,
                    },
                );
            }
            None => {
                // Warn about malformed line but continue processing (Requirement 2.4)
                eprintln!(
                    "Warning: Skipping malformed line {} in database {}: {}",
                    line_num,
                    path.display(),
                    record
                );
            }
        }
    }

    Ok(database)
}

/// Parse a single line from the database file
/// Expected format: `<hash>  <algorithm>  <fast_mode>  <filepath>` (two spaces between fields)
/// Returns None if the line is malformed
/// Handles both forward and backward slashes in paths
/// Note: Filenames may contain two spaces, so we only split on the first 3 delimiters
pub(crate) fn parse_line(line: &str) -> Option<(String, String, bool, PathBuf)> {
    parse_row(&RawLine::new(line.as_bytes())).ok()
}

const EXPECTED_ROW: &str = "expected '<hash>  <algorithm>  <mode>  <path>'";

/// Parse one QuicHash row, restoring the exact path bytes.
///
/// A row that starts with `\` has an escaped path field. Otherwise the path
/// is taken verbatim, including any bytes that are not valid UTF-8.
fn parse_row(line: &RawLine<'_>) -> Result<(String, String, bool, PathBuf), String> {
    let (escaped, text) = match line.text().strip_prefix('\\') {
        Some(rest) => (true, rest),
        None => (false, line.text()),
    };
    // Split on two spaces, but only for the first 3 fields
    // The rest is the filename (which may contain two spaces)
    let mut parts = text.splitn(4, "  ");
    let (Some(hash), Some(algorithm), Some(fast_mode_str), Some(path_str)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(EXPECTED_ROW.to_owned());
    };
    let hash = hash.trim();
    let algorithm = algorithm.trim();

    // Parse fast_mode
    let fast_mode = match fast_mode_str.trim() {
        "fast" => true,
        "normal" => false,
        _ => return Err(EXPECTED_ROW.to_owned()), // Invalid fast_mode value
    };

    // Validate that all fields are not empty
    if hash.is_empty() || algorithm.is_empty() || path_str.is_empty() {
        return Err(EXPECTED_ROW.to_owned());
    }

    let path_bytes = line.trailing_bytes(path_str);
    let path = if escaped {
        path_codec::decode_quichash_path(path_bytes)?
    } else {
        path_codec::path_from_bytes(path_bytes)
    };
    Ok((hash.to_string(), algorithm.to_string(), fast_mode, path))
}

pub(crate) fn parse_manifest_standard(
    line: &RawLine<'_>,
) -> Result<(PathBuf, u64, HashMode, Vec<DigestValue>), String> {
    let (hash, algorithm, fast, path) = parse_row(line)?;
    let algorithm = algorithm
        .parse::<Algorithm>()
        .map_err(|error| error.to_string())?;
    let digest = DigestValue::from_hex(algorithm, &hash).map_err(|error| error.to_string())?;
    Ok((
        path,
        0,
        if fast {
            HashMode::Sampled
        } else {
            HashMode::Full
        },
        vec![digest],
    ))
}
