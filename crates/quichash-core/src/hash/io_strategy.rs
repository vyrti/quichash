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

/// Open a file discovered by walking `root`, without following a symbolic
/// link in any component below `root`, and require the opened object to be a
/// regular file.
///
/// `root` must be a canonical directory and `path` an entry below it, as a
/// walk from that root produces. A walk records only regular files reached
/// through real directories, but an entry or one of its parent directories
/// can be replaced between discovery and opening. Refusing links and special
/// files here keeps a replaced entry from redirecting the read outside the
/// tree or blocking on a FIFO:
///
/// - Linux resolves the path with `openat2(RESOLVE_NO_SYMLINKS)`.
/// - macOS opens it with `O_NOFOLLOW_ANY`.
/// - Other Unix systems, and Linux kernels without `openat2`, open one
///   component at a time with `openat(O_NOFOLLOW)`, starting from `root`.
/// - Windows refuses a reparse point in the final component only; a junction
///   swapped in for a parent directory is not detected.
#[cfg(feature = "filesystem")]
pub(crate) fn open_regular(root: &Path, path: &Path, mode: HashMode) -> io::Result<File> {
    let relative = path
        .strip_prefix(root)
        .ok()
        .filter(|relative| is_plain_relative(relative))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "path is not a file inside the walked directory",
            )
        })?;
    let file = open_beneath(root, path, relative, mode)?;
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

/// Whether `path` is non-empty and made only of ordinary names.
#[cfg(feature = "filesystem")]
fn is_plain_relative(path: &Path) -> bool {
    let mut components = path.components().peekable();
    components.peek().is_some()
        && components.all(|component| matches!(component, std::path::Component::Normal(_)))
}

/// Flags for the final component: read-only, close-on-exec, no symbolic
/// link, and non-blocking so a FIFO cannot block the open. `O_NONBLOCK` is
/// cleared again once the descriptor is known to be a regular file.
#[cfg(all(unix, feature = "filesystem"))]
const FINAL_FLAGS: libc::c_int =
    libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK | LARGE_FILE;

/// The C library adds `O_LARGEFILE` to its own `open` on 32-bit Linux, but
/// neither the raw `openat2` system call nor `openat` does. Without it, a
/// file of 2 GiB or more fails with `EOVERFLOW` there.
#[cfg(all(target_os = "linux", feature = "filesystem"))]
const LARGE_FILE: libc::c_int = libc::O_LARGEFILE;
#[cfg(all(unix, not(target_os = "linux"), feature = "filesystem"))]
const LARGE_FILE: libc::c_int = 0;

#[cfg(all(target_os = "linux", feature = "filesystem"))]
fn open_beneath(root: &Path, path: &Path, relative: &Path, _mode: HashMode) -> io::Result<File> {
    match linux::open_without_symlinks(path, FINAL_FLAGS) {
        Some(result) => result.map_err(name_symlink_errors),
        None => open_by_components(root, relative, FINAL_FLAGS).map_err(name_symlink_errors),
    }
}

#[cfg(all(target_vendor = "apple", feature = "filesystem"))]
fn open_beneath(root: &Path, path: &Path, relative: &Path, _mode: HashMode) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    // O_NOFOLLOW_ANY (macOS 11 and later) refuses a symbolic link in any
    // component. The path below a canonical root contains none at discovery.
    let result = OpenOptions::new()
        .read(true)
        .custom_flags(FINAL_FLAGS | libc::O_NOFOLLOW_ANY)
        .open(path);
    match result {
        // Older systems reject the flag; walk the components instead.
        Err(error) if error.raw_os_error() == Some(libc::EINVAL) => {
            open_by_components(root, relative, FINAL_FLAGS)
        }
        result => result,
    }
    .map_err(name_symlink_errors)
}

#[cfg(all(
    unix,
    not(target_os = "linux"),
    not(target_vendor = "apple"),
    feature = "filesystem"
))]
fn open_beneath(root: &Path, _path: &Path, relative: &Path, _mode: HashMode) -> io::Result<File> {
    open_by_components(root, relative, FINAL_FLAGS).map_err(name_symlink_errors)
}

