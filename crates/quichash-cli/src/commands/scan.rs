use std::ffi::OsStr;
use std::path::Path;

use quichash_core::database::{self, DatabaseFormat};
use quichash_core::error::HashUtilityError;
use quichash_core::path_utils::{display_path, path_text};
use quichash_core::scan::{self, ScanEngine};

use super::{Completion, expand_pattern};

/// Handle the scan command: scan directory and write database
///
/// Returns [`Completion::IssuesFound`] when some files could not be hashed
/// or some directories could not be read; the database is then incomplete.
#[allow(clippy::too_many_arguments)]
pub fn handle_scan_command(
    directory_pattern: &OsStr,
    algorithm: &str,
    output: &Path,
    parallel: bool,
    fast: bool,
    format_str: &str,
    json: bool,
    compress: bool,
) -> Result<Completion, HashUtilityError> {
    // Parse format string
    let format = match format_str.to_lowercase().as_str() {
        "quichash" => DatabaseFormat::Quichash,
        "hashdeep" => DatabaseFormat::Hashdeep,
        _ => {
            return Err(HashUtilityError::InvalidArguments {
                message: format!(
                    "Invalid format '{}'. Valid formats are: quichash, hashdeep",
                    format_str
                ),
            });
        }
    };

    if compress && format == DatabaseFormat::Hashdeep {
        return Err(HashUtilityError::InvalidArguments {
            message: "hashdeep output cannot be compressed; use QuicHash format with --compress"
                .to_owned(),
        });
    }

    let final_output_path =
        database::DatabaseHandler::canonical_output_path(output, format, compress)?;

    // Expand wildcard pattern to get list of directories
    let directories = expand_pattern(directory_pattern)?;

    // Verify all matched paths are directories
    for dir in &directories {
        if !dir.is_dir() {
            return Err(HashUtilityError::InvalidArguments {
                message: format!("Path '{}' is not a directory", display_path(dir)),
            });
        }
    }

    if !json {
        for directory in &directories {
            outln!("Scanning directory: {}", display_path(directory));
        }
        if fast {
            outln!("Fast mode enabled: sampling first, middle, and last 100MB of large files");
        }
    }

    let engine = ScanEngine::with_parallel(parallel)
        .with_fast_mode(fast)
        .with_format(format)
        .with_compression(compress);

    // Several directories go into one database with paths relative to their
    // common parent, so equal relative names cannot collide.
    let stats = engine.scan_directories(&directories, algorithm, &final_output_path)?;
    let completion = Completion::from_issues(!stats.failures.is_empty());

    if !json {
        outln!("\nScan complete!");
        outln!("Files processed: {}", stats.files_processed);
        outln!("Files failed: {}", stats.files_failed);
        outln!(
            "Total bytes: {} ({:.2} MB)",
            stats.total_bytes,
            stats.total_bytes as f64 / 1_048_576.0
        );
        outln!("Duration: {:.2}s", stats.duration.as_secs_f64());
        if stats.duration.as_secs_f64() > 0.0 {
            outln!(
                "Throughput: {:.2} MB/s",
                (stats.total_bytes as f64 / 1_048_576.0) / stats.duration.as_secs_f64()
            );
        }
        if directories.len() > 1 {
            outln!(
                "Paths are relative to: {} (verify against this directory)",
                display_path(&stats.base_directory)
            );
        }
        outln!("Output written to: {}", display_path(&final_output_path));
    }

    if !stats.failures.is_empty() {
        errln!(
            "Warning: {} item(s) could not be scanned; the database is incomplete:",
            stats.failures.len()
        );
        for failure in &stats.failures {
            let message = failure.message.replace('\n', " ");
            match &failure.path {
                Some(path) => errln!("  {}: {}", display_path(path), message),
                None => errln!("  {}", message),
            }
        }
    }

    // Output results in JSON if requested
    if json {
        #[derive(serde::Serialize)]
        struct ScanOutput {
            stats: scan::ScanStats,
            metadata: ScanMetadata,
        }

        #[derive(serde::Serialize)]
        struct ScanMetadata {
            timestamp: String,
            directory_pattern: String,
            #[serde(serialize_with = "quichash_core::path_utils::serialize_paths")]
            directories_scanned: Vec<std::path::PathBuf>,
            algorithm: String,
            #[serde(serialize_with = "quichash_core::path_utils::serialize_path")]
            output_file: std::path::PathBuf,
            parallel: bool,
            fast_mode: bool,
            format: String,
        }

        let output = ScanOutput {
            stats,
            metadata: ScanMetadata {
                timestamp: chrono::Utc::now().to_rfc3339(),
                directory_pattern: path_text(directory_pattern.as_ref()).into_owned(),
                directories_scanned: directories,
                algorithm: algorithm.to_string(),
                output_file: final_output_path,
                parallel,
                fast_mode: fast,
                format: match format {
                    DatabaseFormat::Quichash => "quichash",
                    DatabaseFormat::Hashdeep => "hashdeep",
                }
                .to_owned(),
            },
        };

        let json_output = serde_json::to_string_pretty(&output).map_err(|e| {
            HashUtilityError::InvalidArguments {
                message: format!("Failed to serialize JSON: {}", e),
            }
        })?;

        outln!("{}", json_output);
    }

    Ok(completion)
}
