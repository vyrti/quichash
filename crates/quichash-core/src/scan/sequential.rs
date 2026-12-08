use std::fs;
use std::path::{Path, PathBuf};

use super::{ScanResults, ScanRoot, ScannedFile, is_excluded, issue};
use crate::error::HashUtilityError;
use crate::hash::HashComputer;
use crate::manifest::OperationIssue;

/// Sequential scan implementation: discover every root, then hash files one
/// at a time in path order.
pub(crate) fn scan_sequential(
    computer: &HashComputer,
    fast_mode: bool,
    roots: &[ScanRoot],
    excluded: &[PathBuf],
    algorithm: &str,
) -> Result<ScanResults, HashUtilityError> {
    let mut results = ScanResults::default();
    let mut buffer = vec![0_u8; computer.buffer_size()];
    for root in roots {
        let mut files = Vec::new();
        collect_files(root, excluded, &mut files, &mut results.failures);
        files.sort();
        for path in files {
            match computer.compute_hash_for_worker(
                &root.path,
                &path,
                algorithm,
                fast_mode,
                &mut buffer,
            ) {
                Ok((result, size)) => results.files.push(ScannedFile {
                    path,
                    hash: result.hash,
                    size,
                }),
                Err(error) => results.fail_file(path, &error),
            }
        }
    }
    Ok(results)
}

/// Recursively collect regular files below `root`, without following
/// symbolic links. Directories that cannot be listed are recorded in
/// `failures`.
pub(crate) fn collect_files(
    root: &ScanRoot,
    excluded: &[PathBuf],
    files: &mut Vec<PathBuf>,
    failures: &mut Vec<OperationIssue>,
) {
    collect_files_recursive(root, &root.path, excluded, files, failures);
}

fn collect_files_recursive(
    root: &ScanRoot,
    dir: &Path,
    excluded: &[PathBuf],
    files: &mut Vec<PathBuf>,
    failures: &mut Vec<OperationIssue>,
) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            let error = HashUtilityError::from_io_error(
                error,
                "reading directory",
                Some(dir.to_path_buf()),
            );
            failures.push(issue(Some(dir.to_path_buf()), &error));
            return;
        }
    };

    for entry_result in entries {
        let entry = match entry_result {
            Ok(entry) => entry,
            Err(error) => {
                let error = HashUtilityError::from_io_error(
                    error,
                    "reading directory",
                    Some(dir.to_path_buf()),
                );
                failures.push(issue(Some(dir.to_path_buf()), &error));
                continue;
            }
        };
        let path = entry.path();

        // The entry's own type: symbolic links are neither files nor
        // directories here, so they are not followed.
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                let error =
                    HashUtilityError::from_io_error(error, "reading metadata", Some(path.clone()));
                failures.push(issue(Some(path), &error));
                continue;
            }
        };
        let is_dir = file_type.is_dir();
        if is_excluded(root, excluded, &path, is_dir) {
            continue;
        }
        if file_type.is_file() {
            files.push(path);
        } else if is_dir {
            collect_files_recursive(root, &path, excluded, files, failures);
        }
    }
}
