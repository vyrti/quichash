//! Manifest comparison.
// Compares two hash databases and generates detailed comparison reports

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crate::database::{DatabaseEntry, DatabaseFormat, DatabaseHandler, DatabaseIssue};
use crate::error::HashUtilityError;
use crate::hash::{Algorithm, HashMode};
use crate::manifest::ManifestEntry;
use crate::operation::FailurePolicy;

mod report;

/// Metadata about a database file
#[derive(Debug, Clone, serde::Serialize)]
pub struct DatabaseInfo {
    /// Database path.
    #[serde(serialize_with = "crate::path_utils::serialize_path")]
    pub path: PathBuf,
    /// Detected format name.
    pub format: String,
    /// Database file size.
    pub size_bytes: u64,
    /// Number of parsed file entries.
    pub file_count: usize,
    /// Last-modified timestamp when available.
    pub modified: Option<String>,
    /// Malformed or conflicting lines that were skipped while reading.
    pub issues: Vec<DatabaseIssue>,
}

/// Result of comparing a single file between two databases
#[derive(Debug, Clone, serde::Serialize)]
pub struct ChangedFile {
    /// Path present in both databases.
    #[serde(serialize_with = "crate::path_utils::serialize_path")]
    pub path: PathBuf,
    /// Digest recorded in the first database.
    pub hash_db1: String,
    /// Digest recorded in the second database.
    pub hash_db2: String,
}

/// A file that was moved/renamed between databases
#[derive(Debug, Clone, serde::Serialize)]
pub struct MovedFile {
    /// Path in the first database.
    #[serde(serialize_with = "crate::path_utils::serialize_path")]
    pub from_path: PathBuf,
    /// Path in the second database.
    #[serde(serialize_with = "crate::path_utils::serialize_path")]
    pub to_path: PathBuf,
    /// Digest shared by both paths.
    pub hash: String,
}

/// Group of files with the same hash (duplicates)
#[derive(Debug, Clone, serde::Serialize)]
pub struct DuplicateGroup {
    /// Digest shared by every path in the group.
    pub hash: String,
    /// Paths with the shared digest.
    #[serde(serialize_with = "crate::path_utils::serialize_paths")]
    pub paths: Vec<PathBuf>,
    /// Number of paths in the group.
    pub count: usize,
}

/// Comprehensive comparison report between two databases
#[derive(Debug, Clone, serde::Serialize)]
pub struct CompareReport {
    /// Metadata for the first database.
    pub db1_info: DatabaseInfo,
    /// Metadata for the second database.
    pub db2_info: DatabaseInfo,
    /// Total entries in the first database.
    pub db1_total_files: usize,
    /// Total entries in the second database.
    pub db2_total_files: usize,
    /// Paths with equal digest values in both databases.
    pub unchanged_files: usize,
    /// Same paths whose digest values differ.
    pub changed_files: Vec<ChangedFile>,
    /// Equal digests associated with different paths.
    pub moved_files: Vec<MovedFile>,
    /// Paths found only in the first database.
    #[serde(serialize_with = "crate::path_utils::serialize_paths")]
    pub removed_files: Vec<PathBuf>,
    /// Paths found only in the second database.
    #[serde(serialize_with = "crate::path_utils::serialize_paths")]
    pub added_files: Vec<PathBuf>,
    /// Duplicate digest groups in the first database.
    pub duplicates_db1: Vec<DuplicateGroup>,
    /// Duplicate digest groups in the second database.
    pub duplicates_db2: Vec<DuplicateGroup>,
}

/// Engine for comparing two hash databases
pub struct CompareEngine;

impl CompareEngine {
    /// Create a new CompareEngine
    pub fn new() -> Self {
        CompareEngine
    }

