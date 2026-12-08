use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use crate::error::HashUtilityError;
use crate::hash::{Algorithm, DigestValue, HashMode};
use crate::manifest::{Manifest, ManifestEntry};
use crate::operation::FailurePolicy;

use super::{DatabaseEntry, DatabaseFormat, DatabaseIssue, ManifestRead};

/// Detect the format of a database file by reading its first few lines
pub fn detect_format(path: &Path) -> Result<DatabaseFormat, HashUtilityError> {
    let (format, _) = open_database_detected(path)?;
    Ok(format)
}

pub(crate) fn open_database_detected(
    path: &Path,
) -> Result<(DatabaseFormat, Box<dyn BufRead>), HashUtilityError> {
    let mut reader = super::compression::open_database_reader(path)?;
    let prefix = reader.fill_buf().map_err(|error| {
        HashUtilityError::from_io_error(error, "reading database", Some(path.to_owned()))
    })?;
    let text = String::from_utf8_lossy(prefix);
    for line in text.lines().take(10) {
        let trimmed = line.trim();

        // Skip empty lines
        if trimmed.is_empty() {
            continue;
        }

        // Check for hashdeep header (starts with %)
        if trimmed.starts_with('%') {
            return Ok((DatabaseFormat::Hashdeep, reader));
        }

        // Prefer a valid QuicHash row so a comma in its filename does not
        // incorrectly select the hashdeep parser.
        if super::quichash::parse_line(trimmed).is_some() {
            return Ok((DatabaseFormat::Quichash, reader));
        }

        if super::hashdeep::parse_hashdeep_record(trimmed, None).is_some() {
            return Ok((DatabaseFormat::Hashdeep, reader));
        }

        if trimmed.contains("  ") {
            return Ok((DatabaseFormat::Quichash, reader));
        }
    }

    // Default to QuicHash format if we can't determine
    Ok((DatabaseFormat::Quichash, reader))
}

/// Read a hash database file and parse it into a HashMap
/// Maps file paths to their database entries (hash, algorithm, fast_mode)
/// Malformed lines are skipped with a warning to stderr
/// Auto-detects format (QuicHash or hashdeep)
pub fn read_database(path: &Path) -> Result<HashMap<PathBuf, DatabaseEntry>, HashUtilityError> {
    let (format, reader) = open_database_detected(path)?;

    match format {
        DatabaseFormat::Quichash => super::quichash::read_standard_database_from(reader, path),
        DatabaseFormat::Hashdeep => super::hashdeep::read_hashdeep_database_from(reader, path),
    }
}

/// Read every digest from a QuicHash or hashdeep manifest.
///
/// Format is detected automatically. This method is fail-fast; use
/// [`read_manifest_with_policy`] to retain malformed-line issues.
pub fn read_manifest(path: &Path) -> Result<Manifest, HashUtilityError> {
    Ok(read_manifest_with_policy(path, FailurePolicy::FailFast)?.manifest)
}

