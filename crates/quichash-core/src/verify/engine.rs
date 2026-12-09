use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rayon::prelude::*;

use super::report::{Mismatch, VerifyFailure, VerifyReport};
use crate::database::DatabaseEntry;
use crate::error::HashUtilityError;
use crate::hash::HashComputer;
use crate::path_utils;

/// Backward-compatible error name for verification operations.
pub type VerifyError = HashUtilityError;

/// Result of checking one database entry.
enum Outcome {
    Match,
    Mismatch(Mismatch),
    Missing(PathBuf),
    Failed(VerifyFailure),
}

/// Check one database entry. Only files that the walk of `root` found are
/// read; a file found by the walk but removed before it could be opened is
/// reported as missing.
fn check_entry(
    computer: &HashComputer,
    buffer: &mut [u8],
    root: &Path,
    current_files: &HashSet<PathBuf>,
    db_path: &Path,
    entry: &DatabaseEntry,
) -> Outcome {
    if !current_files.contains(db_path) {
        return Outcome::Missing(db_path.to_owned());
    }
    match computer.compute_hash_for_worker(root, db_path, &entry.algorithm, entry.fast_mode, buffer)
    {
        Ok((result, _)) if result.hash.eq_ignore_ascii_case(&entry.hash) => Outcome::Match,
        Ok((result, _)) => Outcome::Mismatch(Mismatch {
            path: db_path.to_owned(),
            expected: entry.hash.clone(),
            actual: result.hash,
        }),
        Err(HashUtilityError::FileNotFound { .. }) => Outcome::Missing(db_path.to_owned()),
        Err(error) => Outcome::Failed(VerifyFailure {
            path: Some(db_path.to_owned()),
            message: error.to_string(),
        }),
    }
}

/// Fold per-entry outcomes and discovery results into a sorted report.
fn build_report(
    outcomes: Vec<Outcome>,
    database_canonical: &HashMap<PathBuf, DatabaseEntry>,
    current_files: HashSet<PathBuf>,
    mut failures: Vec<VerifyFailure>,
) -> VerifyReport {
    let mut matches = 0;
    let mut mismatches = Vec::new();
    let mut missing_files = Vec::new();
    for outcome in outcomes {
        match outcome {
            Outcome::Match => matches += 1,
            Outcome::Mismatch(mismatch) => mismatches.push(mismatch),
            Outcome::Missing(path) => missing_files.push(path),
            Outcome::Failed(failure) => failures.push(failure),
        }
    }
    // Files in the filesystem but not in the database.
    let mut new_files: Vec<PathBuf> = current_files
        .into_iter()
        .filter(|path| !database_canonical.contains_key(path))
        .collect();
    mismatches.sort_by(|left, right| left.path.cmp(&right.path));
    missing_files.sort();
    new_files.sort();
    failures.sort_by(|left, right| left.path.cmp(&right.path));
    VerifyReport {
        matches,
        mismatches,
        missing_files,
        new_files,
        failures,
    }
}

/// Sequential verification implementation. `current_files` are the files
/// found by walking the canonical directory `root`.
pub(crate) fn verify_sequential(
    computer: &HashComputer,
    database_canonical: HashMap<PathBuf, DatabaseEntry>,
    root: &Path,
    current_files: HashSet<PathBuf>,
    failures: Vec<VerifyFailure>,
) -> Result<VerifyReport, VerifyError> {
    let mut buffer = vec![0_u8; computer.buffer_size()];
    let mut entries: Vec<_> = database_canonical.iter().collect();
    entries.sort_by(|left, right| left.0.cmp(right.0));
    let outcomes = entries
        .into_iter()
        .map(|(db_path, entry)| {
            check_entry(computer, &mut buffer, root, &current_files, db_path, entry)
        })
        .collect();
    Ok(build_report(
        outcomes,
        &database_canonical,
        current_files,
        failures,
    ))
}

/// Parallel verification implementation using rayon. `current_files` are
/// the files found by walking the canonical directory `root`.
pub(crate) fn verify_parallel(
    database_canonical: HashMap<PathBuf, DatabaseEntry>,
    root: &Path,
    current_files: HashSet<PathBuf>,
    failures: Vec<VerifyFailure>,
) -> Result<VerifyReport, VerifyError> {
    let outcomes: Vec<_> = database_canonical
        .par_iter()
        .map_init(
            || {
                (
                    HashComputer::new(),
                    vec![0_u8; crate::hash::file::DEFAULT_BUFFER_SIZE],
                )
            },
            |(computer, buffer), (db_path, entry)| {
                check_entry(computer, buffer, root, &current_files, db_path, entry)
            },
        )
        .collect();
    Ok(build_report(
        outcomes,
        &database_canonical,
        current_files,
        failures,
    ))
}

/// Files found below a canonical directory.
pub(crate) struct CollectedFiles {
    /// The canonical directory that was walked.
    pub(crate) root: PathBuf,
    /// Regular files found below `root`.
    pub(crate) files: HashSet<PathBuf>,
    /// Entries that could not be listed.
    pub(crate) failures: Vec<VerifyFailure>,
}

/// Collect the regular files below `directory` without following symbolic
/// links. Entries that cannot be listed are returned as failures, because a
/// subtree that was not listed can hide both missing and new files.
pub(crate) fn collect_files_optimized(directory: &Path) -> Result<CollectedFiles, VerifyError> {
    let mut files = HashSet::new();
    let mut failures = Vec::new();
    let root = directory.canonicalize().map_err(|error| {
        HashUtilityError::from_io_error(error, "scanning directory", Some(directory.to_owned()))
    })?;

    let walk_threads = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    for entry_result in dua_core::walk(
        &root,
        walk_threads,
        dua_core::Order::ParentFirst,
        dua_core::Options::default().skip_metadata(),
        |_| true,
    ) {
        match entry_result {
            Ok(entry) => {
                // Only process regular files
                if entry.file_type.is_file() {
                    files.insert(entry.path());
                }
            }
            Err(error) => {
                let path = error.path().map(Path::to_path_buf);
                failures.push(VerifyFailure {
                    path,
                    message: crate::error::walk_error(error).to_string(),
                });
            }
        }
    }

    Ok(CollectedFiles {
        root,
        files,
        failures,
    })
}

/// Optimized path resolution with caching to reduce canonicalization overhead
pub(crate) fn resolve_database_paths_optimized(
    database: &HashMap<PathBuf, DatabaseEntry>,
    base_directory: &Path,
) -> Result<HashMap<PathBuf, DatabaseEntry>, VerifyError> {
    let mut resolved = HashMap::new();
    let canonical_base = base_directory
        .canonicalize()
        .unwrap_or_else(|_| base_directory.to_owned());

    for (path, entry) in database {
        // Use path_utils to resolve the path properly
        let absolute_path = path_utils::resolve_path(path, &canonical_base);
        let final_path = if path.is_absolute() {
            absolute_path.canonicalize().unwrap_or(absolute_path)
        } else {
            absolute_path
        };
        resolved.insert(final_path, entry.clone());
    }

    Ok(resolved)
}
