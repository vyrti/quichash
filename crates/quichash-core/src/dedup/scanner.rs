use std::collections::HashMap;
use std::fs;
use std::hash::{DefaultHasher, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use dua_core::Order;
use rayon::prelude::*;

use crate::error::HashUtilityError;
use crate::hash::HashComputer;
use crate::hash::file::read_full;
use crate::ignore_handler::IgnoreHandler;
use crate::walk::WalkRoot;

/// Identity of the storage behind a path. Hard links share one identity, so
/// they are one copy of the data rather than duplicates of each other.
pub(crate) type FileId = Option<(u64, u64)>;

/// One hashed candidate: path, size, and storage identity.
pub(crate) type HashedCandidate = (PathBuf, u64, FileId);

type DedupScanResult =
    Result<(HashMap<String, Vec<HashedCandidate>>, usize, usize, u64), HashUtilityError>;

#[cfg(unix)]
fn file_id(metadata: &fs::Metadata) -> FileId {
    use std::os::unix::fs::MetadataExt;
    Some((metadata.dev(), metadata.ino()))
}

#[cfg(not(unix))]
fn file_id(_metadata: &fs::Metadata) -> FileId {
    None
}

/// Sequential scan implementation
pub(crate) fn scan_sequential(
    computer: &HashComputer,
    fast_mode: bool,
    canonical_root: &Path,
    _start_time: Instant,
) -> DedupScanResult {
    let (files, walk_failures) = collect_files(canonical_root)?;
    hash_duplicate_candidates(
        computer,
        fast_mode,
        canonical_root,
        files,
        walk_failures,
        false,
    )
}

/// Parallel scan implementation using producer-consumer pattern
pub(crate) fn scan_parallel(
    fast_mode: bool,
    canonical_root: &Path,
    _start_time: Instant,
) -> DedupScanResult {
    let (files, walk_failures) = collect_files_dua(canonical_root)?;
    hash_duplicate_candidates(
        &HashComputer::new(),
        fast_mode,
        canonical_root,
        files,
        walk_failures,
        true,
    )
}

/// Group `files`, found by walking the canonical directory `root`, by
/// content.
fn hash_duplicate_candidates(
    computer: &HashComputer,
    fast_mode: bool,
    root: &Path,
    files: Vec<PathBuf>,
    walk_failures: usize,
    parallel: bool,
) -> DedupScanResult {
    let mut by_size: HashMap<u64, Vec<(PathBuf, FileId)>> = HashMap::new();
    let mut files_failed = walk_failures;
    let mut files_scanned = 0;
    let mut total_bytes = 0_u64;
    for path in files {
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() => {
                let size = metadata.len();
                by_size
                    .entry(size)
                    .or_default()
                    .push((path, file_id(&metadata)));
                files_scanned += 1;
                total_bytes = total_bytes.saturating_add(size);
            }
            _ => files_failed += 1,
        }
    }

    let same_size: Vec<_> = by_size
        .into_iter()
        .filter(|(_, paths)| distinct_copies(paths.iter().map(|(_, id)| *id)) > 1)
        .flat_map(|(size, paths)| paths.into_iter().map(move |(path, id)| (path, size, id)))
        .collect();
    let signatures: Vec<_> = if parallel {
        same_size
            .par_iter()
            .map_init(
                || vec![0_u8; 64 * 1024],
                |buffer, (path, size, id)| {
                    prefix_signature(root, path, buffer)
                        .map(|signature| (path.clone(), *size, *id, signature))
                },
            )
            .collect()
    } else {
        let mut buffer = vec![0_u8; 64 * 1024];
        same_size
            .iter()
            .map(|(path, size, id)| {
                prefix_signature(root, path, &mut buffer)
                    .map(|signature| (path.clone(), *size, *id, signature))
            })
            .collect()
    };

    let mut by_prefix: HashMap<(u64, u64), Vec<(PathBuf, FileId)>> = HashMap::new();
    for result in signatures {
        match result {
            Ok((path, size, id, signature)) => {
                by_prefix
                    .entry((size, signature))
                    .or_default()
                    .push((path, id));
            }
            Err(_) => files_failed += 1,
        }
    }
    let candidates: Vec<_> = by_prefix
        .into_iter()
        .filter(|(_, paths)| distinct_copies(paths.iter().map(|(_, id)| *id)) > 1)
        .flat_map(|((size, _), paths)| paths.into_iter().map(move |(path, id)| (path, size, id)))
        .collect();

    let hash =
        |computer: &HashComputer, buffer: &mut [u8], (path, _, id): &(PathBuf, u64, FileId)| {
            computer
                .compute_hash_for_worker(root, path, "blake3", fast_mode, buffer)
                .map(|(result, size)| (result.hash, path.clone(), size, *id))
        };
    let hashes: Vec<_> = if parallel {
        candidates
            .par_iter()
            .map_init(
                || {
                    (
                        HashComputer::new(),
                        vec![0_u8; crate::hash::file::DEFAULT_BUFFER_SIZE],
                    )
                },
                |(computer, buffer), candidate| hash(computer, buffer, candidate),
            )
            .collect()
    } else {
        let mut buffer = vec![0_u8; computer.buffer_size()];
        candidates
            .iter()
            .map(|candidate| hash(computer, &mut buffer, candidate))
            .collect()
    };

    let mut hash_map: HashMap<String, Vec<HashedCandidate>> = HashMap::new();
    for result in hashes {
        match result {
            Ok((hash, path, size, id)) => hash_map.entry(hash).or_default().push((path, size, id)),
            Err(_) => files_failed += 1,
        }
    }
    Ok((hash_map, files_scanned, files_failed, total_bytes))
}