#[cfg(all(windows, feature = "filesystem"))]
fn open_beneath(_root: &Path, path: &Path, _relative: &Path, mode: HashMode) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_SEQUENTIAL_SCAN,
    };
    let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
    if mode == HashMode::Full {
        flags |= FILE_FLAG_SEQUENTIAL_SCAN;
    }
    OpenOptions::new().read(true).custom_flags(flags).open(path)
}

#[cfg(all(not(unix), not(windows), feature = "filesystem"))]
fn open_beneath(_root: &Path, path: &Path, _relative: &Path, _mode: HashMode) -> io::Result<File> {
    File::open(path)
}

/// Open `relative` below `root` one component at a time, refusing a
/// symbolic link at every step.
#[cfg(all(unix, feature = "filesystem"))]
#[allow(unsafe_code)]
fn open_by_components(root: &Path, relative: &Path, final_flags: libc::c_int) -> io::Result<File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;

    // Directories only need to be searched. Linux can open them without
    // read permission; elsewhere every directory below the root was listed
    // by the walk and is readable.
    #[cfg(target_os = "linux")]
    const DIRECTORY_FLAGS: libc::c_int =
        libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    const DIRECTORY_FLAGS: libc::c_int =
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

    let mut directory: OwnedFd = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(root)?
        .into();
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let std::path::Component::Normal(name) = component else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let name = CString::new(name.as_bytes())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let last = components.peek().is_none();
        let flags = if last { final_flags } else { DIRECTORY_FLAGS };
        // SAFETY: `directory` is a live descriptor and `name` is a
        // NUL-terminated string that outlives the call.
        let descriptor = unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(), flags) };
        if descriptor < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `openat` returned a new descriptor that nothing else owns.
        let opened = unsafe { OwnedFd::from_raw_fd(descriptor) };
        if last {
            return Ok(File::from(opened));
        }
        directory = opened;
    }
    Err(io::ErrorKind::InvalidInput.into())
}

/// Describe the error a refused symbolic link produces.
#[cfg(all(unix, feature = "filesystem"))]
fn name_symlink_errors(error: io::Error) -> io::Error {
    if error.raw_os_error() == Some(libc::ELOOP) {
        io::Error::new(
            error.kind(),
            "the path contains a symbolic link, so it changed after it was found",
        )
    } else {
        error
    }
}

#[cfg(all(target_os = "linux", feature = "filesystem"))]
mod linux {
    use std::fs::File;
    use std::io;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// `struct open_how` from `linux/openat2.h`.
    #[repr(C)]
    struct OpenHow {
        flags: u64,
        mode: u64,
        resolve: u64,
    }

    const RESOLVE_NO_SYMLINKS: u64 = 0x04;

    /// Set once `openat2` turned out to be missing (Linux before 5.6) or
    /// blocked by a seccomp filter, which commonly answers `EPERM`.
    static UNAVAILABLE: AtomicBool = AtomicBool::new(false);

    /// Open `path` without following a symbolic link in any component.
    /// Returns `None` when `openat2` is unavailable.
    #[allow(unsafe_code)]
    pub(super) fn open_without_symlinks(
        path: &Path,
        flags: libc::c_int,
    ) -> Option<io::Result<File>> {
        use std::ffi::CString;
        use std::os::fd::{FromRawFd, OwnedFd};
        use std::os::unix::ffi::OsStrExt;

        if UNAVAILABLE.load(Ordering::Relaxed) {
            return None;
        }
        let path = match CString::new(path.as_os_str().as_bytes()) {
            Ok(path) => path,
            Err(error) => return Some(Err(io::Error::new(io::ErrorKind::InvalidInput, error))),
        };
        let how = OpenHow {
            flags: flags as u64,
            mode: 0,
            resolve: RESOLVE_NO_SYMLINKS,
        };
        loop {
            // SAFETY: `path` is NUL-terminated and `how` is a properly sized
            // `open_how`; both outlive the call, which only reads them.
            let result = unsafe {
                libc::syscall(
                    libc::SYS_openat2,
                    libc::AT_FDCWD,
                    path.as_ptr(),
                    &raw const how,
                    std::mem::size_of::<OpenHow>(),
                )
            };
            if result >= 0 {
                // SAFETY: the syscall returned a new descriptor that nothing
                // else owns.
                return Some(Ok(File::from(unsafe {
                    OwnedFd::from_raw_fd(result as libc::c_int)
                })));
            }
            let error = io::Error::last_os_error();
            match error.raw_os_error() {
                Some(libc::EINTR) => continue,
                Some(libc::ENOSYS | libc::EPERM) => {
                    UNAVAILABLE.store(true, Ordering::Relaxed);
                    return None;
                }
                _ => return Some(Err(error)),
            }
        }
    }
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

#[cfg(all(test, unix, feature = "filesystem"))]
mod tests {
    use std::io::Read;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    use super::*;

