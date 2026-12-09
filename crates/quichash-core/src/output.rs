//! Crash-safe creation and replacement of output files.
//!
//! [`AtomicFile`] writes to a temporary file in the destination's directory
//! and renames it over the destination only after everything was written and
//! synced. A failed or interrupted write therefore never truncates or removes
//! an existing file at the destination. On Unix the directory is synced after
//! the rename as well, so a completed commit survives a crash or power loss.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::HashUtilityError;

/// An output file that replaces its destination only when committed.
///
/// Dropping an `AtomicFile` without calling [`AtomicFile::commit`] removes
/// the temporary file and leaves the destination untouched.
pub struct AtomicFile {
    destination: PathBuf,
    directory: PathBuf,
    temporary: PathBuf,
    writer: Option<BufWriter<File>>,
    committed: bool,
}

impl AtomicFile {
    /// Create a temporary file next to `destination`.
    ///
    /// When `destination` is a symbolic link, the file it points to is the one
    /// replaced on commit. On Unix the permission bits of an existing
    /// destination are carried over to the new file; its owner, group,
    /// extended attributes, and ACLs are not, as with any write-and-rename
    /// replacement. A new destination gets the usual mode for new files.
    pub fn create(destination: &Path) -> Result<Self, HashUtilityError> {
        let destination = match fs::canonicalize(destination) {
            Ok(existing) => {
                if existing.is_dir() {
                    return Err(HashUtilityError::InvalidArguments {
                        message: format!(
                            "output path '{}' is a directory",
                            crate::path_utils::display_path(destination)
                        ),
                    });
                }
                existing
            }
            Err(_) => destination.to_owned(),
        };
        let directory = match destination.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_owned(),
            _ => PathBuf::from("."),
        };
        let name = destination
            .file_name()
            .ok_or_else(|| HashUtilityError::InvalidArguments {
                message: format!(
                    "output path '{}' does not name a file",
                    crate::path_utils::display_path(&destination)
                ),
            })?;

        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let (temporary, file) = loop {
            let mut temporary_name = std::ffi::OsString::from(".");
            temporary_name.push(name);
            temporary_name.push(format!(
                ".{}-{}.tmp",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            let temporary = directory.join(temporary_name);
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)
            {
                Ok(file) => break (temporary, file),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(HashUtilityError::from_io_error(
                        error,
                        "creating output file",
                        Some(destination),
                    ));
                }
            }
        };
        // Constructed first so that an error below removes the temporary file.
        let mut output = Self {
            destination,
            directory,
            temporary,
            writer: None,
            committed: false,
        };
        // Windows has only a read-only attribute, and a read-only destination
        // could not be replaced anyway, so nothing is copied there.
        #[cfg(unix)]
        if let Ok(metadata) = fs::metadata(&output.destination) {
            copy_permissions(&file, &metadata.permissions()).map_err(|error| {
                HashUtilityError::from_io_error(
                    error,
                    "copying output file permissions",
                    Some(output.destination.clone()),
                )
            })?;
        }
        output.writer = Some(BufWriter::new(file));
        Ok(output)
    }

    /// Path that the file will have once committed.
    pub fn destination(&self) -> &Path {
        &self.destination
    }

    /// Path of the temporary file currently being written.
    pub fn temporary_path(&self) -> &Path {
        &self.temporary
    }

    /// Flush and sync the data, rename it over the destination, and on Unix
    /// sync the directory so that the rename is durable too.
    ///
    /// Returns the destination path. An error from the final directory sync
    /// is returned even though the destination has already been replaced.
    pub fn commit(mut self) -> Result<PathBuf, HashUtilityError> {
        let writer = self
            .writer
            .take()
            .expect("an uncommitted AtomicFile has a writer");
        let file = writer.into_inner().map_err(|error| {
            HashUtilityError::from_io_error(
                error.into_error(),
                "writing output file",
                Some(self.destination.clone()),
            )
        })?;
        file.sync_all().map_err(|error| {
            HashUtilityError::from_io_error(
                error,
                "syncing output file",
                Some(self.destination.clone()),
            )
        })?;
        drop(file);
        fs::rename(&self.temporary, &self.destination).map_err(|error| {
            HashUtilityError::from_io_error(
                error,
                "replacing output file",
                Some(self.destination.clone()),
            )
        })?;
        self.committed = true;
        sync_directory(&self.directory).map_err(|error| {
            HashUtilityError::from_io_error(
                error,
                "syncing output directory",
                Some(self.destination.clone()),
            )
        })?;
        Ok(self.destination.clone())
    }
}

