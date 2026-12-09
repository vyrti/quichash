use std::path::Path;

use quichash_core::analyze::AnalyzeEngine;
use quichash_core::error::HashUtilityError;
use quichash_core::output::{ensure_not_input, write_atomic};
use quichash_core::path_utils::display_path;

/// Handle the analyze command: analyze a hash database and display statistics
pub fn handle_analyze_command(
    database: &Path,
    json: bool,
    output: Option<&Path>,
) -> Result<(), HashUtilityError> {
    if let Some(output_path) = output {
        ensure_not_input(output_path, &[database])?;
    }

    // Create analyze engine and run analysis
    let engine = AnalyzeEngine::new();
    let report = engine.analyze(database)?;

    // Format output based on json flag
    let output_content = if json {
        report
            .to_json()
            .map_err(|e| HashUtilityError::InvalidArguments {
                message: format!("Failed to serialize JSON: {}", e),
            })?
    } else {
        report.to_plain_text()
    };

    // Write to output destination
    if let Some(output_path) = output {
        // Write to file, replacing it only once complete
        write_atomic(output_path, output_content.as_bytes())?;

        // Display summary to stdout
        outln!("Analysis report written to: {}", display_path(output_path));
        outln!("\nSummary:");
        outln!("  Total files:        {}", report.stats.total_files);
        outln!("  Unique hashes:      {}", report.stats.unique_hashes);
        outln!("  Duplicate groups:   {}", report.stats.duplicate_groups);
        outln!("  Duplicate files:    {}", report.stats.duplicate_files);
        if let Some(savings) = report.stats.potential_savings {
            outln!(
                "  Potential savings:  {} ({:.2} MB)",
                savings,
                savings as f64 / 1_048_576.0
            );
        }
    } else {
        // Write to stdout
        out!("{}", output_content);
    }

    Ok(())
}
