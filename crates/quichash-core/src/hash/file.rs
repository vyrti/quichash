use std::fs::{File, Metadata};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use super::algorithm::{Algorithm, DigestValue, HashMode};
use super::hasher::HasherSet;
use crate::error::HashUtilityError;

// Constants for fast mode sampling
pub(crate) const FAST_MODE_SAMPLE_SIZE: u64 = 100 * 1024 * 1024; // 100MB
pub(crate) const FAST_MODE_THRESHOLD: u64 = 3 * FAST_MODE_SAMPLE_SIZE; // 300MB

/// Read buffer used when the caller does not supply one.
pub(crate) const DEFAULT_BUFFER_SIZE: usize = 1024 * 1024;

// Constants for memory mapping. Only BLAKE3 hashed on Rayon's pool maps
// files; every other path reads them, which is as fast without the mapping.
#[cfg(all(feature = "mmap", feature = "blake3", feature = "parallel"))]
#[cfg(target_pointer_width = "32")]
pub(crate) const MMAP_THRESHOLD: u64 = 2 * 1024 * 1024 * 1024;
#[cfg(all(feature = "mmap", feature = "blake3", feature = "parallel"))]
#[cfg(target_pointer_width = "64")]
pub(crate) const MMAP_THRESHOLD: u64 = u64::MAX;

/// Mapping tiny files costs more than buffered I/O, particularly in trees
/// containing hundreds of thousands of files.
#[cfg(all(feature = "mmap", feature = "blake3", feature = "parallel"))]
pub(crate) const MMAP_MIN_SIZE: u64 = 16 * 1024 * 1024;

/// Digests of one file and the number of bytes they cover.
pub(crate) struct HashedFile {
    pub(crate) digests: Vec<DigestValue>,
    /// Length of the content that was hashed. For a sampled digest this is the
    /// length of the whole file.
    #[cfg_attr(not(feature = "filesystem"), allow(dead_code))]
    pub(crate) size: u64,
}

/// Reject an empty algorithm list before any input is read.
pub(crate) fn require_algorithms(algorithms: &[Algorithm]) -> Result<(), HashUtilityError> {
    if algorithms.is_empty() {
        return Err(HashUtilityError::InvalidArguments {
            message: "at least one hash algorithm is required".to_owned(),
        });
    }
    Ok(())
}

