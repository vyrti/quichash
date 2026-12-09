//! Manifest analysis.
// Analyzes a single hash database and generates statistics

use std::collections::BTreeSet;
use std::path::Path;

use crate::database::{DatabaseFormat, DatabaseHandler};
use crate::error::HashUtilityError;
use crate::operation::FailurePolicy;

mod helpers;
mod report;

pub use report::{AnalyzeReport, AnalyzeStats, DuplicateGroup, EntryWithSize, format_size};

/// Engine for analyzing hash databases
pub struct AnalyzeEngine;

impl AnalyzeEngine {
    /// Create a new AnalyzeEngine
    pub fn new() -> Self {
        AnalyzeEngine
    }

    /// Analyze a database file and generate a report
    pub fn analyze(&self, database_path: &Path) -> Result<AnalyzeReport, HashUtilityError> {
        if DatabaseHandler::verification_checksum_algorithm(database_path)?.is_some() {
            return Err(HashUtilityError::InvalidArguments {
                message: "two-column checksum files are supported only by verification".to_owned(),
            });
        }
        // Get database file size
        let database_file_size = std::fs::metadata(database_path)
            .map_err(|e| {
                HashUtilityError::from_io_error(
                    e,
                    "reading database metadata",
                    Some(database_path.to_path_buf()),
                )
            })?
            .len();

        // Detect format
        let format = DatabaseHandler::detect_format(database_path)?;
        let format_str = match format {
            DatabaseFormat::Quichash => "quichash",
            DatabaseFormat::Hashdeep => "hashdeep",
        };

        // Read every digest; malformed lines are reported, not dropped.
        let read =
            DatabaseHandler::read_manifest_with_policy(database_path, FailurePolicy::Continue)?;
        let entries = helpers::entries_with_sizes(&read.manifest, format);

        // Collect statistics
        let total_files = entries.len();
        let mut algorithms: BTreeSet<String> = BTreeSet::new();
        for entry in &read.manifest.entries {
            for digest in &entry.digests {
                algorithms.insert(digest.algorithm.canonical_name().to_owned());
            }
        }
        let mut fast_mode_files = 0;
        let mut normal_mode_files = 0;
        let has_sizes = format == DatabaseFormat::Hashdeep;
        let mut total_file_size = 0_u64;
        for entry in entries.values() {
            if entry.fast_mode {
                fast_mode_files += 1;
            } else {
                normal_mode_files += 1;
            }
            total_file_size = total_file_size.saturating_add(entry.file_size.unwrap_or(0));
        }

        // Find duplicates
        let duplicate_groups = helpers::find_duplicates(&entries);
        let duplicate_group_count = duplicate_groups.len();
        let duplicate_files: usize = duplicate_groups.iter().map(|g| g.count).sum();
        let unique_hashes = total_files - duplicate_files + duplicate_group_count;

        // Calculate potential savings (logical sizes; hard links and sparse
        // or compressed files are not known from a database).
        let potential_savings: Option<u64> = has_sizes.then(|| {
            duplicate_groups
                .iter()
                .filter_map(|g| g.wasted_space)
                .fold(0_u64, u64::saturating_add)
        });

        Ok(AnalyzeReport {
            database_path: database_path.to_path_buf(),
            stats: AnalyzeStats {
                total_files,
                unique_hashes,
                duplicate_groups: duplicate_group_count,
                duplicate_files,
                database_file_size,
                database_format: format_str.to_string(),
                algorithms: algorithms.into_iter().collect(),
                fast_mode_files,
                normal_mode_files,
                total_file_size: has_sizes.then_some(total_file_size),
                potential_savings,
            },
            duplicate_groups,
            issues: read.issues,
        })
    }
}

impl Default for AnalyzeEngine {
    fn default() -> Self {
        Self::new()
    }
}
