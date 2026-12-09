pub mod analyze;
pub mod benchmark;
pub mod compare;
pub mod dedup;
pub mod hash;
pub mod list;
pub mod scan;
pub mod verify;
pub mod version;

pub use analyze::handle_analyze_command;
pub use benchmark::handle_benchmark_command;
pub use compare::handle_compare_command;
pub use dedup::handle_dedup_command;
pub use hash::handle_hash_command;
pub use list::handle_list_command;
pub use scan::handle_scan_command;
pub use verify::handle_verify_command;
pub use version::handle_version_command;

use std::ffi::OsStr;
use std::path::PathBuf;

use quichash_core::error::HashUtilityError;

/// How a command that ran to completion should end the process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Completion {
    /// Everything was processed and nothing needs attention (exit status 0).
    Clean,
    /// The command finished but found differences, or could not process
    /// every file (exit status 1).
    IssuesFound,
}

impl Completion {
    /// `IssuesFound` when `found` is true, otherwise `Clean`.
    pub fn from_issues(found: bool) -> Self {
        if found {
            Self::IssuesFound
        } else {
            Self::Clean
        }
    }
}

/// Expand a command-line path pattern. Arguments that are not valid UTF-8
/// cannot be glob patterns and are used as literal paths.
pub(crate) fn expand_pattern(pattern: &OsStr) -> Result<Vec<PathBuf>, HashUtilityError> {
    match pattern.to_str() {
        Some(text) => quichash_core::wildcard::expand_pattern(text),
        None => Ok(vec![PathBuf::from(pattern)]),
    }
}
