use std::ffi::OsStr;

use quichash_core::error::HashUtilityError;
use quichash_core::path_utils::{display_path, path_text};
use quichash_core::verify::{self, VerifyEngine};

use super::{Completion, expand_pattern};

/// Handle the verify command: compare database with directory
///
/// Returns [`Completion::IssuesFound`] when any file changed, is missing, is
/// new, or could not be checked, so that the process exits with status 1.
pub fn handle_verify_command(
    database_pattern: &OsStr,
    directory_pattern: &OsStr,
    parallel: bool,
    json: bool,
) -> Result<Completion, HashUtilityError> {
    let engine = VerifyEngine::with_parallel(parallel);

    // Expand wildcard patterns
    let databases = expand_pattern(database_pattern)?;
    let directories = expand_pattern(directory_pattern)?;

    // Verify all matched paths are valid
    for db in &databases {
        if !db.is_file() {
            return Err(HashUtilityError::InvalidArguments {
                message: format!("Database path '{}' is not a file", display_path(db)),
            });
        }
    }

    for dir in &directories {
        if !dir.is_dir() {
            return Err(HashUtilityError::InvalidArguments {
                message: format!("Path '{}' is not a directory", display_path(dir)),
            });
        }
    }

    // Run verification for all combinations of databases and directories
    let mut all_reports = Vec::new();

    for database in &databases {
        for directory in &directories {
            let report = engine.verify(database, directory)?;
            all_reports.push((database.clone(), directory.clone(), report));
        }
    }

    // Aggregate results if multiple verifications were performed
    let report = if all_reports.len() == 1 {
        // Single verification - use the report as-is
        all_reports.remove(0).2
    } else {
        // Multiple verifications - aggregate the reports
        let mut aggregated_report = verify::VerifyReport {
            matches: 0,
            mismatches: Vec::new(),
            missing_files: Vec::new(),
            new_files: Vec::new(),
            failures: Vec::new(),
        };

        for (db, dir, report) in all_reports {
            if !json {
                outln!(
                    "\n=== Verification: {} against {} ===",
                    display_path(&db),
                    display_path(&dir)
                );
                display_verify_report(&report);
            }

            aggregated_report.matches += report.matches;
            aggregated_report.mismatches.extend(report.mismatches);
            aggregated_report.missing_files.extend(report.missing_files);
            aggregated_report.new_files.extend(report.new_files);
            aggregated_report.failures.extend(report.failures);
        }
        aggregated_report
    };
    let completion = Completion::from_issues(report.has_issues());

    // Output results based on format
    if json {
        #[derive(serde::Serialize)]
        struct VerifyOutput {
            report: verify::VerifyReport,
            metadata: VerifyMetadata,
        }

        #[derive(serde::Serialize)]
        struct VerifyMetadata {
            timestamp: String,
            database_pattern: String,
            directory_pattern: String,
            #[serde(serialize_with = "quichash_core::path_utils::serialize_paths")]
            databases_verified: Vec<std::path::PathBuf>,
            #[serde(serialize_with = "quichash_core::path_utils::serialize_paths")]
            directories_verified: Vec<std::path::PathBuf>,
        }

        let output = VerifyOutput {
            report,
            metadata: VerifyMetadata {
                timestamp: chrono::Utc::now().to_rfc3339(),
                database_pattern: path_text(database_pattern.as_ref()).into_owned(),
                directory_pattern: path_text(directory_pattern.as_ref()).into_owned(),
                databases_verified: databases,
                directories_verified: directories,
            },
        };

        let json_output = serde_json::to_string_pretty(&output).map_err(|e| {
            HashUtilityError::InvalidArguments {
                message: format!("Failed to serialize JSON: {}", e),
            }
        })?;

        outln!("{}", json_output);
    } else {
        // Display report in plain text
        display_verify_report(&report);
    }

    Ok(completion)
}

fn display_verify_report(report: &verify::VerifyReport) {
    let has_issues = report.has_issues();
    outln!("\n================================================================");
    outln!(
        "{}",
        if has_issues {
            "                  FILE CHANGES DETECTED                         "
        } else {
            "                       ALL GOOD                                 "
        }
    );
    outln!("================================================================\n");
    outln!("Verification Summary:");
    outln!("  Matches:        {}", report.matches);
    outln!("  Mismatches:     {}", report.mismatches.len());
    outln!("  Missing files:  {}", report.missing_files.len());
    outln!("  New files:      {}", report.new_files.len());
    outln!("  Failures:       {}", report.failures.len());
    if !has_issues {
        outln!("\nAll files match the database. No changes detected.");
        outln!("Total files verified: {}", report.matches);
        return;
    }
    if !report.mismatches.is_empty() {
        outln!(
            "\n--- Files with Changed Hashes ({}) ---",
            report.mismatches.len()
        );
        for mismatch in &report.mismatches {
            outln!("\n  File: {}", display_path(&mismatch.path));
            outln!("    Expected: {}", mismatch.expected);
            outln!("    Actual:   {}", mismatch.actual);
        }
        outln!("----------------------------------------------------------------");
    }
    if !report.missing_files.is_empty() {
        outln!("\n--- Deleted Files ({}) ---", report.missing_files.len());
        outln!("(in database but not in filesystem)");
        for path in &report.missing_files {
            outln!("  - {}", display_path(path));
        }
        outln!("----------------------------------------------------------------");
    }
    if !report.new_files.is_empty() {
        outln!("\n--- New Files ({}) ---", report.new_files.len());
        outln!("(in filesystem but not in database)");
        for path in &report.new_files {
            outln!("  + {}", display_path(path));
        }
        outln!("----------------------------------------------------------------");
    }
    if !report.failures.is_empty() {
        outln!("\n--- Failures ({}) ---", report.failures.len());
        outln!("(could not be verified; verification is incomplete)");
        for failure in &report.failures {
            // Messages can quote file names, so keep them on one line.
            let message = failure.message.replace('\n', " ");
            match &failure.path {
                Some(path) => outln!("  ! {}: {}", display_path(path), message),
                None => outln!("  ! {}", message),
            }
        }
        outln!("----------------------------------------------------------------");
    }
    outln!("\n================================================================");
    outln!(
        "Total files checked:      {}",
        report.matches + report.mismatches.len()
    );
    outln!(
        "Total files in database:  {}",
        report.matches + report.mismatches.len() + report.missing_files.len()
    );
    outln!(
        "Total files in filesystem: {}",
        report.matches + report.mismatches.len() + report.new_files.len()
    );
    outln!("================================================================");
}