/// Read into `buffer`, retrying reads that a signal interrupted, as the
/// [`Read`] contract asks callers to do.
pub(crate) fn read_retrying<R: Read + ?Sized>(
    reader: &mut R,
    buffer: &mut [u8],
) -> io::Result<usize> {
    loop {
        match reader.read(buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

/// Fill `buffer` from `reader`, stopping early only at end of input.
#[cfg(any(test, feature = "filesystem"))]
pub(crate) fn read_full<R: Read + ?Sized>(reader: &mut R, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        let amount = read_retrying(reader, &mut buffer[filled..])?;
        if amount == 0 {
            break;
        }
        filled += amount;
    }
    Ok(filled)
}

/// Hash an in-memory byte slice with one or more algorithms.
///
/// The input is presented to every algorithm once, and results preserve the
/// requested order.
pub fn hash_bytes(
    data: &[u8],
    algorithms: &[Algorithm],
) -> Result<Vec<DigestValue>, HashUtilityError> {
    let mut hashers = HasherSet::new(algorithms)?;
    hashers.update(data);
    Ok(hashers.finalize())
}

/// Stream a reader through one or more algorithms.
///
/// This convenience function uses a 1 MiB internal buffer and no observer.
/// An empty `algorithms` list is rejected before anything is read.
pub fn hash_reader(
    mut reader: impl Read,
    algorithms: &[Algorithm],
) -> Result<Vec<DigestValue>, HashUtilityError> {
    hash_reader_observed(&mut reader, algorithms, &crate::operation::NoopObserver)
}

/// Stream a reader while reporting byte progress and checking cancellation.
///
/// Progress has no known total because a generic reader does not expose its
/// length. The observer is checked before every read; a read that blocks
/// cannot be interrupted by cancellation. Reads interrupted by a signal are
/// retried.
pub fn hash_reader_observed(
    mut reader: impl Read,
    algorithms: &[Algorithm],
    observer: &dyn crate::operation::OperationObserver,
) -> Result<Vec<DigestValue>, HashUtilityError> {
    require_algorithms(algorithms)?;
    let mut hashers = HasherSet::new(algorithms)?;
    let mut buffer = vec![0_u8; DEFAULT_BUFFER_SIZE];
    let mut bytes_processed = 0_u64;
    loop {
        if observer.is_cancelled() {
            return Err(HashUtilityError::Cancelled);
        }
        let amount = read_retrying(&mut reader, &mut buffer)
            .map_err(|error| HashUtilityError::from_io_error(error, "reading input", None))?;
        if amount == 0 {
            break;
        }
        hashers.update(&buffer[..amount]);
        bytes_processed += amount as u64;
        observer.on_progress(&crate::operation::ProgressEvent {
            phase: crate::operation::ProgressPhase::Hashing,
            completed: bytes_processed,
            total: None,
            bytes_processed,
            path: None,
        });
    }
    Ok(hashers.finalize())
}

/// Hash the complete contents of a file with one or more algorithms.
///
/// A BLAKE3 digest of a file of 16 MiB or more is computed on Rayon's pool
/// from a read-only memory map when the `blake3`, `parallel`, and `mmap`
/// features are enabled. Truncating a mapped file while it is hashed can
/// terminate the process with `SIGBUS` on Unix, the trade-off `b3sum` also
/// makes; other algorithms, and every directory operation, read the file
/// instead.
///
/// Symbolic links are followed and any readable path is accepted, including
/// pipes and devices, which are read until end of input. A regular file
/// whose size, modification time, or status-change time changes while it
/// is read produces [`HashUtilityError::FileChanged`] rather than a digest
/// of mixed content.
pub fn hash_file(
    path: &Path,
    algorithms: &[Algorithm],
) -> Result<Vec<DigestValue>, HashUtilityError> {
    let mut buffer = vec![0_u8; DEFAULT_BUFFER_SIZE];
    Ok(hash_path(path, algorithms, HashMode::Full, &mut buffer)?.digests)
}

/// Hash a file in full or sampled mode.
///
/// Files smaller than the sampling threshold are read completely even in
/// [`HashMode::Sampled`]. Larger files hash 100 MiB from the beginning, middle,
/// and end. Sampled hashes are for identification rather than complete
/// integrity verification. Inputs are handled as described for [`hash_file`].
pub fn hash_file_mode(
    path: &Path,
    algorithms: &[Algorithm],
    mode: HashMode,
) -> Result<Vec<DigestValue>, HashUtilityError> {
    let mut buffer = vec![0_u8; DEFAULT_BUFFER_SIZE];
    Ok(hash_path(path, algorithms, mode, &mut buffer)?.digests)
}

/// Hash the file at `path`, following symbolic links, using `buffer` for
/// reads. This backs the direct (non-walking) file APIs.
pub(crate) fn hash_path(
    path: &Path,
    algorithms: &[Algorithm],
    mode: HashMode,
    buffer: &mut [u8],
) -> Result<HashedFile, HashUtilityError> {
    require_algorithms(algorithms)?;
    let hashers = HasherSet::new(algorithms)?;
    let mut file = super::io_strategy::open(path, mode).map_err(|error| {
        HashUtilityError::from_io_error(error, "reading", Some(path.to_owned()))
    })?;
    hash_open_file(&mut file, path, hashers, mode, buffer, true)
}

/// Hash a file from an outer parallel file pipeline. Unlike `hash_file`, this
/// never starts a nested Rayon job or maps the file, and it reuses the
/// caller's read buffer.
///
/// `path` must be a regular file found by walking the canonical directory
/// `root`: a symbolic link or special file found in its place, or a symbolic
/// link in place of a directory between `root` and the file (for example
/// after a concurrent rename), is rejected. See
/// [`super::io_strategy::open_regular`].
#[cfg(feature = "filesystem")]
pub(crate) fn hash_file_mode_worker(
    root: &Path,
    path: &Path,
    algorithms: &[Algorithm],
    mode: HashMode,
    buffer: &mut [u8],
) -> Result<HashedFile, HashUtilityError> {
    require_algorithms(algorithms)?;
    let hashers = HasherSet::new(algorithms)?;
    let mut file = super::io_strategy::open_regular(root, path, mode).map_err(|error| {
        HashUtilityError::from_io_error(error, "reading", Some(path.to_owned()))
    })?;
    hash_open_file(&mut file, path, hashers, mode, buffer, false)
}

/// Hash an open file and return its digests and hashed length.
///
/// Regular files are checked for concurrent modification: the
/// [`Fingerprint`] recorded before reading must still hold afterwards, and
/// every sampled region must be read completely. Pipes, devices, and other
/// special files have no stable length and are read to end of input.
fn hash_open_file(
    file: &mut File,
    path: &Path,
    mut hashers: HasherSet,
    mode: HashMode,
    buffer: &mut [u8],
    parallel_blake3: bool,
) -> Result<HashedFile, HashUtilityError> {
    if buffer.is_empty() {
        return Err(HashUtilityError::InvalidArguments {
            message: "the read buffer must not be empty".to_owned(),
        });
    }
    let before = file.metadata().map_err(|error| {
        HashUtilityError::from_io_error(error, "reading metadata", Some(path.to_owned()))
    })?;
    if !before.is_file() {
        let size = stream(file, &mut hashers, buffer, path)?;
        return Ok(HashedFile {
            digests: hashers.finalize(),
            size,
        });
    }

    let fingerprint = Fingerprint::of(file, &before);
    let length = before.len();
    let size = if mode == HashMode::Sampled && length >= FAST_MODE_THRESHOLD {
        for start in [
            0,
            (length / 2).saturating_sub(FAST_MODE_SAMPLE_SIZE / 2),
            length.saturating_sub(FAST_MODE_SAMPLE_SIZE),
        ] {
            file.seek(SeekFrom::Start(start)).map_err(|error| {
                HashUtilityError::from_io_error(error, "seeking", Some(path.to_owned()))
            })?;
            hash_exact(file, &mut hashers, buffer, FAST_MODE_SAMPLE_SIZE, path)?;
        }
        length
    } else if let Some(size) = hash_mapped(file, &mut hashers, length, parallel_blake3, path)? {
        size
    } else {
        // Pseudo-files such as those in /proc report a length that differs
        // from their content, so the bytes actually read are authoritative
        // here and modification is detected from the metadata instead.
        stream(file, &mut hashers, buffer, path)?
    };
    ensure_unchanged(file, &fingerprint, path)?;
    Ok(HashedFile {
        digests: hashers.finalize(),
        size,
    })
}

/// Feed `reader` to `hashers` until end of input and return the byte count.
fn stream(
    reader: &mut impl Read,
    hashers: &mut HasherSet,
    buffer: &mut [u8],
    path: &Path,
) -> Result<u64, HashUtilityError> {
    let mut total = 0_u64;
    loop {
        let amount = read_retrying(reader, buffer).map_err(|error| {
            HashUtilityError::from_io_error(error, "reading", Some(path.to_owned()))
        })?;
        if amount == 0 {
            return Ok(total);
        }
        hashers.update(&buffer[..amount]);
        total += amount as u64;
    }
}

/// Feed exactly `remaining` bytes of `reader` to `hashers`. Reaching end of
/// input first means the file shrank after its length was read.
fn hash_exact(
    reader: &mut impl Read,
    hashers: &mut HasherSet,
    buffer: &mut [u8],
    mut remaining: u64,
    path: &Path,
) -> Result<(), HashUtilityError> {
    while remaining > 0 {
        let wanted = remaining.min(buffer.len() as u64) as usize;
        let amount = read_retrying(reader, &mut buffer[..wanted]).map_err(|error| {
            HashUtilityError::from_io_error(error, "reading", Some(path.to_owned()))
        })?;
        if amount == 0 {
            return Err(HashUtilityError::FileChanged {
                path: path.to_owned(),
            });
        }
        hashers.update(&buffer[..amount]);
        remaining -= amount as u64;
    }
    Ok(())
}

/// Hash a large regular file with BLAKE3 on Rayon's pool through a
/// read-only memory map.
///
/// Returns `None`, and the caller reads the file instead, unless the caller
/// allows parallel BLAKE3 and `hashers` includes BLAKE3: mapping makes no
/// measurable difference for other algorithms or for one thread. Also
/// returns `None` when the file is outside the mapping range or cannot be
/// mapped.
///
/// Mapping assumes that the file is not modified while it is hashed. The
/// fingerprint check that follows reports modifications as
/// [`HashUtilityError::FileChanged`], but truncating a mapped file can still
/// terminate the process with `SIGBUS` on Unix.
#[cfg(all(feature = "mmap", feature = "blake3", feature = "parallel"))]
#[allow(unsafe_code)]
fn hash_mapped(
    file: &File,
    hashers: &mut HasherSet,
    length: u64,
    parallel_blake3: bool,
    path: &Path,
) -> Result<Option<u64>, HashUtilityError> {
    if !parallel_blake3
        || !hashers.contains(Algorithm::Blake3)
        || !(MMAP_MIN_SIZE..MMAP_THRESHOLD).contains(&length)
    {
        return Ok(None);
    }
    // SAFETY: the mapping is read-only and cannot outlive `file`. Concurrent
    // modification is detected by the caller's fingerprint comparison; see
    // the function documentation for the remaining truncation hazard.
    let Ok(mapping) = (unsafe { memmap2::Mmap::map(file) }) else {
        return Ok(None);
    };
    if mapping.len() as u64 != length {
        return Err(HashUtilityError::FileChanged {
            path: path.to_owned(),
        });
    }
    hashers.update_rayon(&mapping);
    Ok(Some(length))
}

#[cfg(not(all(feature = "mmap", feature = "blake3", feature = "parallel")))]
fn hash_mapped(
    _file: &File,
    _hashers: &mut HasherSet,
    _length: u64,
    _parallel_blake3: bool,
    _path: &Path,
) -> Result<Option<u64>, HashUtilityError> {
    Ok(None)
}

/// The metadata of a regular file that must not change while it is hashed.
///
/// Besides the length and modification time this includes the status-change
/// time (`st_ctime` on Unix, `ChangeTime` on Windows). Any write or
/// timestamp update sets it to the current time, and on Unix only a
/// privileged process can set it back, so an edit that keeps the length and
/// restores the modification time is still detected. Metadata-only changes
/// such as `chmod` or a rename update it too, so they are also reported as a
/// change when they happen during hashing; that errs on the safe side.
///
/// The fingerprint cannot see a write whose timestamps the filesystem does
/// not update before the final check: for example a store through another
/// process's shared mapping into an already dirty page, a change within the
/// timestamp granularity of a coarse filesystem, or a write on another NFS
/// client hidden by attribute caching. Only a content snapshot could rule
/// those out.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Fingerprint {
    length: u64,
    modified: Option<std::time::SystemTime>,
    changed: Option<i128>,
}

impl Fingerprint {
    pub(crate) fn of(file: &File, metadata: &Metadata) -> Self {
        Self {
            length: metadata.len(),
            modified: metadata.modified().ok(),
            changed: change_time(file, metadata),
        }
    }
}

/// Status-change time in nanoseconds since the epoch.
#[cfg(unix)]
fn change_time(_file: &File, metadata: &Metadata) -> Option<i128> {
    use std::os::unix::fs::MetadataExt;
    Some(i128::from(metadata.ctime()) * 1_000_000_000 + i128::from(metadata.ctime_nsec()))
}

/// `ChangeTime` in 100-nanosecond intervals since 1601.
#[cfg(windows)]
#[allow(unsafe_code)]
fn change_time(file: &File, _metadata: &Metadata) -> Option<i128> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx,
    };

    let mut info = std::mem::MaybeUninit::<FILE_BASIC_INFO>::uninit();
    // SAFETY: `file` owns a live handle and `info` is a writable buffer of
    // exactly the size passed for the FileBasicInfo class.
    let succeeded = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            info.as_mut_ptr().cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    // SAFETY: the call succeeded, so it initialized `info`.
    (succeeded != 0).then(|| i128::from(unsafe { info.assume_init() }.ChangeTime))
}

