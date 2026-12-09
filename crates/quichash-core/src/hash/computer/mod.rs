use std::path::{Path, PathBuf};
use std::str::FromStr;

use super::HashResult;
use super::algorithm::{Algorithm, DigestValue, HashMode};
use super::file::{DEFAULT_BUFFER_SIZE, hash_path, read_retrying, require_algorithms};
use super::hasher::{HasherSet, bytes_to_hex};
use super::registry::HashRegistry;
use crate::error::HashUtilityError;

mod single;

/// Largest read buffer [`HashComputer::with_buffer_size`] will allocate.
/// Larger reads bring no throughput benefit.
pub(crate) const MAX_BUFFER_SIZE: usize = 64 * 1024 * 1024;

/// Hash computer with streaming I/O
pub struct HashComputer {
    pub(crate) buffer_size: usize,
}

impl HashComputer {
    /// Create a new HashComputer with default buffer size (1MB)
    pub fn new() -> Self {
        Self {
            buffer_size: DEFAULT_BUFFER_SIZE,
        }
    }

    /// Create a new HashComputer with custom buffer size
    ///
    /// The size is clamped to the range 1 byte to 64 MiB: a zero-length
    /// buffer could never make progress, and larger buffers only waste
    /// memory.
    pub fn with_buffer_size(buffer_size: usize) -> Self {
        Self {
            buffer_size: buffer_size.clamp(1, MAX_BUFFER_SIZE),
        }
    }

    /// Return the buffer size
    pub fn buffer_size(&self) -> usize {
        self.buffer_size
    }

    /// Compute hash from text string
    pub fn compute_hash_text(
        &self,
        text: &str,
        algorithm: &str,
    ) -> Result<HashResult, HashUtilityError> {
        // Get hasher for the specified algorithm
        let mut hasher = HashRegistry::get_hasher(algorithm)?;

        // Hash the UTF-8 bytes of the text
        hasher.update(text.as_bytes());

        // Finalize hash and convert to hex
        let hash_bytes = hasher.finalize();
        let hash_hex = bytes_to_hex(&hash_bytes);

        Ok(HashResult {
            algorithm: algorithm.to_string(),
            hash: hash_hex,
            file_path: PathBuf::from("<text>"), // Use "<text>" to indicate text input
        })
    }

    /// Compute multiple hashes from text string in a single pass
    pub fn compute_multiple_hashes_text(
        &self,
        text: &str,
        algorithms: &[String],
    ) -> Result<Vec<HashResult>, HashUtilityError> {
        let parsed = parse_algorithms(algorithms)?;
        let mut hashers = HasherSet::new(&parsed)?;
        hashers.update(text.as_bytes());
        Ok(results(algorithms, hashers.finalize(), Path::new("<text>")))
    }

    /// Compute hash from stdin using streaming I/O
    pub fn compute_hash_stdin(&self, algorithm: &str) -> Result<HashResult, HashUtilityError> {
        Ok(self
            .compute_multiple_hashes_stdin(&[algorithm.to_owned()])?
            .remove(0))
    }

    /// Compute multiple hashes from stdin in a single pass
    pub fn compute_multiple_hashes_stdin(
        &self,
        algorithms: &[String],
    ) -> Result<Vec<HashResult>, HashUtilityError> {
        let parsed = parse_algorithms(algorithms)?;
        let mut hashers = HasherSet::new(&parsed)?;
        let mut stdin = std::io::stdin().lock();
        let mut buffer = vec![0_u8; self.buffer_size];
        loop {
            let bytes_read = read_retrying(&mut stdin, &mut buffer)
                .map_err(|e| HashUtilityError::from_io_error(e, "reading from stdin", None))?;
            if bytes_read == 0 {
                break;
            }
            hashers.update(&buffer[..bytes_read]);
        }
        // Use "-" to indicate stdin
        Ok(results(algorithms, hashers.finalize(), Path::new("-")))
    }

    /// Compute multiple hashes for a single file in a single pass
    ///
    /// Files are read with buffered I/O, except that a large file is memory
    /// mapped when one of the algorithms is BLAKE3; see
    /// [`Self::compute_hash`].
    ///
    /// # Concurrent modification
    ///
    /// A file whose size, modification time, or status-change time changes
    /// while it is read fails with [`HashUtilityError::FileChanged`].
    /// Truncating a file while it is mapped for BLAKE3 can still terminate the
    /// process with `SIGBUS` on Unix.
    pub fn compute_multiple_hashes(
        &self,
        path: &Path,
        algorithms: &[String],
    ) -> Result<Vec<HashResult>, HashUtilityError> {
        self.compute_file(path, algorithms, HashMode::Full)
    }

    /// Compute multiple hashes for a single file.
    ///
    /// The core library performs no terminal output, so `show_progress` is
    /// accepted for compatibility and has no effect. Use
    /// [`crate::hash_reader_observed`] to receive progress events.
    pub fn compute_multiple_hashes_with_progress(
        &self,
        path: &Path,
        algorithms: &[String],
        show_progress: bool,
    ) -> Result<Vec<HashResult>, HashUtilityError> {
        let _ = show_progress;
        self.compute_file(path, algorithms, HashMode::Full)
    }

    /// Compute multiple hashes for a single file in fast (sampled) mode,
    /// reading the samples once for every algorithm.
    ///
    /// See [`Self::compute_hash_fast`] for the sampling strategy.
    pub fn compute_multiple_hashes_fast(
        &self,
        path: &Path,
        algorithms: &[String],
    ) -> Result<Vec<HashResult>, HashUtilityError> {
        self.compute_file(path, algorithms, HashMode::Sampled)
    }

    /// Hash one file with every algorithm in `algorithms`, keeping the
    /// caller's algorithm spelling in the results.
    pub(crate) fn compute_file(
        &self,
        path: &Path,
        algorithms: &[String],
        mode: HashMode,
    ) -> Result<Vec<HashResult>, HashUtilityError> {
        let parsed = parse_algorithms(algorithms)?;
        let mut buffer = vec![0_u8; self.buffer_size];
        let hashed = hash_path(path, &parsed, mode, &mut buffer)?;
        Ok(results(algorithms, hashed.digests, path))
    }
}

impl Default for HashComputer {
    fn default() -> Self {
        Self::new()
    }
}

/// Parse algorithm names, rejecting an empty list and unknown names before
/// any input is read.
fn parse_algorithms(algorithms: &[String]) -> Result<Vec<Algorithm>, HashUtilityError> {
    let parsed = algorithms
        .iter()
        .map(|name| Algorithm::from_str(name))
        .collect::<Result<Vec<_>, _>>()?;
    require_algorithms(&parsed)?;
    Ok(parsed)
}

/// Pair digests with the algorithm names the caller supplied.
fn results(algorithms: &[String], digests: Vec<DigestValue>, path: &Path) -> Vec<HashResult> {
    algorithms
        .iter()
        .zip(digests)
        .map(|(algorithm, digest)| HashResult {
            algorithm: algorithm.clone(),
            hash: digest.to_hex(),
            file_path: path.to_path_buf(),
        })
        .collect()
}
