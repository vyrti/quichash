use std::path::Path;

use super::super::HashResult;
use super::super::algorithm::HashMode;
use super::HashComputer;
use crate::error::HashUtilityError;

impl HashComputer {
    /// Hash one file from an outer file-parallel pipeline. The caller owns a
    /// reusable buffer, and this method deliberately avoids nested Rayon work.
    ///
    /// Returns the digest together with the length of the hashed file, which
    /// is read from the opened file rather than from earlier metadata.
    ///
    /// `path` must have been found by walking the canonical directory `root`;
    /// see [`super::super::io_strategy::open_regular`].
    #[cfg(feature = "filesystem")]
    pub(crate) fn compute_hash_for_worker(
        &self,
        root: &Path,
        path: &Path,
        algorithm: &str,
        fast_mode: bool,
        buffer: &mut [u8],
    ) -> Result<(HashResult, u64), HashUtilityError> {
        let parsed: super::super::algorithm::Algorithm = algorithm.parse()?;
        let mode = if fast_mode {
            HashMode::Sampled
        } else {
            HashMode::Full
        };
        let hashed =
            super::super::file::hash_file_mode_worker(root, path, &[parsed], mode, buffer)?;
        let digest = &hashed.digests[0];
        Ok((
            HashResult {
                algorithm: algorithm.to_owned(),
                hash: digest.to_hex(),
                file_path: path.to_owned(),
            },
            hashed.size,
        ))
    }

    /// Compute hash for a single file.
    ///
    /// Files are read with buffered I/O, except that BLAKE3 hashes a file of
    /// 16 MiB or more on Rayon's pool from a memory map when the `blake3`,
    /// `parallel`, and `mmap` features are enabled. 32-bit targets cap
    /// mappings at 2 GiB.
    ///
    /// # Concurrent modification
    ///
    /// A file whose size, modification time, or status-change time changes
    /// while it is read fails with [`HashUtilityError::FileChanged`].
    /// Truncating a file while it is mapped for BLAKE3 can still terminate the
    /// process with `SIGBUS` on Unix.
    pub fn compute_hash(
        &self,
        path: &Path,
        algorithm: &str,
    ) -> Result<HashResult, HashUtilityError> {
        self.compute_hash_with_progress(path, algorithm, false)
    }

    /// Compute hash for a single file.
    ///
    /// The core library performs no terminal output, so `show_progress` is
    /// accepted for compatibility and has no effect. Use
    /// [`crate::hash_reader_observed`] to receive progress events.
    pub fn compute_hash_with_progress(
        &self,
        path: &Path,
        algorithm: &str,
        show_progress: bool,
    ) -> Result<HashResult, HashUtilityError> {
        let _ = show_progress;
        Ok(self
            .compute_file(path, &[algorithm.to_owned()], HashMode::Full)?
            .remove(0))
    }

    /// Compute hash for a file using fast mode (sampling strategy)
    ///
    /// For files larger than 300MB, samples three 100MB regions:
    /// - First 100MB
    /// - Middle 100MB (centered at file_size/2)
    /// - Last 100MB
    ///
    /// For files smaller than 300MB, uses the full file. A file that shrinks
    /// while its samples are read fails with [`HashUtilityError::FileChanged`].
    pub fn compute_hash_fast(
        &self,
        path: &Path,
        algorithm: &str,
    ) -> Result<HashResult, HashUtilityError> {
        Ok(self
            .compute_file(path, &[algorithm.to_owned()], HashMode::Sampled)?
            .remove(0))
    }
}
