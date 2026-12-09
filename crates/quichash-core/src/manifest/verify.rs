use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use dua_core::Order;

use super::{DigestMismatch, Manifest, ManifestVerifyReport, OperationIssue};
use crate::error::HashUtilityError;
use crate::hash::file::hash_file_mode_worker;
use crate::operation::{FailurePolicy, OperationObserver, ProgressEvent, ProgressPhase};

/// Verify all stored digests against a local folder.
///
/// Every digest of each expected entry is recomputed using that entry's hash
/// mode. A file contributes to `matches` only if all digests match. The result
/// also identifies missing expected paths and new regular files.
///
/// Only regular files reached from `root` without following symbolic links
/// are read, matching what [`super::scan_folder`] records. An expected path
/// that is absolute or contains `..` is never read: it is reported as an
/// issue (or returned as an error under [`FailurePolicy::FailFast`]). A path
/// that names a symbolic link, or a file below a symbolically linked
/// directory, is reported as missing.
pub fn verify_folder(
    expected: &Manifest,
    root: &Path,
    failure_policy: FailurePolicy,
    observer: &dyn OperationObserver,
) -> Result<ManifestVerifyReport, HashUtilityError> {
    let canonical_root = root.canonicalize().map_err(|error| {
        HashUtilityError::from_io_error(error, "verifying directory", Some(root.to_owned()))
    })?;
    if !canonical_root.is_dir() {
        return Err(HashUtilityError::DirectoryNotFound {
            path: root.to_owned(),
        });
    }
    let mut report = ManifestVerifyReport::default();

    // Discover the regular files first: an expected entry is read only if the
    // walk found it, so manifest paths cannot reach outside the tree.
    let mut present = HashSet::new();
    let walk_threads = if cfg!(feature = "parallel") {
        std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get)
    } else {
        1
    };
    for result in dua_core::walk(
        &canonical_root,
        walk_threads,
        Order::ParentFirst,
        dua_core::Options::default().skip_metadata(),
        |_| true,
    ) {
        if observer.is_cancelled() {
            return Err(HashUtilityError::Cancelled);
        }
        let item = match result {
            Ok(item) => item,
            Err(error) if failure_policy == FailurePolicy::Continue => {
                let error = crate::error::walk_error(error);
                report.issues.push(OperationIssue {
                    path: issue_path(&error),
                    message: error.to_string(),
                });
                continue;
            }
            Err(error) => return Err(crate::error::walk_error(error)),
        };
        if item.file_type.is_file() {
            let path = item.path();
            if let Ok(relative) = path.strip_prefix(&canonical_root) {
                present.insert(relative.to_owned());
            }
        }
    }

    enum Outcome {
        Verified {
            matched: bool,
            mismatches: Vec<DigestMismatch>,
        },
        Missing,
    }
    let completed = std::sync::atomic::AtomicU64::new(0);
    let processed_bytes = std::sync::atomic::AtomicU64::new(0);
    let verify =
        |entry: &super::ManifestEntry, buffer: &mut Vec<u8>| -> Result<Outcome, HashUtilityError> {
            if observer.is_cancelled() {
                return Err(HashUtilityError::Cancelled);
            }
            if !is_contained_relative_path(&entry.relative_path) {
                return Err(HashUtilityError::VerificationFailed {
                    reason: format!(
                        "manifest path '{}' is not a relative path inside the verified directory",
                        crate::path_utils::display_path(&entry.relative_path)
                    ),
                });
            }
            if !present.contains(&entry.relative_path) {
                return Ok(Outcome::Missing);
            }
            let path = canonical_root.join(&entry.relative_path);
            let algorithms: Vec<_> = entry
                .digests
                .iter()
                .map(|digest| digest.algorithm)
                .collect();
            let root = &canonical_root;
            let hashed = match hash_file_mode_worker(root, &path, &algorithms, entry.mode, buffer) {
                // Removed after discovery.
                Err(HashUtilityError::FileNotFound { .. }) => return Ok(Outcome::Missing),
                result => result?,
            };
            let mut matched = true;
            let mut mismatches = Vec::new();
            for (expected_digest, actual_digest) in entry.digests.iter().zip(hashed.digests) {
                if expected_digest.bytes != actual_digest.bytes {
                    matched = false;
                    mismatches.push(DigestMismatch {
                        path: entry.relative_path.clone(),
                        algorithm: expected_digest.algorithm,
                        expected: expected_digest.to_hex(),
                        actual: actual_digest.to_hex(),
                    });
                }
            }
            let size = hashed.size;
            let completed = completed.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            let bytes_processed =
                processed_bytes.fetch_add(size, std::sync::atomic::Ordering::Relaxed) + size;
            observer.on_progress(&ProgressEvent {
                phase: ProgressPhase::Verifying,
                completed,
                total: Some(expected.entries.len() as u64),
                bytes_processed,
                path: Some(entry.relative_path.clone()),
            });
            Ok(Outcome::Verified {
                matched,
                mismatches,
            })
        };

    #[cfg(feature = "parallel")]
    let results: Vec<_> = {
        use rayon::prelude::*;
        expected
            .entries
            .par_iter()
            .map_init(
                || vec![0_u8; crate::hash::file::DEFAULT_BUFFER_SIZE],
                |buffer, entry| verify(entry, buffer),
            )
            .collect()
    };
    #[cfg(not(feature = "parallel"))]
    let results: Vec<_> = {
        let mut buffer = vec![0_u8; crate::hash::file::DEFAULT_BUFFER_SIZE];
        expected
            .entries
            .iter()
            .map(|entry| verify(entry, &mut buffer))
            .collect()
    };

    for (entry, result) in expected.entries.iter().zip(results) {
        match result {
            Ok(Outcome::Verified {
                matched,
                mismatches,
            }) => {
                if matched {
                    report.matches += 1;
                }
                report.mismatches.extend(mismatches);
            }
            Ok(Outcome::Missing) => report.missing_files.push(entry.relative_path.clone()),
            Err(HashUtilityError::Cancelled) => return Err(HashUtilityError::Cancelled),
            Err(error) if failure_policy == FailurePolicy::Continue => {
                report.issues.push(OperationIssue {
                    path: Some(entry.relative_path.clone()),
                    message: error.to_string(),
                });
            }
            Err(error) => return Err(error),
        }
    }

    let expected_paths: HashSet<&Path> = expected
        .entries
        .iter()
        .map(|entry| entry.relative_path.as_path())
        .collect();
    report.new_files = present
        .into_iter()
        .filter(|path| !expected_paths.contains(path.as_path()))
        .collect();
    report.missing_files.sort();
    report.new_files.sort();
    Ok(report)
}