/// Give the replacement file the permission bits of the file it replaces.
///
/// Filesystems without Unix permissions, such as FAT or some network shares,
/// refuse the change; that is accepted as long as the new file grants no
/// access that the old one did not, so a replaced database never becomes
/// readable by more users than before.
#[cfg(unix)]
fn copy_permissions(file: &File, wanted: &fs::Permissions) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    const BITS: u32 = 0o7777;
    let Err(error) = file.set_permissions(wanted.clone()) else {
        return Ok(());
    };
    let actual = file.metadata()?.permissions().mode() & BITS;
    if actual & !(wanted.mode() & BITS) == 0 {
        Ok(())
    } else {
        Err(error)
    }
}

/// Make a rename in `directory` durable.
///
/// Filesystems that cannot sync a directory report that as unsupported or
/// invalid; their renames are as durable as they can be made, so that is
/// not an error.
#[cfg(unix)]
fn sync_directory(directory: &Path) -> io::Result<()> {
    // ENOTSUP and EOPNOTSUPP are the same value on some systems, so they are
    // compared rather than matched.
    let unsupported = |code: i32| {
        code == libc::EINVAL
            || code == libc::ENOTSUP
            || code == libc::EOPNOTSUPP
            || code == libc::ENOTTY
    };
    match File::open(directory)?.sync_all() {
        Err(error) if error.raw_os_error().is_some_and(unsupported) => Ok(()),
        result => result,
    }
}

/// Windows cannot sync a directory through a file handle, so a rename there
/// is as durable as the filesystem's own metadata journal makes it.
#[cfg(not(unix))]
fn sync_directory(_directory: &Path) -> io::Result<()> {
    Ok(())
}

impl Write for AtomicFile {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.writer
            .as_mut()
            .expect("an uncommitted AtomicFile has a writer")
            .write(buffer)
    }

    fn write_all(&mut self, buffer: &[u8]) -> io::Result<()> {
        self.writer
            .as_mut()
            .expect("an uncommitted AtomicFile has a writer")
            .write_all(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer
            .as_mut()
            .expect("an uncommitted AtomicFile has a writer")
            .flush()
    }
}

impl Drop for AtomicFile {
    fn drop(&mut self) {
        if !self.committed {
            // Close the file first: Windows cannot remove an open file.
            drop(self.writer.take());
            let _ = fs::remove_file(&self.temporary);
        }
    }
}

/// Write `contents` to `destination` through an [`AtomicFile`].
pub fn write_atomic(destination: &Path, contents: &[u8]) -> Result<PathBuf, HashUtilityError> {
    let mut file = AtomicFile::create(destination)?;
    file.write_all(contents).map_err(|error| {
        HashUtilityError::from_io_error(error, "writing output file", Some(destination.to_owned()))
    })?;
    file.commit()
}

/// Absolute form of `path` with its directory canonicalized, for comparing
/// with walked paths. The file itself does not need to exist.
pub(crate) fn canonical_location(path: &Path) -> Option<PathBuf> {
    if let Ok(canonical) = path.canonicalize() {
        return Some(canonical);
    }
    let name = path.file_name()?;
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    Some(parent.canonicalize().ok()?.join(name))
}

/// Refuse to write a report over one of the files it was produced from.
pub fn ensure_not_input(output: &Path, inputs: &[&Path]) -> Result<(), HashUtilityError> {
    let Some(output_location) = canonical_location(output) else {
        return Ok(());
    };
    for input in inputs {
        if canonical_location(input).as_ref() == Some(&output_location) {
            return Err(HashUtilityError::InvalidArguments {
                message: format!(
                    "output file '{}' is also an input; choose a different output path",
                    crate::path_utils::display_path(output)
                ),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uncommitted_output_leaves_the_destination_untouched() {
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("report.txt");
        fs::write(&destination, b"previous").unwrap();

        let mut file = AtomicFile::create(&destination).unwrap();
        file.write_all(b"partial").unwrap();
        let temporary = file.temporary_path().to_owned();
        assert!(temporary.exists());
        drop(file);

        assert!(!temporary.exists());
        assert_eq!(fs::read(&destination).unwrap(), b"previous");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn committed_output_replaces_the_destination() {
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("report.txt");
        fs::write(&destination, b"previous").unwrap();
        write_atomic(&destination, b"new contents").unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"new contents");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn replacing_a_file_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("db.qh");
        fs::write(&destination, b"previous").unwrap();
        fs::set_permissions(&destination, fs::Permissions::from_mode(0o640)).unwrap();
        write_atomic(&destination, b"new contents").unwrap();
        let mode = fs::metadata(&destination).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
    }

    #[test]
    fn outputs_that_alias_inputs_are_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("db.qh");
        fs::write(&input, b"").unwrap();
        let alias = directory.path().join(".").join("db.qh");
        assert!(ensure_not_input(&alias, &[input.as_path()]).is_err());
        let other = directory.path().join("report.txt");
        assert!(ensure_not_input(&other, &[input.as_path()]).is_ok());
    }

    #[test]
    fn directories_are_not_valid_destinations() {
        let directory = tempfile::tempdir().unwrap();
        assert!(AtomicFile::create(directory.path()).is_err());
    }
}
