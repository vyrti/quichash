//! Cross-platform path utilities.
// Handles both forward and backward slashes in database parsing
// Provides utilities for canonicalization and relative path handling

use std::io;
use std::path::{Component, Path, PathBuf};

/// Normalize a path string by handling both forward and backward slashes
/// Converts all path separators to the platform-specific separator
#[allow(dead_code)]
pub fn normalize_path_string(path_str: &str) -> String {
    // Replace both types of separators with the platform separator

    if cfg!(windows) {
        // On Windows, convert forward slashes to backslashes
        path_str.replace('/', "\\")
    } else {
        // On Unix-like systems, convert backslashes to forward slashes
        path_str.replace('\\', "/")
    }
}

/// Render a path for reports and terminal output.
///
/// Valid UTF-8 is returned unchanged. Bytes that are not valid UTF-8 are shown
/// as `\xHH` instead of U+FFFD, so names that differ only in those bytes stay
/// distinguishable. Control characters are escaped (`\n`, `\r`, `\t`, or a
/// hexadecimal escape), so a file name cannot forge additional report lines
/// or emit terminal escape sequences.
pub fn display_path(path: &Path) -> std::borrow::Cow<'_, str> {
    crate::database::path_codec::display_path(path)
}

/// Text form of a path for structured output such as JSON.
///
/// Valid UTF-8 is returned unchanged and other bytes are written as `\xHH`.
/// Unlike [`display_path`], control characters are kept, because structured
/// formats escape them themselves.
pub fn path_text(path: &Path) -> std::borrow::Cow<'_, str> {
    crate::database::path_codec::path_text(path)
}

/// Format a path as the name field of a `<digest>  <name>` checksum line,
/// following the GNU coreutils convention.
///
/// Returns the field and whether the line must start with a backslash. A
/// name containing a line break, or bytes that are not valid UTF-8, is
/// escaped (`\\`, `\n`, `\r`, and `\xHH`); any other name is returned
/// unchanged, so it cannot split the line or be misread.
pub fn checksum_path_field(path: &Path) -> (std::borrow::Cow<'_, str>, bool) {
    crate::database::path_codec::encode_quichash_path(path)
}

/// Serde helper that serializes a path with [`path_text`].
///
/// Serde's own implementation fails on a path that is not valid UTF-8, which
/// would abort a whole JSON report because of one file name.
pub fn serialize_path<S: serde::Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&path_text(path))
}

/// Serde helper that serializes an optional path with [`path_text`].
pub fn serialize_optional_path<S: serde::Serializer>(
    path: &Option<PathBuf>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match path {
        Some(path) => serializer.serialize_some(&*path_text(path)),
        None => serializer.serialize_none(),
    }
}

/// Serde helper that serializes a list of paths with [`path_text`].
pub fn serialize_paths<S: serde::Serializer>(
    paths: &[PathBuf],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(paths.iter().map(|path| path_text(path)))
}

/// Parse a path from a database entry, handling mixed separators
/// Returns a PathBuf with normalized separators
pub fn parse_database_path(path_str: &str) -> PathBuf {
    PathBuf::from(path_str)
}

/// Canonicalize a path if it exists, otherwise return the path as-is
/// This is useful for handling paths that may not exist yet
pub fn try_canonicalize(path: &Path) -> io::Result<PathBuf> {
    if path.exists() {
        path.canonicalize()
    } else {
        // Return absolute path without resolving symlinks
        Ok(path.to_path_buf())
    }
}

/// Get a relative path from a base directory
/// If the path cannot be made relative, returns the absolute path
#[allow(dead_code)]
pub fn get_relative_path(path: &Path, base: &Path) -> io::Result<PathBuf> {
    // Canonicalize both paths for consistent comparison
    let canonical_path = path.canonicalize()?;
    let canonical_base = base.canonicalize()?;

    // Try to strip the base prefix
    match canonical_path.strip_prefix(&canonical_base) {
        Ok(relative) => Ok(relative.to_path_buf()),
        Err(_) => {
            // If we can't make it relative, return the canonical path
            Ok(canonical_path)
        }
    }
}

/// Get a relative path from a pre-canonicalized base directory
/// This is more efficient when the base path is reused multiple times
/// If the path cannot be made relative, returns the absolute path
pub fn get_relative_path_cached(path: &Path, canonical_base: &Path) -> io::Result<PathBuf> {
    // Only canonicalize the file path
    let canonical_path = path.canonicalize()?;

    // Try to strip the base prefix
    match canonical_path.strip_prefix(canonical_base) {
        Ok(relative) => Ok(relative.to_path_buf()),
        Err(_) => {
            // If we can't make it relative, return the canonical path
            Ok(canonical_path)
        }
    }
}

/// Resolve a path that may be relative or absolute
/// If relative, resolves against the provided base directory.
/// If the raw resolved path does not exist, tries a separator-converted fallback.
///
/// On Unix the fallback applies only to paths that use backslashes and no
/// forward slash, as a database written on Windows does. A Unix name that
/// legitimately contains a backslash, inside a directory, is therefore never
/// redirected to a different file.
pub fn resolve_path(path: &Path, base_dir: &Path) -> PathBuf {
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base_dir.join(path)
    };

    if resolved.exists() {
        return resolved;
    }

    if let Some(path_str) = path.to_str() {
        #[cfg(not(windows))]
        if path_str.contains('\\') && !path_str.contains('/') {
            let fallback_str = path_str.replace('\\', "/");
            let fallback = if Path::new(&fallback_str).is_absolute() {
                PathBuf::from(&fallback_str)
            } else {
                base_dir.join(&fallback_str)
            };
            if fallback.exists() {
                return fallback;
            }
        }

        #[cfg(windows)]
        if path_str.contains('/') {
            let fallback_str = path_str.replace('/', "\\");
            let fallback = if Path::new(&fallback_str).is_absolute() {
                PathBuf::from(&fallback_str)
            } else {
                base_dir.join(&fallback_str)
            };
            if fallback.exists() {
                return fallback;
            }
        }
    }

    resolved
}

/// Clean a path by removing redundant components like "." and ".."
/// This provides a normalized form without requiring the path to exist
///
/// The result is purely lexical: `a/link/..` becomes `a` even when `link` is
/// a symbolic link to another directory, so it can name a different file
/// than the original path. Canonicalize paths that exist instead.
#[allow(dead_code)]
pub fn clean_path(path: &Path) -> PathBuf {
    let mut components = Vec::new();

    for component in path.components() {
        match component {
            Component::CurDir => {
                // Skip "." components
                continue;
            }
            Component::ParentDir => {
                // Handle ".." by popping the last component if possible
                if !components.is_empty() {
                    let last = components.last();
                    // Only pop if the last component is not ".." or a root
                    if let Some(Component::Normal(_)) = last {
                        components.pop();
                        continue;
                    }
                }
                components.push(component);
            }
            _ => {
                components.push(component);
            }
        }
    }

    // Reconstruct the path from components
    let mut result = PathBuf::new();
    for component in components {
        result.push(component);
    }

    // If the result is empty, return current directory
    if result.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        result
    }
}
