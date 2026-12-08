use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use quichash_core::error::HashUtilityError;
use quichash_core::hash::{self, HashComputer};
use quichash_core::output::{ensure_not_input, write_atomic};
use quichash_core::path_utils::{checksum_path_field, display_path};

use super::expand_pattern;

/// Handle the hash command: compute and display hash(es) for a file, text, or stdin
pub fn handle_hash_command(
    file_pattern: Option<&OsStr>,
    text: Option<&str>,
    algorithms: &[String],
    output: Option<&Path>,
    fast: bool,
    json: bool,
) -> Result<(), HashUtilityError> {
    let computer = HashComputer::new();

    // Compute hashes for all specified algorithms
    let results = match (file_pattern, text) {
        (Some(pattern), None) => {
            // Expand wildcard pattern to get list of files
            let files = expand_pattern(pattern)?;
            if let Some(output) = output {
                let inputs: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
                ensure_not_input(output, &inputs)?;
            }

            // Hash all matched files, every algorithm in one pass per file
            let mut all_results = Vec::new();
            for file_path in files {
                let file_results = if fast {
                    computer.compute_multiple_hashes_fast(&file_path, algorithms)?
                } else {
                    computer.compute_multiple_hashes(&file_path, algorithms)?
                };
                all_results.extend(file_results);
            }
            all_results
        }
        (None, Some(text_input)) => {
            // Hash from text (fast mode not supported for text)
            if fast {
                return Err(HashUtilityError::InvalidArguments {
                    message: "Fast mode is not supported when hashing text".to_string(),
                });
            }
            computer.compute_multiple_hashes_text(text_input, algorithms)?
        }
        (None, None) => {
            // Hash from stdin (fast mode not supported for stdin)
            if fast {
                return Err(HashUtilityError::InvalidArguments {
                    message: "Fast mode is not supported when reading from stdin".to_string(),
                });
            }
            computer.compute_multiple_hashes_stdin(algorithms)?
        }
        (Some(_), Some(_)) => {
            // This should be prevented by clap's conflicts_with, but handle it anyway
            return Err(HashUtilityError::InvalidArguments {
                message: "Cannot specify both file and text arguments".to_string(),
            });
        }
    };

    // Format output based on json flag
    let output_content = if json {
        // JSON output
        #[derive(serde::Serialize)]
        struct HashOutput {
            files: Vec<hash::HashResult>,
            metadata: HashMetadata,
        }

        #[derive(serde::Serialize)]
        struct HashMetadata {
            timestamp: String,
            algorithms: Vec<String>,
            file_count: usize,
            fast_mode: bool,
        }

        let file_count = group_by_file(&results).len();
        let output = HashOutput {
            files: results,
            metadata: HashMetadata {
                timestamp: chrono::Utc::now().to_rfc3339(),
                algorithms: algorithms.to_vec(),
                file_count,
                fast_mode: fast,
            },
        };

        serde_json::to_string_pretty(&output).map_err(|e| HashUtilityError::InvalidArguments {
            message: format!("Failed to serialize JSON: {}", e),
        })?
    } else {
        // Plain text output
        let mut output_lines = Vec::new();

        // Group results by file path for better formatting when multiple algorithms are used
        if algorithms.len() > 1 {
            // Multiple algorithms - show algorithm name with each hash, files
            // in the order they were hashed
            let by_file = group_by_file(&results);
            let num_files = by_file.len();
            for (file_path, file_results) in by_file {
                if num_files > 1 {
                    output_lines.push(format!("{}:", display_path(file_path)));
                }
                for result in file_results {
                    if num_files > 1 {
                        output_lines.push(format!(
                            "  {} ({})",
                            result.hash,
                            result.algorithm.to_uppercase()
                        ));
                    } else {
                        output_lines.push(format!(
                            "{} ({})  {}",
                            result.hash,
                            result.algorithm.to_uppercase(),
                            display_path(&result.file_path)
                        ));
                    }
                }
                if num_files > 1 {
                    output_lines.push(String::new()); // Empty line between files
                }
            }
        } else {
            // Single algorithm - use traditional `<digest>  <name>` format.
            // Names that would break the line are escaped the way GNU
            // coreutils does, with a leading backslash on the line.
            for result in &results {
                let (name, escaped) = checksum_path_field(&result.file_path);
                let marker = if escaped { "\\" } else { "" };
                output_lines.push(format!("{marker}{}  {name}", result.hash));
            }
        }

        output_lines.join("\n") + "\n"
    };

    // Write to output destination
    if let Some(output_path) = output {
        // Replace the file only once the complete output has been written
        write_atomic(output_path, output_content.as_bytes())?;
    } else {
        // Write to stdout
        out!("{}", output_content);
    }

    Ok(())
}

/// Group consecutive results for the same file, keeping their order.
fn group_by_file(results: &[hash::HashResult]) -> Vec<(&Path, Vec<&hash::HashResult>)> {
    let mut groups: Vec<(&Path, Vec<&hash::HashResult>)> = Vec::new();
    for result in results {
        match groups.last_mut() {
            Some((path, group)) if *path == result.file_path.as_path() => group.push(result),
            _ => groups.push((&result.file_path, vec![result])),
        }
    }
    groups
}