/// Whether `path` is a non-empty relative path made only of ordinary names.
fn is_contained_relative_path(path: &Path) -> bool {
    let mut components = path.components().peekable();
    components.peek().is_some()
        && components.all(|component| matches!(component, Component::Normal(_)))
}

fn issue_path(error: &HashUtilityError) -> Option<PathBuf> {
    match error {
        HashUtilityError::IoError { path, .. } => path.clone(),
        HashUtilityError::PermissionDenied { path, .. }
        | HashUtilityError::DirectoryNotFound { path }
        | HashUtilityError::FileNotFound { path } => Some(path.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_relative_paths_are_contained() {
        assert!(is_contained_relative_path(Path::new("a/b.txt")));
        assert!(is_contained_relative_path(Path::new("b.txt")));
        assert!(!is_contained_relative_path(Path::new("")));
        assert!(!is_contained_relative_path(Path::new("../secret")));
        assert!(!is_contained_relative_path(Path::new("a/../../secret")));
        assert!(!is_contained_relative_path(Path::new("./a")));
        #[cfg(unix)]
        assert!(!is_contained_relative_path(Path::new("/etc/hosts")));
        #[cfg(windows)]
        assert!(!is_contained_relative_path(Path::new(
            r"C:\Windows\win.ini"
        )));
    }
}