    /// Compare two hash databases and generate a detailed report
    ///
    /// Every digest recorded for a file is used. Two entries hold the same
    /// content when they were hashed in the same mode and agree on every
    /// algorithm they share; digests from different algorithms or modes are
    /// never compared with each other. A path whose entries share no
    /// comparable digest is reported as changed. Moves are paired in path
    /// order, so the report is deterministic.
    ///
    /// # Arguments
    /// * `database1` - Path to the first database file
    /// * `database2` - Path to the second database file
    ///
    /// # Returns
    /// A CompareReport containing all comparison findings
    ///
    /// # Errors
    /// Returns an error if either database cannot be read
    pub fn compare(
        &self,
        database1: &Path,
        database2: &Path,
    ) -> Result<CompareReport, HashUtilityError> {
        if DatabaseHandler::verification_checksum_algorithm(database1)?.is_some()
            || DatabaseHandler::verification_checksum_algorithm(database2)?.is_some()
        {
            return Err(HashUtilityError::InvalidArguments {
                message: "two-column checksum files are supported only by verification".to_owned(),
            });
        }
        // Gather database metadata
        let mut db1_info = Self::get_database_info(database1)?;
        let mut db2_info = Self::get_database_info(database2)?;

        // Load both databases, keeping malformed-line reports.
        let read1 = DatabaseHandler::read_manifest_with_policy(database1, FailurePolicy::Continue)?;
        let read2 = DatabaseHandler::read_manifest_with_policy(database2, FailurePolicy::Continue)?;
        db1_info.issues = read1.issues;
        db2_info.issues = read2.issues;
        let db1: BTreeMap<&Path, &ManifestEntry> = read1
            .manifest
            .entries
            .iter()
            .map(|entry| (entry.relative_path.as_path(), entry))
            .collect();
        let db2: BTreeMap<&Path, &ManifestEntry> = read2
            .manifest
            .entries
            .iter()
            .map(|entry| (entry.relative_path.as_path(), entry))
            .collect();

        // Detect duplicates in each database
        let duplicates_db1 = typed_duplicates(&db1);
        let duplicates_db2 = typed_duplicates(&db2);

        // Classify files
        let mut unchanged_count = 0;
        let mut changed_files = Vec::new();
        let mut removed: Vec<&ManifestEntry> = Vec::new();
        for (path, entry1) in &db1 {
            match db2.get(path) {
                Some(entry2) => match first_difference(entry1, entry2) {
                    None => unchanged_count += 1,
                    Some((hash_db1, hash_db2)) => changed_files.push(ChangedFile {
                        path: path.to_path_buf(),
                        hash_db1,
                        hash_db2,
                    }),
                },
                None => removed.push(entry1),
            }
        }
        let added: Vec<&ManifestEntry> = db2
            .iter()
            .filter(|(path, _)| !db1.contains_key(*path))
            .map(|(_, entry)| *entry)
            .collect();

        // Detect moved files: a removed and an added entry with the same
        // content. Both lists are in path order and each added entry is
        // paired with the first unpaired removed entry that matches.
        let mut removed_by_digest: HashMap<(HashMode, Algorithm, &[u8]), Vec<usize>> =
            HashMap::new();
        for (index, entry) in removed.iter().enumerate() {
            for digest in &entry.digests {
                removed_by_digest
                    .entry((entry.mode, digest.algorithm, digest.as_bytes()))
                    .or_default()
                    .push(index);
            }
        }
        let mut paired = vec![false; removed.len()];
        let mut moved_files = Vec::new();
        let mut added_files = Vec::new();
        for entry in added {
            let candidate = entry
                .digests
                .iter()
                .filter_map(|digest| {
                    removed_by_digest.get(&(entry.mode, digest.algorithm, digest.as_bytes()))
                })
                .flatten()
                .copied()
                .filter(|&index| {
                    !paired[index] && first_difference(removed[index], entry).is_none()
                })
                .min();
            match candidate {
                Some(index) => {
                    paired[index] = true;
                    moved_files.push(MovedFile {
                        from_path: removed[index].relative_path.clone(),
                        to_path: entry.relative_path.clone(),
                        hash: primary_digest(entry),
                    });
                }
                None => added_files.push(entry.relative_path.clone()),
            }
        }
        let removed_files: Vec<PathBuf> = removed
            .iter()
            .zip(&paired)
            .filter(|(_, paired)| !**paired)
            .map(|(entry, _)| entry.relative_path.clone())
            .collect();

        // Sort results for consistent output
        moved_files.sort_by(|a, b| a.from_path.cmp(&b.from_path));

        // Update file counts in database info
        db1_info.file_count = db1.len();
        db2_info.file_count = db2.len();

        Ok(CompareReport {
            db1_info,
            db2_info,
            db1_total_files: db1.len(),
            db2_total_files: db2.len(),
            unchanged_files: unchanged_count,
            changed_files,
            moved_files,
            removed_files,
            added_files,
            duplicates_db1,
            duplicates_db2,
        })
    }

