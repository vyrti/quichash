use std::path::Path;

use quichash_core::dedup::DedupEngine;
use quichash_core::error::HashUtilityError;
use quichash_core::output::write_atomic;
use quichash_core::path_utils::display_path;

/// Handle the dedup command: find duplicate files in a directory
pub fn handle_dedup_command(
    directory: &Path,
    fast: bool,
    output: Option<&Path>,
    json: bool,
) -> Result<(), HashUtilityError> {
    // Create dedup engine with appropriate settings
    let engine = DedupEngine::new().with_fast_mode(fast).with_parallel(true); // Always use parallel for better performance

    // Find duplicates
    let report = engine.find_duplicates(directory)?;

    // Format output based on json flag
    let output_content = if json {
        report
            .to_json()
            .map_err(|e| HashUtilityError::InvalidArguments {
                message: format!("Failed to serialize JSON: {}", e),
            })?
    } else {
        // For plain text, we'll use the display method which prints directly
        // So we need to capture it as a string
        use std::fmt::Write;
        let mut output_str = String::new();

        // Manually format the report
        writeln!(&mut output_str, "\n=== Duplicate Files Report ===\n").unwrap();
        writeln!(&mut output_str, "Summary:").unwrap();
        writeln!(
            &mut output_str,
            "  Files scanned:     {}",
            report.stats.files_scanned
        )
        .unwrap();
        writeln!(
            &mut output_str,
            "  Files failed:      {}",
            report.stats.files_failed
        )
        .unwrap();
        writeln!(
            &mut output_str,
            "  Total bytes:       {} ({:.2} MB)",
            report.stats.total_bytes,
            report.stats.total_bytes as f64 / 1_048_576.0
        )
        .unwrap();
        writeln!(
            &mut output_str,
            "  Duplicate groups:  {}",
            report.stats.duplicate_groups
        )
        .unwrap();
        writeln!(
            &mut output_str,
            "  Duplicate files:   {}",
            report.stats.duplicate_files
        )
        .unwrap();
        writeln!(
            &mut output_str,
            "  Wasted space:      {} ({:.2} MB)",
            report.stats.wasted_space,
            report.stats.wasted_space as f64 / 1_048_576.0
        )
        .unwrap();
        writeln!(
            &mut output_str,
            "  Duration:          {:.2}s",
            report.stats.duration.as_secs_f64()
        )
        .unwrap();

        if report.stats.duration.as_secs_f64() > 0.0 {
            let throughput_mbps = (report.stats.total_bytes as f64 / 1_048_576.0)
                / report.stats.duration.as_secs_f64();
            writeln!(
                &mut output_str,
                "  Throughput:        {:.2} MB/s",
                throughput_mbps
            )
            .unwrap();
        }

        if !report.duplicate_groups.is_empty() {
            writeln!(
                &mut output_str,
                "\nDuplicate Groups (sorted by wasted space):"
            )
            .unwrap();
            for group in &report.duplicate_groups {
                writeln!(
                    &mut output_str,
                    "\n  Hash: {} ({} files, {} bytes each, {} bytes wasted)",
                    group.hash, group.count, group.file_size, group.wasted_space
                )
                .unwrap();
                for path in &group.paths {
                    writeln!(&mut output_str, "    {}", display_path(path)).unwrap();
                }
            }
        } else {
            writeln!(&mut output_str, "\nNo duplicate files found.").unwrap();
        }

        writeln!(&mut output_str).unwrap();
        output_str
    };

    // Write to output destination
    if let Some(output_path) = output {
        // Write to file, replacing it only once complete
        write_atomic(output_path, output_content.as_bytes())?;

        // Display summary to stdout
        outln!("Dedup report written to: {}", display_path(output_path));
        outln!("\nSummary:");
        outln!("  Files scanned:     {}", report.stats.files_scanned);
        outln!("  Duplicate groups:  {}", report.stats.duplicate_groups);
        outln!("  Duplicate files:   {}", report.stats.duplicate_files);
        outln!(
            "  Wasted space:      {} ({:.2} MB)",
            report.stats.wasted_space,
            report.stats.wasted_space as f64 / 1_048_576.0
        );
    } else {
        // Write to stdout
        out!("{}", output_content);
    }

    Ok(())
}