/// Read a typed manifest, optionally retaining malformed-line issues.
///
/// QuicHash rows for the same path are merged, and every declared hashdeep
/// digest column is retained. The returned manifest is canonicalized.
///
/// A row that contradicts an earlier row for the same path (a different
/// digest for the same algorithm, a different hash mode, or a different
/// size) is treated as malformed: it is reported as an issue under
/// [`FailurePolicy::Continue`] and the earlier row is kept.
pub fn read_manifest_with_policy(
    path: &Path,
    failure_policy: FailurePolicy,
) -> Result<ManifestRead, HashUtilityError> {
    use std::collections::BTreeMap;

    let (format, mut reader) = open_database_detected(path)?;
    let mut entries: BTreeMap<PathBuf, ManifestEntry> = BTreeMap::new();
    let mut issues = Vec::new();
    let mut hashdeep_algorithms = Vec::new();
    let mut buffer = Vec::new();
    let mut line_number = 0;
    while super::path_codec::read_line_bytes(&mut reader, &mut buffer).map_err(|error| {
        HashUtilityError::from_io_error(error, "reading database", Some(path.to_owned()))
    })? {
        line_number += 1;
        let record = super::path_codec::RawLine::new(&buffer);
        let trimmed = record.text().trim();
        if trimmed.is_empty() || trimmed.starts_with("##") {
            continue;
        }
        if format == DatabaseFormat::Hashdeep && trimmed.starts_with("%%%%") {
            if let Some(fields) = trimmed.split_whitespace().find(|field| field.contains(',')) {
                let columns: Vec<_> = fields.split(',').collect();
                if columns.len() >= 3 && columns[0] == "size" && columns.last() == Some(&"filename")
                {
                    hashdeep_algorithms = columns[1..columns.len() - 1]
                        .iter()
                        .map(|name| name.parse::<Algorithm>())
                        .collect::<Result<Vec<_>, _>>()?;
                }
            }
            continue;
        }
        if trimmed.starts_with('%') || trimmed.starts_with('#') {
            continue;
        }
        let parsed = match format {
            DatabaseFormat::Quichash => super::quichash::parse_manifest_standard(&record),
            DatabaseFormat::Hashdeep => {
                super::hashdeep::parse_manifest_hashdeep(&record, &hashdeep_algorithms)
            }
        };
        // A row that contradicts an earlier row for the same path is an
        // error, not a silent override.
        let parsed = parsed.and_then(|row| {
            match entries
                .get(&row.0)
                .and_then(|existing| conflict_with(existing, row.1, row.2, &row.3))
            {
                Some(conflict) => Err(conflict),
                None => Ok(row),
            }
        });
        match parsed {
            Ok((path, size, mode, digests)) => {
                let entry = entries
                    .entry(path.clone())
                    .or_insert_with(|| ManifestEntry {
                        relative_path: path,
                        size,
                        mode,
                        digests: Vec::new(),
                    });
                if entry.size == 0 {
                    entry.size = size;
                }
                for digest in digests {
                    if !entry
                        .digests
                        .iter()
                        .any(|item| item.algorithm == digest.algorithm)
                    {
                        entry.digests.push(digest);
                    }
                }
            }
            Err(reason) if failure_policy == FailurePolicy::Continue => {
                issues.push(DatabaseIssue {
                    line: line_number,
                    message: reason,
                });
            }
            Err(reason) => {
                return Err(HashUtilityError::DatabaseParseError {
                    path: path.to_owned(),
                    line: line_number,
                    reason,
                });
            }
        }
    }
    let mut manifest = Manifest {
        entries: entries.into_values().collect(),
    };
    manifest.canonicalize();
    Ok(ManifestRead { manifest, issues })
}

/// Explain why a further row for an already-listed path contradicts it: a
/// different hash mode, a different non-zero size, or a different digest for
/// the same algorithm. Rows that only repeat or add digests are compatible.
fn conflict_with(
    existing: &ManifestEntry,
    size: u64,
    mode: HashMode,
    digests: &[DigestValue],
) -> Option<String> {
    let path = crate::path_utils::display_path(&existing.relative_path);
    if existing.mode != mode {
        return Some(format!(
            "conflicting hash modes for '{path}': an earlier row uses a different mode"
        ));
    }
    if existing.size != 0 && size != 0 && existing.size != size {
        return Some(format!(
            "conflicting sizes for '{path}': {} and {size}",
            existing.size
        ));
    }
    for digest in digests {
        if let Some(other) = existing
            .digests
            .iter()
            .find(|item| item.algorithm == digest.algorithm)
            && other.as_bytes() != digest.as_bytes()
        {
            return Some(format!(
                "conflicting {} digests for '{path}': {} and {}",
                digest.algorithm,
                other.to_hex(),
                digest.to_hex()
            ));
        }
    }
    None
}