#[cfg(not(any(unix, windows)))]
fn change_time(_file: &File, _metadata: &Metadata) -> Option<i128> {
    None
}

/// Fail if the file's fingerprint changed since `before`.
fn ensure_unchanged(
    file: &File,
    before: &Fingerprint,
    path: &Path,
) -> Result<(), HashUtilityError> {
    let after = file.metadata().map_err(|error| {
        HashUtilityError::from_io_error(error, "reading metadata", Some(path.to_owned()))
    })?;
    if Fingerprint::of(file, &after) != *before {
        return Err(HashUtilityError::FileChanged {
            path: path.to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reader that returns its data in small pieces and is interrupted
    /// before every piece.
    struct Choppy<'a> {
        data: &'a [u8],
        interrupt: bool,
    }

    impl Read for Choppy<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.interrupt = !self.interrupt;
            if self.interrupt {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let amount = buffer.len().min(self.data.len()).min(3);
            buffer[..amount].copy_from_slice(&self.data[..amount]);
            self.data = &self.data[amount..];
            Ok(amount)
        }
    }

    #[test]
    fn interrupted_reads_are_retried() {
        let data = b"interrupted reads must not end the stream";
        let reader = Choppy {
            data,
            interrupt: false,
        };
        assert_eq!(
            hash_reader(reader, &[Algorithm::Sha256]).unwrap(),
            hash_bytes(data, &[Algorithm::Sha256]).unwrap()
        );
    }

    #[test]
    fn read_full_fills_the_buffer_across_short_reads() {
        let mut reader = Choppy {
            data: b"0123456789",
            interrupt: false,
        };
        let mut buffer = [0_u8; 8];
        assert_eq!(read_full(&mut reader, &mut buffer).unwrap(), 8);
        assert_eq!(&buffer, b"01234567");
        assert_eq!(read_full(&mut reader, &mut buffer).unwrap(), 2);
    }

    #[test]
    fn a_short_sampled_region_is_reported_as_a_changed_file() {
        let mut hashers = HasherSet::new(&[Algorithm::Sha256]).unwrap();
        let mut buffer = [0_u8; 4];
        let error = hash_exact(
            &mut &b"short"[..],
            &mut hashers,
            &mut buffer,
            10,
            Path::new("sample.bin"),
        )
        .unwrap_err();
        assert!(matches!(error, HashUtilityError::FileChanged { .. }));
    }

    #[test]
    fn empty_algorithm_lists_are_rejected_before_reading() {
        struct Unreadable;
        impl Read for Unreadable {
            fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
                panic!("the reader must not be used");
            }
        }
        assert!(matches!(
            hash_reader(Unreadable, &[]),
            Err(HashUtilityError::InvalidArguments { .. })
        ));
        assert!(matches!(
            hash_file(Path::new("/nonexistent/input"), &[]),
            Err(HashUtilityError::InvalidArguments { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn restoring_the_modification_time_does_not_hide_an_edit() {
        use std::io::Write;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("data.bin");
        std::fs::write(&path, b"original").unwrap();
        let reader = File::open(&path).unwrap();
        let before = Fingerprint::of(&reader, &reader.metadata().unwrap());

        // Coarse filesystem clocks can give two quick updates the same time.
        std::thread::sleep(std::time::Duration::from_millis(50));
        let mut writer = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        writer.write_all(b"modified").unwrap();
        writer
            .set_modified(
                before
                    .modified
                    .expect("the platform records modification times"),
            )
            .unwrap();
        drop(writer);

        let after = Fingerprint::of(&reader, &reader.metadata().unwrap());
        assert_eq!(after.length, before.length);
        assert_eq!(after.modified, before.modified);
        assert_ne!(after, before, "the status-change time must reveal the edit");
        assert!(matches!(
            ensure_unchanged(&reader, &before, &path),
            Err(HashUtilityError::FileChanged { .. })
        ));
    }

    #[cfg(all(
        feature = "mmap",
        feature = "blake3",
        feature = "parallel",
        feature = "sha2"
    ))]
    #[test]
    fn only_parallel_blake3_maps_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("large.bin");
        let file = File::create(&path).unwrap();
        file.set_len(MMAP_MIN_SIZE).unwrap();
        let file = File::open(&path).unwrap();
        let mapped = |algorithms: &[Algorithm], parallel: bool| {
            let mut hashers = HasherSet::new(algorithms).unwrap();
            hash_mapped(&file, &mut hashers, MMAP_MIN_SIZE, parallel, &path).unwrap()
        };
        // Directory workers and other algorithms read the file, so a
        // concurrent truncation cannot raise SIGBUS there.
        assert_eq!(mapped(&[Algorithm::Blake3], false), None);
        assert_eq!(mapped(&[Algorithm::Sha256], true), None);
        assert_eq!(
            mapped(&[Algorithm::Blake3], true),
            Some(MMAP_MIN_SIZE),
            "a direct BLAKE3 hash keeps the parallel mapped path"
        );
    }

    #[test]
    fn read_errors_from_files_keep_their_path() {
        let directory = tempfile::tempdir().unwrap();
        // Reading a directory opened as a file fails on every platform that
        // allows the open at all; either way the error must name the path.
        match hash_file(directory.path(), &[Algorithm::Sha256]) {
            Err(HashUtilityError::IoError { path, .. }) => {
                assert_eq!(path.as_deref(), Some(directory.path()));
            }
            Err(HashUtilityError::PermissionDenied { path, .. }) => {
                assert_eq!(path, directory.path());
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }
}
