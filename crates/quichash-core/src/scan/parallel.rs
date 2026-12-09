use std::path::{Path, PathBuf};
use std::thread;

use crossbeam_channel::{Sender, bounded};
use dua_core::Order;
use rayon::prelude::*;

use super::{ScanResults, ScanRoot, ScannedFile, is_excluded, issue};
use crate::error::HashUtilityError;
use crate::hash::HashComputer;
use crate::manifest::OperationIssue;
use crate::walk::WalkRoot;

/// Parallel scan implementation: a walker thread streams paths through a
/// bounded channel while Rayon hashes them as they arrive.
pub(crate) fn scan_parallel(
    fast_mode: bool,
    roots: &[ScanRoot],
    excluded: &[PathBuf],
    algorithm: &str,
) -> Result<ScanResults, HashUtilityError> {
    // Bounded channel with backpressure
    let (sender, receiver) = bounded::<PathBuf>(10000);

    let (hashed, walker_result) = thread::scope(|scope| {
        let walker = scope.spawn(move || {
            let mut failures = Vec::new();
            for root in roots {
                walk_root(root, &sender, excluded, &mut failures);
            }
            failures
        });

        let hashed: Vec<Result<ScannedFile, (PathBuf, HashUtilityError)>> = receiver
            .into_iter()
            .par_bridge()
            .map_init(
                || {
                    (
                        HashComputer::new(),
                        vec![0_u8; crate::hash::file::DEFAULT_BUFFER_SIZE],
                    )
                },
                |(computer, buffer), path| match root_of(roots, &path).and_then(|root| {
                    computer.compute_hash_for_worker(root, &path, algorithm, fast_mode, buffer)
                }) {
                    Ok((result, size)) => Ok(ScannedFile {
                        path,
                        hash: result.hash,
                        size,
                    }),
                    Err(error) => Err((path, error)),
                },
            )
            .collect();

        (hashed, walker.join())
    });
    let walk_failures = walker_result.map_err(|_| HashUtilityError::VerificationFailed {
        reason: "directory walker thread panicked".to_owned(),
    })?;

    let mut results = ScanResults {
        failures: walk_failures,
        ..ScanResults::default()
    };
    for item in hashed {
        match item {
            Ok(file) => results.files.push(file),
            Err((path, error)) => results.fail_file(path, &error),
        }
    }
    Ok(results)
}

/// The scan root that `path` was found under. Roots never nest, so at most
/// one contains it.
fn root_of<'a>(roots: &'a [ScanRoot], path: &Path) -> Result<&'a Path, HashUtilityError> {
    roots
        .iter()
        .map(|root| root.path.as_path())
        .find(|root| path.starts_with(root))
        .ok_or_else(|| HashUtilityError::InvalidArguments {
            message: format!(
                "'{}' is not inside a scanned directory",
                crate::path_utils::display_path(path)
            ),
        })
}

/// Send every regular file below `root` to `sender`, pruning ignored
/// directories, and return the number of files sent. Entries that cannot be
/// listed are recorded in `failures`.
pub(crate) fn walk_root(
    root: &ScanRoot,
    sender: &Sender<PathBuf>,
    excluded: &[PathBuf],
    failures: &mut Vec<OperationIssue>,
) -> usize {
    let start = WalkRoot::new(&root.path);
    // Prune ignored directories before traversal so directory-only patterns
    // also exclude every descendant in the parallel walker.
    let root_path = start.walk_path().to_owned();
    let handler = root.ignore.clone();
    let walker = dua_core::walk(
        start.walk_path(),
        // Discovery overlaps the global Rayon hashing pool. A small dedicated
        // walker pool avoids doubling the runnable thread count.
        2,
        Order::ParentFirst,
        dua_core::Options::default().skip_metadata(),
        move |entry| {
            if !entry.file_type.is_dir() {
                return true;
            }
            let Some(handler) = handler.as_ref() else {
                return true;
            };
            let path = entry.path();
            let Ok(relative) = path.strip_prefix(&root_path) else {
                return true;
            };
            if relative.as_os_str().is_empty() {
                return true;
            }
            !handler.should_ignore(relative, true)
        },
    );

    let mut discovered = 0_usize;
    for entry_result in walker {
        match entry_result {
            Ok(entry) => {
                // Only process regular files
                if !entry.file_type.is_file() {
                    continue;
                }
                let path = start.report(entry.path());
                if is_excluded(root, excluded, &path, false) {
                    continue;
                }
                // If the channel is full this blocks (backpressure); if the
                // receiver is gone, stop walking.
                if sender.send(path).is_err() {
                    break;
                }
                discovered += 1;
            }
            Err(error) => {
                let path = error.path().map(|path| start.report(path.to_path_buf()));
                failures.push(issue(path, &crate::error::walk_error(error)));
            }
        }
    }
    discovered
}