/// Write every manifest digest in QuicHash or hashdeep format.
///
/// QuicHash output contains one row per digest. Hashdeep output contains
/// one row per file and a column for every algorithm present in the
/// manifest.
pub fn write_manifest(
    writer: &mut (impl Write + ?Sized),
    manifest: &Manifest,
    format: DatabaseFormat,
) -> std::io::Result<()> {
    let mut entries: Vec<_> = manifest.entries.iter().collect();
    entries.sort_by_cached_key(|entry| {
        super::super::manifest::canonical_path_bytes(&entry.relative_path)
    });
    match format {
        DatabaseFormat::Quichash => {
            for entry in &entries {
                let mut digests: Vec<_> = entry.digests.iter().collect();
                digests.sort_by_key(|digest| digest.algorithm);
                for digest in digests {
                    super::quichash::write_entry(
                        writer,
                        &digest.to_hex(),
                        digest.algorithm.canonical_name(),
                        entry.mode == HashMode::Sampled,
                        &entry.relative_path,
                    )?;
                }
            }
        }
        DatabaseFormat::Hashdeep => {
            let mut algorithms: Vec<_> = manifest
                .entries
                .iter()
                .flat_map(|entry| entry.digests.iter().map(|digest| digest.algorithm))
                .collect();
            algorithms.sort();
            algorithms.dedup();
            let names: Vec<_> = algorithms
                .iter()
                .map(|algorithm| algorithm.canonical_name().to_owned())
                .collect();
            // Every row must fill every declared column; validate before
            // writing anything so no partial database is produced.
            let rows = entries
                .iter()
                .map(|entry| {
                    let name = super::path_codec::path_bytes(&entry.relative_path);
                    if name.contains(&b'\n') || name.contains(&b'\r') {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            format!(
                                "the hashdeep format cannot represent the file name '{}', \
                                 which contains a line break",
                                crate::path_utils::display_path(&entry.relative_path)
                            ),
                        ));
                    }
                    algorithms
                        .iter()
                        .map(|algorithm| {
                            entry
                                .digests
                                .iter()
                                .find(|digest| digest.algorithm == *algorithm)
                                .map(DigestValue::to_hex)
                                .ok_or_else(|| {
                                    std::io::Error::new(
                                        std::io::ErrorKind::InvalidInput,
                                        format!(
                                            "the hashdeep format needs the same algorithms for \
                                             every file, but '{}' has no {} digest",
                                            crate::path_utils::display_path(&entry.relative_path),
                                            algorithm
                                        ),
                                    )
                                })
                        })
                        .collect::<std::io::Result<Vec<_>>>()
                })
                .collect::<std::io::Result<Vec<_>>>()?;
            super::hashdeep::write_hashdeep_header(writer, &names)?;
            for (entry, hashes) in entries.into_iter().zip(rows) {
                super::hashdeep::write_hashdeep_entry(
                    writer,
                    entry.size,
                    &hashes,
                    &entry.relative_path,
                )?;
            }
        }
    }
    Ok(())
}

/// Write a manifest to its canonical database path.
///
/// The returned path is the actual file created. The database is written to
/// a temporary file in the same directory and renamed into place only once it
/// is complete, so a failure never truncates an existing database.
pub fn write_manifest_file(
    requested_path: &Path,
    manifest: &Manifest,
    format: DatabaseFormat,
    compressed: bool,
) -> Result<PathBuf, HashUtilityError> {
    // Validate the combination before creating a file.
    let final_path = super::compression::canonical_output_path(requested_path, format, compressed)?;
    if compressed {
        super::compression::write_compressed_manifest(&final_path, manifest)?;
        return Ok(final_path);
    }
    let mut file = crate::output::AtomicFile::create(&final_path)?;
    write_manifest(&mut file, manifest, format).map_err(|error| {
        HashUtilityError::from_io_error(error, "writing database", Some(final_path.clone()))
    })?;
    file.commit()?;
    Ok(final_path)
}
