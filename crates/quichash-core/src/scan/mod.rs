//! Recursive directory scanning.
// Handles recursive directory traversal and hash computation

use crossbeam_channel::Sender;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::database::DatabaseFormat;
use crate::error::HashUtilityError;
use crate::hash::{Algorithm, HashComputer};
use crate::ignore_handler::IgnoreHandler;
use crate::manifest::OperationIssue;
use crate::output::{AtomicFile, canonical_location};

mod parallel;
mod sequential;

/// Backward-compatible error name for directory scan operations.
pub type ScanError = HashUtilityError;

/// Statistics collected during a directory scan
#[derive(Debug, Clone, serde::Serialize)]
pub struct ScanStats {
    /// Number of files hashed successfully.
    pub files_processed: usize,
    /// Number of files that could not be processed.
    pub files_failed: usize,
    /// Sum of sizes of successfully processed files.
    pub total_bytes: u64,
    #[serde(serialize_with = "serialize_duration")]
    /// Elapsed scan time, serialized as seconds.
    pub duration: Duration,
    /// Directory that database paths are relative to: the scanned directory,
    /// or the closest common ancestor when several directories were scanned.
    #[serde(serialize_with = "crate::path_utils::serialize_path")]
    pub base_directory: PathBuf,
    /// Files that could not be hashed or recorded and directories that could
    /// not be listed. Any failure means the database is incomplete.
    pub failures: Vec<OperationIssue>,
}

// Helper function to serialize Duration as seconds
fn serialize_duration<S>(duration: &Duration, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_f64(duration.as_secs_f64())
}

/// One successfully hashed file, before it is written.
pub(crate) struct ScannedFile {
    /// Absolute path below one of the canonical scan roots.
    pub(crate) path: PathBuf,
    pub(crate) hash: String,
    pub(crate) size: u64,
}

/// Hashing results collected from every scan root.
#[derive(Default)]
pub(crate) struct ScanResults {
    pub(crate) files: Vec<ScannedFile>,
    pub(crate) files_failed: usize,
    pub(crate) failures: Vec<OperationIssue>,
}

impl ScanResults {
    pub(crate) fn fail_file(&mut self, path: PathBuf, error: &HashUtilityError) {
        self.files_failed += 1;
        self.failures.push(issue(Some(path), error));
    }
}

pub(crate) fn issue(path: Option<PathBuf>, error: &HashUtilityError) -> OperationIssue {
    OperationIssue {
        path,
        message: error.to_string(),
    }
}

/// A canonical scan root together with its `.hashignore` rules.
pub(crate) struct ScanRoot {
    pub(crate) path: PathBuf,
    pub(crate) ignore: Option<Arc<IgnoreHandler>>,
}

/// Engine for scanning directories and generating hash databases
pub struct ScanEngine {
    computer: HashComputer,
    parallel: bool,
    fast_mode: bool,
    use_ignore: bool,
    compress: bool,
    format: DatabaseFormat,
    excluded_output: Option<PathBuf>,
}

impl ScanEngine {
    /// Create a new ScanEngine with default settings
    pub fn new() -> Self {
        Self::with_parallel(false)
    }

    /// Create a new ScanEngine with parallel processing enabled
    pub fn with_parallel(parallel: bool) -> Self {
        Self {
            computer: HashComputer::new(),
            parallel,
            fast_mode: false,
            use_ignore: true,
            compress: false,
            format: DatabaseFormat::Quichash,
            excluded_output: None,
        }
    }

    /// Enable or disable fast mode for large file hashing
    pub fn with_fast_mode(mut self, fast_mode: bool) -> Self {
        self.fast_mode = fast_mode;
        self
    }

    /// Enable or disable .hashignore file support
    pub fn with_ignore(mut self, use_ignore: bool) -> Self {
        self.use_ignore = use_ignore;
        self
    }

    /// Set the output format
    pub fn with_format(mut self, format: DatabaseFormat) -> Self {
        self.format = format;
        self
    }

    /// Write the database through Zstandard compression.
    ///
    /// Only the QuicHash format can be compressed. The caller chooses the
    /// output name; see [`crate::database::DatabaseHandler::canonical_output_path`].
    pub fn with_compression(mut self, compress: bool) -> Self {
        self.compress = compress;
        self
    }

    /// Exclude an additional output path from traversal.
    ///
    /// The output database and its temporary file are always excluded; this
    /// adds one more path, for example another database written next to it.
    pub fn with_excluded_output(mut self, path: impl Into<PathBuf>) -> Self {
        self.excluded_output = Some(path.into());
        self
    }

    /// Scan a directory recursively and write hash database to output file
    ///
    /// # Arguments
    /// * `root` - Root directory to scan
    /// * `algorithm` - Hash algorithm to use
    /// * `output` - Output file path for hash database
    ///
    /// # Returns
    /// Statistics about the scan operation
    pub fn scan_directory(
        &self,
        root: &Path,
        algorithm: &str,
        output: &Path,
    ) -> Result<ScanStats, ScanError> {
        self.scan_directories(&[root.to_owned()], algorithm, output)
    }

