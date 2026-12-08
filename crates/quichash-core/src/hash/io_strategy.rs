use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

use super::HashMode;

/// Open a hashing input with the best non-binding cache hint available on the
/// current platform. Unsupported filesystems behave like `File::open`.
pub(crate) fn open(path: &Path, mode: HashMode) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);

    #[cfg(windows)]
    if mode == HashMode::Full {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_SEQUENTIAL_SCAN;
        options.custom_flags(FILE_FLAG_SEQUENTIAL_SCAN);
    }

    let file = options.open(path)?;
    advise(&file, mode);
    Ok(file)
}

/// Open a file discovered by a directory walk without following a symbolic
/// link in its final component, and require the opened object to be a
/// regular file.
///
/// A walk records only regular files, but the entry can be replaced between
/// discovery and opening. Refusing links and special files here keeps a
/// replaced entry from redirecting the read outside the tree or blocking on
/// a FIFO.
#[cfg(feature = "filesystem")]
pub(crate) fn open_regular(path: &Path, mode: HashMode) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NONBLOCK keeps a FIFO from blocking the open; it is cleared again
        // below once the descriptor is known to be a regular file.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_SEQUENTIAL_SCAN,
        };
        let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
        if mode == HashMode::Full {
            flags |= FILE_FLAG_SEQUENTIAL_SCAN;
        }
        options.custom_flags(flags);
    }

    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    #[cfg(unix)]
    clear_nonblocking(&file)?;
    advise(&file, mode);
    Ok(file)
}

#[cfg(all(unix, feature = "filesystem"))]
#[allow(unsafe_code)]
fn clear_nonblocking(file: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;

    let descriptor = file.as_raw_fd();
    // SAFETY: `file` owns a live descriptor for the duration of both calls,
    // and F_GETFL/F_SETFL take and return plain integer flags.
    let flags = unsafe { libc::fcntl(descriptor, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: as above.
    if unsafe { libc::fcntl(descriptor, libc::F_SETFL, flags & !libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[allow(unsafe_code)]
fn advise(file: &File, mode: HashMode) {
    use std::os::fd::AsRawFd;

    let advice = match mode {
        HashMode::Full => libc::POSIX_FADV_SEQUENTIAL,
        HashMode::Sampled => libc::POSIX_FADV_RANDOM,
    };
    // SAFETY: `file` owns a live descriptor for the duration of this advisory
    // call. Offset and length select the complete file.
    let _ = unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, advice) };
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn advise(file: &File, mode: HashMode) {
    use std::os::fd::AsRawFd;

    if mode == HashMode::Full {
        // SAFETY: `file` owns a live descriptor and F_RDAHEAD consumes only an
        // integer enable flag without retaining any borrowed state.
        let _ = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_RDAHEAD, 1) };
    }
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd", target_os = "macos")))]
fn advise(_file: &File, _mode: HashMode) {}