    /// Get metadata about a database file
    fn get_database_info(path: &Path) -> Result<DatabaseInfo, HashUtilityError> {
        use std::fs;

        // Get file metadata
        let metadata = fs::metadata(path).map_err(|e| {
            HashUtilityError::from_io_error(
                e,
                "reading database metadata",
                Some(path.to_path_buf()),
            )
        })?;

        // Detect format
        let format = DatabaseHandler::detect_format(path)?;
        let format_str = match format {
            DatabaseFormat::Quichash => "quichash",
            DatabaseFormat::Hashdeep => "hashdeep",
        };

        // Get modification time
        #[cfg(feature = "reporting")]
        let modified = metadata.modified().ok().map(|time| {
            let datetime: chrono::DateTime<chrono::Utc> = time.into();
            datetime.format("%Y-%m-%d %H:%M:%S UTC").to_string()
        });
        #[cfg(not(feature = "reporting"))]
        let modified = metadata.modified().ok().map(|time| format!("{time:?}"));

        Ok(DatabaseInfo {
            path: path.to_path_buf(),
            format: format_str.to_string(),
            size_bytes: metadata.len(),
            file_count: 0, // Will be updated after reading
            modified,
            issues: Vec::new(),
        })
    }

    /// Find duplicate hashes within a database
    /// Find duplicate files within a single database
    ///
    /// # Arguments
    /// * `database` - The database to search for duplicates
    ///
    /// # Returns
    /// A vector of DuplicateGroup, each containing files with the same hash
    pub fn find_duplicates(database: &HashMap<PathBuf, DatabaseEntry>) -> Vec<DuplicateGroup> {
        // Build a map from hash to list of paths
        let mut hash_to_paths: HashMap<String, Vec<PathBuf>> = HashMap::new();

        for (path, entry) in database {
            hash_to_paths
                .entry(entry.hash.clone())
                .or_default()
                .push(path.clone());
        }

        // Filter to only groups with more than one file (duplicates)
        let mut duplicates: Vec<DuplicateGroup> = hash_to_paths
            .into_iter()
            .filter(|(_, paths)| paths.len() > 1)
            .map(|(hash, mut paths)| {
                paths.sort();
                let count = paths.len();
                DuplicateGroup { hash, paths, count }
            })
            .collect();

        // Sort by hash for consistent output
        duplicates.sort_by(|a, b| a.hash.cmp(&b.hash));

        duplicates
    }
}

/// The first digest of an entry in canonical algorithm order, as hex.
fn primary_digest(entry: &ManifestEntry) -> String {
    entry
        .digests
        .iter()
        .min_by_key(|digest| digest.algorithm)
        .map(|digest| digest.to_hex())
        .unwrap_or_default()
}

/// `None` when two entries hold the same content: the same hash mode and
/// equal digests for every algorithm both record (at least one). Otherwise
/// the differing digests, or each entry's primary digest when nothing is
/// comparable.
fn first_difference(left: &ManifestEntry, right: &ManifestEntry) -> Option<(String, String)> {
    if left.mode == right.mode {
        let mut compared = false;
        for digest in &left.digests {
            if let Some(other) = right
                .digests
                .iter()
                .find(|other| other.algorithm == digest.algorithm)
            {
                if digest.as_bytes() != other.as_bytes() {
                    return Some((digest.to_hex(), other.to_hex()));
                }
                compared = true;
            }
        }
        if compared {
            return None;
        }
    }
    Some((primary_digest(left), primary_digest(right)))
}

/// Duplicate groups keyed by each entry's primary digest, its algorithm, and
/// its hash mode.
fn typed_duplicates(database: &BTreeMap<&Path, &ManifestEntry>) -> Vec<DuplicateGroup> {
    let mut groups: BTreeMap<(String, Algorithm, HashMode), Vec<PathBuf>> = BTreeMap::new();
    for (path, entry) in database {
        if let Some(digest) = entry.digests.iter().min_by_key(|digest| digest.algorithm) {
            groups
                .entry((digest.to_hex(), digest.algorithm, entry.mode))
                .or_default()
                .push(path.to_path_buf());
        }
    }
    groups
        .into_iter()
        .filter(|(_, paths)| paths.len() > 1)
        .map(|((hash, _, _), paths)| DuplicateGroup {
            hash,
            count: paths.len(),
            paths,
        })
        .collect()
}

impl Default for CompareEngine {
    fn default() -> Self {
        Self::new()
    }
}
