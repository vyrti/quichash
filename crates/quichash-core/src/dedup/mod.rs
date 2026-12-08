//! Duplicate-file analysis.
// Finds duplicate files within a directory by comparing hash values

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::error::HashUtilityError;
use crate::hash::HashComputer;

mod report;
mod scanner;

pub use report::{DedupReport, DedupStats, DuplicateGroupWithSize};
pub use scanner::walk_directory_streaming;

/// Engine for finding duplicate files in a directory
pub struct DedupEngine {
    computer: HashComputer,
    fast_mode: bool,
    parallel: bool,
}

impl DedupEngine {
    /// Create a new DedupEngine with default settings
    /// Always uses BLAKE3 algorithm (fast and secure)
    pub fn new() -> Self {
        Self {
            computer: HashComputer::new(),
            fast_mode: false,
            parallel: true, // Default to parallel for better performance
        }
    }

    /// Enable or disable fast mode for large file hashing
    pub fn with_fast_mode(mut self, fast_mode: bool) -> Self {
        self.fast_mode = fast_mode;
        self
    }

    /// Enable or disable parallel processing
    pub fn with_parallel(mut self, parallel: bool) -> Self {
        self.parallel = parallel;
        self
    }

    /// Scan a directory recursively and find duplicate files
    ///
    /// # Arguments
    /// * `root` - Root directory to scan
    ///
    /// # Returns
    /// A DedupReport containing all duplicate groups and statistics
    pub fn find_duplicates(&self, root: &Path) -> Result<DedupReport, HashUtilityError> {
        let start_time = Instant::now();

        // Canonicalize root directory for consistent path handling
        let canonical_root = root.canonicalize().map_err(|e| {
            HashUtilityError::from_io_error(e, "scanning directory", Some(root.to_path_buf()))
        })?;
        if !canonical_root.is_dir() {
            return Err(HashUtilityError::DirectoryNotFound {
                path: root.to_path_buf(),
            });
        }

        println!("Scanning directory for duplicates: {}", root.display());
        println!("Using BLAKE3 algorithm (fast and secure)");

        if self.fast_mode {
            println!("Fast mode enabled: sampling first, middle, and last 100MB of large files");
        }

        // Scan directory and compute hashes
        let (hash_map, files_scanned, files_failed, total_bytes) = if self.parallel {
            scanner::scan_parallel(self.fast_mode, &canonical_root, start_time)?
        } else {
            scanner::scan_sequential(&self.computer, self.fast_mode, &canonical_root, start_time)?
        };

        let duration = start_time.elapsed();

        // Find duplicates by grouping files with the same hash
        let duplicate_groups = self.find_duplicate_groups(&hash_map);

        // Calculate statistics
        let duplicate_files: usize = duplicate_groups.iter().map(|g| g.count).sum();
        let wasted_space = duplicate_groups.iter().fold(0_u64, |total, group| {
            total.saturating_add(group.wasted_space)
        });

        let stats = DedupStats {
            files_scanned,
            files_failed,
            total_bytes,
            duplicate_groups: duplicate_groups.len(),
            duplicate_files,
            wasted_space,
            duration,
        };

        Ok(DedupReport {
            stats,
            duplicate_groups,
        })
    }

    /// Find duplicate groups from hash map
    ///
    /// Hard links to the same data count as one copy: a group needs at least
    /// two distinct copies, and only the extra copies count as wasted space.
    /// The space is logical file size; sparse, compressed, or cloned files
    /// may occupy less on disk.
    fn find_duplicate_groups(
        &self,
        hash_map: &HashMap<String, Vec<scanner::HashedCandidate>>,
    ) -> Vec<DuplicateGroupWithSize> {
        let mut duplicates: Vec<DuplicateGroupWithSize> = hash_map
            .iter()
            .filter_map(|(hash, files)| {
                let copies = scanner::distinct_copies(files.iter().map(|(_, _, id)| *id));
                if copies < 2 {
                    return None;
                }
                let file_size = files[0].1; // All files with same hash have same size
                let wasted_space = file_size.saturating_mul(copies as u64 - 1);

                let mut sorted_paths: Vec<PathBuf> =
                    files.iter().map(|(path, _, _)| path.clone()).collect();
                sorted_paths.sort();

                Some(DuplicateGroupWithSize {
                    hash: hash.clone(),
                    count: sorted_paths.len(),
                    paths: sorted_paths,
                    file_size,
                    wasted_space,
                })
            })
            .collect();

        // Sort by wasted space (largest first), then by hash for stable output
        duplicates.sort_by(|left, right| {
            right
                .wasted_space
                .cmp(&left.wasted_space)
                .then_with(|| left.hash.cmp(&right.hash))
        });

        duplicates
    }
}

impl Default for DedupEngine {
    fn default() -> Self {
        Self::new()
    }
}
