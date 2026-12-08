//! `.hashignore` handling.
// Supports gitignore-style patterns for excluding files from scans

use crate::error::HashUtilityError;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::path::{Path, PathBuf};

/// Handler for .hashignore files
///
/// Reads .hashignore files from the scanned directory and parent directories,
/// supporting gitignore-style patterns including globs, negation, and comments.
/// As with `.gitignore`, each file's patterns are relative to the directory
/// that contains it, and a file closer to the scanned path takes precedence
/// over one further up.
pub struct IgnoreHandler {
    root: PathBuf,
    builtin: Gitignore,
    /// Matchers ordered from the root's own `.hashignore` outwards.
    matchers: Vec<Gitignore>,
}

impl IgnoreHandler {
    /// Create a new IgnoreHandler by searching for .hashignore files
    ///
    /// Searches for .hashignore in the specified directory and all parent directories,
    /// building a combined ignore pattern matcher.
    ///
    /// # Arguments
    /// * `root` - Root directory to start searching from
    ///
    /// # Returns
    /// A new IgnoreHandler with loaded patterns
    ///
    /// # Errors
    /// Fails if a `.hashignore` file cannot be read or contains an invalid
    /// pattern, rather than scanning with some exclusions silently missing.
    pub fn new(root: &Path) -> Result<Self, HashUtilityError> {
        // Always exclude .hashignore files themselves
        let mut builtin = GitignoreBuilder::new(root);
        builtin
            .add_line(None, ".hashignore")
            .map_err(|e| HashUtilityError::InvalidArguments {
                message: format!("Failed to add .hashignore pattern: {}", e),
            })?;
        let builtin = builtin
            .build()
            .map_err(|e| HashUtilityError::InvalidArguments {
                message: format!("Failed to build ignore patterns: {}", e),
            })?;

        let mut matchers = Vec::new();
        let mut current_dir = Some(root);
        while let Some(dir) = current_dir {
            let hashignore_path = dir.join(".hashignore");
            if hashignore_path.is_file() {
                // Patterns are anchored at the directory holding the file.
                let mut builder = GitignoreBuilder::new(dir);
                if let Some(error) = builder.add(&hashignore_path) {
                    return Err(HashUtilityError::InvalidArguments {
                        message: format!(
                            "Failed to load {}: {}",
                            crate::path_utils::display_path(&hashignore_path),
                            error
                        ),
                    });
                }
                matchers.push(
                    builder
                        .build()
                        .map_err(|e| HashUtilityError::InvalidArguments {
                            message: format!(
                                "Failed to build ignore patterns from {}: {}",
                                crate::path_utils::display_path(&hashignore_path),
                                e
                            ),
                        })?,
                );
            }

            // Move to parent directory
            current_dir = dir.parent();
        }

        Ok(Self {
            root: root.to_owned(),
            builtin,
            matchers,
        })
    }

    /// Check if a file should be ignored
    ///
    /// # Arguments
    /// * `path` - Path to check (relative to the root directory)
    /// * `is_dir` - Whether the path is a directory
    ///
    /// # Returns
    /// true if the file should be ignored, false otherwise
    pub fn should_ignore(&self, path: &Path, is_dir: bool) -> bool {
        if self.builtin.matched(path, is_dir).is_ignore() {
            return true;
        }
        let absolute = self.root.join(path);
        for matcher in &self.matchers {
            let matched = matcher.matched(&absolute, is_dir);
            if matched.is_ignore() {
                return true;
            }
            if matched.is_whitelist() {
                return false;
            }
        }
        false
    }
}