/// Number of distinct copies of the data among paths with these identities.
pub(crate) fn distinct_copies(ids: impl Iterator<Item = FileId>) -> usize {
    let mut seen = std::collections::HashSet::new();
    let mut unknown = 0;
    for id in ids {
        match id {
            Some(id) => {
                seen.insert(id);
            }
            None => unknown += 1,
        }
    }
    seen.len() + unknown
}

/// Hash the first block of a file. The block is read completely, so equal
/// files always produce equal signatures even if a read returns early.
fn prefix_signature(root: &Path, path: &Path, buffer: &mut [u8]) -> std::io::Result<u64> {
    let mut file =
        crate::hash::io_strategy::open_regular(root, path, crate::hash::HashMode::Sampled)?;
    let amount = read_full(&mut file, buffer)?;
    let mut hasher = DefaultHasher::new();
    hasher.write(&buffer[..amount]);
    Ok(hasher.finish())
}

fn collect_files_dua(root: &Path) -> Result<(Vec<PathBuf>, usize), HashUtilityError> {
    let (sender, receiver) = crossbeam_channel::unbounded();
    let (_, failures) = walk(root, sender)?;
    Ok((receiver.into_iter().collect(), failures))
}

/// Walk directory and send file paths to channel
///
/// Returns an error if `.hashignore` cannot be loaded or any part of the
/// tree could not be listed, after sending every file that could be.
pub fn walk_directory_streaming(
    root: &Path,
    sender: crossbeam_channel::Sender<PathBuf>,
    total_files_discovered: Arc<Mutex<usize>>,
) -> Result<(), HashUtilityError> {
    let (discovered, failures) = walk(root, sender)?;
    *total_files_discovered
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) += discovered;
    if failures > 0 {
        return Err(HashUtilityError::VerificationFailed {
            reason: format!("{failures} directory entries could not be read"),
        });
    }
    Ok(())
}

/// Send every regular file below `root` to `sender`. Returns the number of
/// files sent and the number of entries that could not be read.
fn walk(
    root: &Path,
    sender: crossbeam_channel::Sender<PathBuf>,
) -> Result<(usize, usize), HashUtilityError> {
    let ignore_handler = Arc::new(IgnoreHandler::new(root)?);

    let start = WalkRoot::new(root);
    let handler = Arc::clone(&ignore_handler);
    let prune_root = start.walk_path().to_owned();
    let walk_threads = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let walker = dua_core::walk(
        start.walk_path(),
        walk_threads,
        Order::ParentFirst,
        dua_core::Options::default().skip_metadata(),
        move |entry| {
            if !entry.file_type.is_dir() {
                return true;
            }
            let path = entry.path();
            let Ok(relative) = path.strip_prefix(&prune_root) else {
                return true;
            };
            if relative.as_os_str().is_empty() {
                return true;
            }
            !handler.should_ignore(relative, true)
        },
    );

    let mut failures = 0;
    let mut sent = 0;
    for entry_result in walker {
        match entry_result {
            Ok(entry) => {
                // Only process regular files
                if !entry.file_type.is_file() {
                    continue;
                }
                let path = start.report(entry.path());
                if path
                    .strip_prefix(root)
                    .is_ok_and(|relative| ignore_handler.should_ignore(relative, false))
                {
                    continue;
                }
                if sender.send(path).is_err() {
                    break;
                }
                sent += 1;
            }
            Err(_) => failures += 1,
        }
    }
    Ok((sent, failures))
}

/// Recursively collect all regular files in a directory tree, returning the
/// files and the number of entries that could not be read.
pub(crate) fn collect_files(root: &Path) -> Result<(Vec<PathBuf>, usize), HashUtilityError> {
    let ignore_handler = IgnoreHandler::new(root)?;
    let mut files = Vec::new();
    let mut failures = 0;
    collect_files_recursive(root, root, &mut files, &ignore_handler, &mut failures);
    files.sort();
    Ok((files, failures))
}

fn collect_files_recursive(
    root: &Path,
    dir: &Path,
    files: &mut Vec<PathBuf>,
    ignore_handler: &IgnoreHandler,
    failures: &mut usize,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        *failures += 1;
        return;
    };
    for entry_result in entries {
        let Ok(entry) = entry_result else {
            *failures += 1;
            continue;
        };
        let path = entry.path();
        // The entry's own type: symbolic links are not followed.
        let Ok(file_type) = entry.file_type() else {
            *failures += 1;
            continue;
        };
        let is_dir = file_type.is_dir();
        if path
            .strip_prefix(root)
            .is_ok_and(|relative| ignore_handler.should_ignore(relative, is_dir))
        {
            continue;
        }
        if file_type.is_file() {
            files.push(path);
        } else if is_dir {
            collect_files_recursive(root, &path, files, ignore_handler, failures);
        }
    }
}