    /// Scan several directories into one database.
    ///
    /// Paths are written relative to the closest common ancestor of the
    /// directories (reported as [`ScanStats::base_directory`]), so files from
    /// different directories cannot collide; verify the database against
    /// that directory. A directory nested inside another one is scanned once.
    ///
    /// The database is written to a temporary file and moves to `output`
    /// only when complete, so an existing database is never truncated by a
    /// failed scan. Entries are sorted by path. Files that cannot be hashed
    /// are skipped and reported in [`ScanStats::failures`].
    pub fn scan_directories(
        &self,
        roots: &[PathBuf],
        algorithm: &str,
        output: &Path,
    ) -> Result<ScanStats, ScanError> {
        let start_time = Instant::now();
        let parsed = Algorithm::from_str(algorithm)?;
        if !parsed.is_available() {
            return Err(HashUtilityError::AlgorithmUnavailable {
                algorithm: parsed.to_string(),
                feature: parsed.required_feature(),
            });
        }
        if self.compress && self.format == DatabaseFormat::Hashdeep {
            return Err(HashUtilityError::InvalidArguments {
                message:
                    "hashdeep output cannot be compressed; use QuicHash format with --compress"
                        .to_owned(),
            });
        }
        let (base_directory, roots) = self.prepare_roots(roots)?;

        let file = AtomicFile::create(output)?;
        let excluded: Vec<PathBuf> = [
            Some(file.temporary_path()),
            Some(file.destination()),
            Some(output),
            self.excluded_output.as_deref(),
        ]
        .into_iter()
        .flatten()
        .filter_map(canonical_location)
        .collect();

        let algorithm_name = parsed.canonical_name();
        let mut results = if self.parallel {
            parallel::scan_parallel(self.fast_mode, &roots, &excluded, algorithm_name)?
        } else {
            sequential::scan_sequential(
                &self.computer,
                self.fast_mode,
                &roots,
                &excluded,
                algorithm_name,
            )?
        };

        let mut files = std::mem::take(&mut results.files);
        files.sort_by_cached_key(|file| {
            crate::manifest::canonical_path_bytes(relative_to(&file.path, &base_directory))
        });
        let mut written = Vec::with_capacity(files.len());
        let mut write = |writer: &mut dyn Write| {
            self.write_database(
                writer,
                algorithm_name,
                &files,
                &base_directory,
                &mut written,
                output,
            )
        };
        let file = if self.compress {
            crate::database::compression::compress_into(file, output, write)?
        } else {
            let mut file = file;
            write(&mut file)?;
            file
        };
        file.commit()?;

        let mut files_processed = 0;
        let mut total_bytes = 0_u64;
        for (file, result) in files.into_iter().zip(written) {
            match result {
                Ok(()) => {
                    files_processed += 1;
                    total_bytes = total_bytes.saturating_add(file.size);
                }
                Err(error) => results.fail_file(file.path, &error),
            }
        }
        results
            .failures
            .sort_by(|left, right| left.path.cmp(&right.path));
        Ok(ScanStats {
            files_processed,
            files_failed: results.files_failed,
            total_bytes,
            duration: start_time.elapsed(),
            base_directory,
            failures: results.failures,
        })
    }

    /// Canonicalize roots, require directories, drop roots nested in other
    /// roots, and return their closest common ancestor.
    fn prepare_roots(&self, roots: &[PathBuf]) -> Result<(PathBuf, Vec<ScanRoot>), ScanError> {
        if roots.is_empty() {
            return Err(HashUtilityError::InvalidArguments {
                message: "at least one directory to scan is required".to_owned(),
            });
        }
        let mut canonical = Vec::with_capacity(roots.len());
        for root in roots {
            let path = root.canonicalize().map_err(|e| {
                HashUtilityError::from_io_error(e, "scanning directory", Some(root.to_path_buf()))
            })?;
            if !path.is_dir() {
                return Err(HashUtilityError::DirectoryNotFound {
                    path: root.to_path_buf(),
                });
            }
            canonical.push(path);
        }
        canonical.sort();
        canonical.dedup();
        let mut kept: Vec<PathBuf> = Vec::with_capacity(canonical.len());
        for path in canonical {
            if !kept.iter().any(|root| path.starts_with(root)) {
                kept.push(path);
            }
        }
        let mut base = kept[0].clone();
        for root in &kept[1..] {
            while !root.starts_with(&base) && base.pop() {}
        }
        let roots = kept
            .into_iter()
            .map(|path| {
                let ignore = if self.use_ignore {
                    Some(Arc::new(IgnoreHandler::new(&path)?))
                } else {
                    None
                };
                Ok(ScanRoot { path, ignore })
            })
            .collect::<Result<_, HashUtilityError>>()?;
        Ok((base, roots))
    }

