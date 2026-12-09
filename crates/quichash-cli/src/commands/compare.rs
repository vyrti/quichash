use std::path::Path;

use quichash_core::compare::CompareEngine;
use quichash_core::error::HashUtilityError;
use quichash_core::output::{ensure_not_input, write_atomic};
use quichash_core::path_utils::display_path;

/// Handle the compare command: compare two hash databases
pub fn handle_compare_command(
    database1: &Path,
    database2: &Path,
    output: Option<&Path>,
    format: &str,
) -> Result<(), HashUtilityError> {
    if let Some(output_path) = output {
        ensure_not_input(output_path, &[database1, database2])?;
    }

    // Create compare engine and run comparison
    let engine = CompareEngine::new();
    let report = engine.compare(database1, database2)?;

    // Format output based on requested format
    let output_content = match format.to_lowercase().as_str() {
        "plain-text" | "plain" | "text" => report.to_plain_text(),
        "json" => report
            .to_json()
            .map_err(|e| HashUtilityError::InvalidArguments {
                message: format!("Failed to serialize JSON: {}", e),
            })?,
        "hashdeep" => report.to_hashdeep(),
        _ => {
            return Err(HashUtilityError::InvalidArguments {
                message: format!(
                    "Invalid format '{}'. Valid formats are: plain-text, json, hashdeep",
                    format
                ),
            });
        }
    };

    // Write to output destination
    if let Some(output_path) = output {
        // Write to file, replacing it only once complete
        write_atomic(output_path, output_content.as_bytes())?;

        // Display summary to stdout
        outln!(
            "Comparison report written to: {}",
            display_path(output_path)
        );
        outln!("\nDatabases:");
        outln!(
            "  DB1: {} ({} files)",
            display_path(&report.db1_info.path),
            report.db1_total_files
        );
        outln!(
            "  DB2: {} ({} files)",
            display_path(&report.db2_info.path),
            report.db2_total_files
        );
        outln!("\nSummary:");
        outln!("  Unchanged:  {} files", report.unchanged_files);
        outln!("  Changed:    {} files", report.changed_files.len());
        outln!("  Moved:      {} files", report.moved_files.len());
        outln!("  Removed:    {} files", report.removed_files.len());
        outln!("  Added:      {} files", report.added_files.len());
    } else {
        // Write to stdout
        out!("{}", output_content);
    }

    Ok(())
}