    /// A canonical root containing `dir/file.txt`, and a directory outside
    /// it containing `file.txt` with different contents.
    struct Tree {
        _directory: tempfile::TempDir,
        root: PathBuf,
        outside: PathBuf,
    }

    fn tree() -> Tree {
        let directory = tempfile::tempdir().unwrap();
        let base = directory.path().canonicalize().unwrap();
        let root = base.join("root");
        let outside = base.join("outside");
        std::fs::create_dir_all(root.join("dir")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(root.join("dir/file.txt"), b"inside").unwrap();
        std::fs::write(outside.join("file.txt"), b"outside").unwrap();
        Tree {
            _directory: directory,
            root,
            outside,
        }
    }

    fn contents(mut file: File) -> String {
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        text
    }

    /// Replace `root/dir` with a symbolic link to the outside directory, as
    /// a concurrent rename could after the walk recorded `dir/file.txt`.
    fn swap_parent_for_link(tree: &Tree) -> PathBuf {
        std::fs::rename(tree.root.join("dir"), tree.root.join("moved")).unwrap();
        symlink(&tree.outside, tree.root.join("dir")).unwrap();
        tree.root.join("dir/file.txt")
    }

    #[test]
    fn walked_files_open_normally() {
        let tree = tree();
        let file = open_regular(&tree.root, &tree.root.join("dir/file.txt"), HashMode::Full);
        assert_eq!(contents(file.unwrap()), "inside");
    }

    #[test]
    fn a_parent_directory_swapped_for_a_link_is_refused() {
        let tree = tree();
        let path = swap_parent_for_link(&tree);
        // A plain open, even with O_NOFOLLOW on the last component, would
        // read the file outside the tree.
        assert_eq!(contents(File::open(&path).unwrap()), "outside");
        let error = open_regular(&tree.root, &path, HashMode::Full).unwrap_err();
        assert!(
            error.to_string().contains("symbolic link") || error.raw_os_error().is_some(),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn the_component_walk_refuses_links_too() {
        let tree = tree();
        let file = open_by_components(&tree.root, Path::new("dir/file.txt"), FINAL_FLAGS);
        assert_eq!(contents(file.unwrap()), "inside");
        swap_parent_for_link(&tree);
        assert!(open_by_components(&tree.root, Path::new("dir/file.txt"), FINAL_FLAGS).is_err());
    }

    #[test]
    fn a_final_link_is_refused() {
        let tree = tree();
        let link = tree.root.join("link.txt");
        symlink(tree.outside.join("file.txt"), &link).unwrap();
        assert!(open_regular(&tree.root, &link, HashMode::Full).is_err());
        assert!(open_by_components(&tree.root, Path::new("link.txt"), FINAL_FLAGS).is_err());
    }

    #[test]
    fn paths_outside_the_root_are_refused() {
        let tree = tree();
        for path in [
            tree.outside.join("file.txt"),
            tree.root.join("dir/../../outside/file.txt"),
            tree.root.clone(),
        ] {
            let error = open_regular(&tree.root, &path, HashMode::Full).unwrap_err();
            assert_eq!(
                error.kind(),
                io::ErrorKind::InvalidInput,
                "{}",
                path.display()
            );
        }
    }
}