    /// Write the header and one row per file. `written` receives one result
    /// per file; a file whose name the format cannot represent is skipped.
    fn write_database(
        &self,
        writer: &mut dyn Write,
        algorithm: &str,
        files: &[ScannedFile],
        base: &Path,
        written: &mut Vec<Result<(), HashUtilityError>>,
        output: &Path,
    ) -> Result<(), HashUtilityError> {
        let write_error = |error: std::io::Error| {
            HashUtilityError::from_io_error(error, "writing database", Some(output.to_owned()))
        };
        let mut writer = std::io::BufWriter::new(writer);
        if self.format == DatabaseFormat::Hashdeep {
            crate::database::hashdeep::write_hashdeep_header(&mut writer, &[algorithm.to_owned()])
                .map_err(write_error)?;
        }
        for file in files {
            let path = relative_to(&file.path, base);
            let result = match self.format {
                DatabaseFormat::Quichash => crate::database::quichash::write_entry(
                    &mut writer,
                    &file.hash,
                    algorithm,
                    self.fast_mode,
                    path,
                ),
                DatabaseFormat::Hashdeep => crate::database::hashdeep::write_hashdeep_entry(
                    &mut writer,
                    file.size,
                    std::slice::from_ref(&file.hash),
                    path,
                ),
            };
            match result {
                Ok(()) => written.push(Ok(())),
                // Nothing was written for a name the format cannot hold.
                Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {
                    written.push(Err(HashUtilityError::DatabaseWriteError {
                        path: file.path.clone(),
                        reason: error.to_string(),
                    }));
                }
                Err(error) => return Err(write_error(error)),
            }
        }
        writer.flush().map_err(write_error)
    }

    /// Walk directory using dua-core and send file paths to channel as they're discovered
    ///
    /// Returns an error if any part of the tree could not be listed, after
    /// sending every file that could be.
    pub fn walk_directory_streaming(
        root: &Path,
        sender: Sender<PathBuf>,
        use_ignore: bool,
        exclude_file: Option<&Path>,
        additional_exclude_file: Option<&Path>,
        total_files_discovered: Arc<Mutex<usize>>,
    ) -> Result<(), ScanError> {
        let ignore = if use_ignore {
            Some(Arc::new(IgnoreHandler::new(root)?))
        } else {
            None
        };
        let excluded: Vec<PathBuf> = [exclude_file, additional_exclude_file]
            .into_iter()
            .flatten()
            .flat_map(|path| [Some(path.to_owned()), canonical_location(path)])
            .flatten()
            .collect();
        let root = ScanRoot {
            path: root.to_owned(),
            ignore,
        };
        let mut failures = Vec::new();
        let discovered = parallel::walk_root(&root, &sender, &excluded, &mut failures);
        *total_files_discovered
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) += discovered;
        match failures.into_iter().next() {
            Some(failure) => Err(HashUtilityError::VerificationFailed {
                reason: failure.message,
            }),
            None => Ok(()),
        }
    }

    /// Helper function for collecting files
    pub fn collect_files(&self, root: &Path) -> Result<Vec<PathBuf>, ScanError> {
        self.collect_files_with_exclusion(root, None)
    }

    /// Helper function for collecting files with exclusion
    ///
    /// Fails if any part of the tree could not be listed.
    pub fn collect_files_with_exclusion(
        &self,
        root: &Path,
        exclude_file: Option<&Path>,
    ) -> Result<Vec<PathBuf>, ScanError> {
        if !root.is_dir() {
            return Err(HashUtilityError::DirectoryNotFound {
                path: root.to_path_buf(),
            });
        }
        let ignore = if self.use_ignore {
            Some(Arc::new(IgnoreHandler::new(root)?))
        } else {
            None
        };
        let excluded: Vec<PathBuf> = exclude_file
            .into_iter()
            .flat_map(|path| [Some(path.to_owned()), canonical_location(path)])
            .flatten()
            .collect();
        let root = ScanRoot {
            path: root.to_owned(),
            ignore,
        };
        let mut files = Vec::new();
        let mut failures = Vec::new();
        sequential::collect_files(&root, &excluded, &mut files, &mut failures);
        match failures.into_iter().next() {
            Some(failure) => Err(HashUtilityError::VerificationFailed {
                reason: failure.message,
            }),
            None => Ok(files),
        }
    }
}

impl Default for ScanEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// `path` relative to `base`, or unchanged when it is not below `base`.
fn relative_to<'a>(path: &'a Path, base: &Path) -> &'a Path {
    path.strip_prefix(base).unwrap_or(path)
}

/// Whether a discovered file should be skipped: an excluded output, or a path
/// matched by the root's `.hashignore` rules.
pub(crate) fn is_excluded(
    root: &ScanRoot,
    excluded: &[PathBuf],
    path: &Path,
    is_dir: bool,
) -> bool {
    if !is_dir && excluded.iter().any(|excluded| excluded == path) {
        return true;
    }
    match (&root.ignore, path.strip_prefix(&root.path)) {
        (Some(handler), Ok(relative)) => handler.should_ignore(relative, is_dir),
        _ => false,
    }
}
