//! Helpers for directory traversal with dua-core.

use std::path::{Path, PathBuf};

/// A traversal root that dua-core can walk, and how to report what it yields.
///
/// dua-core does not follow a root that is a symbolic link, and joins a root
/// that has no final name (such as `dir/..`) onto itself. For such a root that
/// leads to a directory, walk its canonical path instead and report each entry
/// under the root as given, as jwalk did.
pub(crate) struct WalkRoot {
    given: PathBuf,
    resolved: Option<PathBuf>,
}

impl WalkRoot {
    pub(crate) fn new(root: &Path) -> Self {
        let resolved = if (root.file_name().is_none() || root.is_symlink()) && root.is_dir() {
            root.canonicalize().ok()
        } else {
            None
        };
        Self {
            given: root.to_owned(),
            resolved,
        }
    }

    /// The path to pass to `dua_core::walk`.
    pub(crate) fn walk_path(&self) -> &Path {
        self.resolved.as_deref().unwrap_or(&self.given)
    }

    /// Map a path yielded by the walk to the same entry under the given root.
    pub(crate) fn report(&self, path: PathBuf) -> PathBuf {
        let Some(resolved) = &self.resolved else {
            return path;
        };
        match path.strip_prefix(resolved) {
            Ok(relative) if relative.as_os_str().is_empty() => self.given.clone(),
            Ok(relative) => self.given.join(relative),
            Err(_) => path,
        }
    }
}
