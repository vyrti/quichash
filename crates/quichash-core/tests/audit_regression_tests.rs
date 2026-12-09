//! Regression tests for correctness and safety fixes in hashing, scanning,
//! verification, database formats, and reports.

use std::fs;
use std::path::{Path, PathBuf};

use quichash_core::compare::CompareEngine;
use quichash_core::database::{DatabaseFormat, DatabaseHandler};
use quichash_core::error::HashUtilityError;
use quichash_core::hash::HashComputer;
use quichash_core::scan::ScanEngine;
use quichash_core::verify::VerifyEngine;
use quichash_core::{Algorithm, DigestValue, FailurePolicy, HashMode, Manifest, ManifestEntry};

fn sha256(data: &[u8]) -> String {
    quichash_core::hash_bytes(data, &[Algorithm::Sha256]).unwrap()[0].to_hex()
}

fn blake3(data: &[u8]) -> String {
    quichash_core::hash_bytes(data, &[Algorithm::Blake3]).unwrap()[0].to_hex()
}

/// Make `path` unreadable, or return false when that is impossible (for
/// example when the tests run as root).
#[cfg(unix)]
fn make_unreadable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    fs::read(path).is_err()
}

#[cfg(unix)]
fn make_readable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
}

// --- Digest parsing ------------------------------------------------------

#[test]
fn malformed_hex_digests_are_errors_not_panics() {
    // 32 bytes for MD5, with a two-byte character straddling a digit pair.
    let straddling = format!("a{}", "é".repeat(15)) + "a";
    assert_eq!(straddling.len(), 32);
    assert!(matches!(
        DigestValue::from_hex(Algorithm::Md5, &straddling),
        Err(HashUtilityError::InvalidDigest { .. })
    ));
    // Signs are not hexadecimal digits.
    let signed = "+f".repeat(16);
    assert!(DigestValue::from_hex(Algorithm::Md5, &signed).is_err());
    let valid = "0F".repeat(16);
    assert_eq!(
        DigestValue::from_hex(Algorithm::Md5, &valid)
            .unwrap()
            .to_hex(),
        "0f".repeat(16)
    );
}

// --- Buffer sizes --------------------------------------------------------

#[test]
fn degenerate_buffer_sizes_still_hash_the_whole_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("data.bin");
    let data: Vec<u8> = (0..10_000_u32).map(|value| value as u8).collect();
    fs::write(&path, &data).unwrap();

    for size in [0, 1, usize::MAX] {
        let computer = HashComputer::with_buffer_size(size);
        assert!(computer.buffer_size() >= 1);
        assert_eq!(
            computer.compute_hash(&path, "sha256").unwrap().hash,
            sha256(&data),
            "buffer size {size}"
        );
        assert_eq!(
            computer.compute_hash_fast(&path, "sha256").unwrap().hash,
            sha256(&data)
        );
    }
}

#[test]
fn empty_algorithm_lists_are_rejected() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("data.bin");
    fs::write(&path, b"data").unwrap();
    let computer = HashComputer::new();
    assert!(matches!(
        computer.compute_multiple_hashes(&path, &[]),
        Err(HashUtilityError::InvalidArguments { .. })
    ));
    assert!(matches!(
        quichash_core::hash_file_mode(&path, &[], HashMode::Sampled),
        Err(HashUtilityError::InvalidArguments { .. })
    ));
}

// --- Verification --------------------------------------------------------

#[cfg(unix)]
#[test]
fn unreadable_files_are_verification_failures() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("tree");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.txt"), b"a").unwrap();
    fs::write(root.join("secret.txt"), b"secret").unwrap();
    let database = directory.path().join("db.qh");
    ScanEngine::new()
        .scan_directory(&root, "sha256", &database)
        .unwrap();

    if !make_unreadable(&root.join("secret.txt")) {
        make_readable(&root.join("secret.txt"));
        return;
    }
    for parallel in [true, false] {
        let report = VerifyEngine::with_parallel(parallel)
            .verify(&database, &root)
            .unwrap();
        assert_eq!(report.matches, 1);
        assert_eq!(report.failures.len(), 1, "parallel: {parallel}");
        assert!(report.has_issues());
    }
    make_readable(&root.join("secret.txt"));
}

#[test]
fn malformed_database_lines_are_verification_failures() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("tree");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.txt"), b"a").unwrap();
    let database = directory.path().join("db.qh");
    fs::write(
        &database,
        format!(
            "{}  sha256  normal  a.txt\nnot a database row\n",
            sha256(b"a")
        ),
    )
    .unwrap();

    let report = VerifyEngine::new().verify(&database, &root).unwrap();
    assert_eq!(report.matches, 1);
    assert_eq!(report.failures.len(), 1);
    assert!(report.failures[0].message.starts_with("line 2:"));
    assert!(report.has_issues());

    fs::write(&database, "garbage only\n").unwrap();
    let report = VerifyEngine::new().verify(&database, &root).unwrap();
    assert!(report.has_issues());
}

#[cfg(unix)]
#[test]
fn verification_never_reads_outside_the_root() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("tree");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("inside.txt"), b"inside").unwrap();
    fs::write(directory.path().join("outside.txt"), b"outside").unwrap();
    std::os::unix::fs::symlink("../outside.txt", root.join("link.txt")).unwrap();

    let entry = |path: &str| ManifestEntry {
        relative_path: PathBuf::from(path),
        size: 7,
        mode: HashMode::Full,
        digests: quichash_core::hash_bytes(b"outside", &[Algorithm::Sha256]).unwrap(),
    };
    let manifest = Manifest {
        entries: vec![
            entry("../outside.txt"),
            entry(directory.path().join("outside.txt").to_str().unwrap()),
            entry("link.txt"),
        ],
    };
    let report = quichash_core::verify_folder(
        &manifest,
        &root,
        FailurePolicy::Continue,
        &quichash_core::NoopObserver,
    )
    .unwrap();
    assert_eq!(report.matches, 0);
    assert!(report.mismatches.is_empty());
    // `..` and absolute paths are rejected; the link is not a regular file.
    assert_eq!(report.issues.len(), 2);
    assert_eq!(report.missing_files, vec![PathBuf::from("link.txt")]);
    assert_eq!(report.new_files, vec![PathBuf::from("inside.txt")]);

    assert!(
        quichash_core::verify_folder(
            &manifest,
            &root,
            FailurePolicy::FailFast,
            &quichash_core::NoopObserver,
        )
        .is_err()
    );
}

// --- Scanning ------------------------------------------------------------

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

#[test]
fn sequential_and_parallel_scans_write_identical_sorted_databases() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("tree");
    fs::create_dir_all(root.join("sub/inner")).unwrap();
    for name in ["b.txt", "a.txt", "sub/z.txt", "sub/inner/c.txt"] {
        fs::write(root.join(name), name).unwrap();
    }
    // A relative root used to leak into sequential output.
    let relative_root = pathdiff(&root);
    let sequential = directory.path().join("sequential.qh");
    let parallel = directory.path().join("parallel.qh");
    ScanEngine::with_parallel(false)
        .scan_directory(&relative_root, "sha256", &sequential)
        .unwrap();
    ScanEngine::with_parallel(true)
        .scan_directory(&relative_root, "sha256", &parallel)
        .unwrap();
    let text = read(&sequential);
    assert_eq!(text, read(&parallel));
    let names: Vec<_> = text
        .lines()
        .map(|line| line.rsplit("  ").next().unwrap().replace('\\', "/"))
        .collect();
    assert_eq!(names, ["a.txt", "b.txt", "sub/inner/c.txt", "sub/z.txt"]);
}

/// `path` relative to the current directory when possible.
fn pathdiff(path: &Path) -> PathBuf {
    let current = std::env::current_dir().unwrap().canonicalize().unwrap();
    let path = path.canonicalize().unwrap();
    match path.strip_prefix(&current) {
        Ok(relative) => relative.to_owned(),
        Err(_) => path,
    }
}

#[test]
fn scanning_a_file_or_with_an_unknown_algorithm_fails_without_output() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("file.txt");
    fs::write(&file, b"file").unwrap();
    let output = directory.path().join("out.qh");
    for parallel in [true, false] {
        let engine = ScanEngine::with_parallel(parallel);
        assert!(engine.scan_directory(&file, "sha256", &output).is_err());
        assert!(
            engine
                .scan_directory(directory.path(), "no-such-hash", &output)
                .is_err()
        );
    }
    assert!(!output.exists());
}

#[test]
fn a_failed_scan_keeps_the_previous_database() {
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("db.qh");
    fs::write(&output, b"previous contents\n").unwrap();
    let missing = directory.path().join("missing");
    assert!(
        ScanEngine::new()
            .scan_directory(&missing, "sha256", &output)
            .is_err()
    );
    assert_eq!(read(&output), "previous contents\n");
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[test]
fn the_output_inside_the_tree_is_not_scanned() {
    let directory = tempfile::tempdir().unwrap();
    fs::write(directory.path().join("a.txt"), b"a").unwrap();
    let output = directory.path().join("db.qh");
    for parallel in [true, false] {
        let stats = ScanEngine::with_parallel(parallel)
            .scan_directory(directory.path(), "sha256", &output)
            .unwrap();
        assert_eq!(stats.files_processed, 1);
        assert!(stats.failures.is_empty());
        assert!(!read(&output).contains("db.qh"));
    }
}

#[test]
fn several_directories_share_one_header_and_distinct_paths() {
    let directory = tempfile::tempdir().unwrap();
    for name in ["one", "two"] {
        fs::create_dir(directory.path().join(name)).unwrap();
        fs::write(directory.path().join(name).join("same.txt"), name).unwrap();
    }
    let output = directory.path().join("db.hashdeep");
    let roots = [directory.path().join("one"), directory.path().join("two")];
    let stats = ScanEngine::with_parallel(true)
        .with_format(DatabaseFormat::Hashdeep)
        .scan_directories(&roots, "sha256", &output)
        .unwrap();
    assert_eq!(stats.files_processed, 2);
    assert_eq!(
        stats.base_directory,
        directory.path().canonicalize().unwrap()
    );
    let text = read(&output).replace('\\', "/");
    assert_eq!(text.matches("%%%% HASHDEEP-1.0").count(), 1);
    assert!(text.contains(",one/same.txt\n"));
    assert!(text.contains(",two/same.txt\n"));

    let report = VerifyEngine::new()
        .verify(&output, &stats.base_directory)
        .unwrap();
    assert_eq!(report.matches, 2);
    assert_eq!(report.new_files.len(), 0);
}

#[cfg(feature = "zstd")]
#[test]
fn compressed_scans_round_trip_without_a_plain_intermediate() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("tree");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.txt"), b"a").unwrap();
    // A pre-existing plain database next to the output must survive.
    fs::write(directory.path().join("db.qh"), b"keep me\n").unwrap();
    let output = directory.path().join("db.qh.zst");
    ScanEngine::new()
        .with_compression(true)
        .scan_directory(&root, "sha256", &output)
        .unwrap();
    assert_eq!(read(&directory.path().join("db.qh")), "keep me\n");
    let report = VerifyEngine::new().verify(&output, &root).unwrap();
    assert_eq!(report.matches, 1);
    assert!(!report.has_issues());
}

#[cfg(unix)]
#[test]
fn unreadable_files_are_reported_as_scan_failures() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("tree");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.txt"), b"a").unwrap();
    fs::write(root.join("secret.txt"), b"secret").unwrap();
    if !make_unreadable(&root.join("secret.txt")) {
        make_readable(&root.join("secret.txt"));
        return;
    }
    for parallel in [true, false] {
        let stats = ScanEngine::with_parallel(parallel)
            .scan_directory(&root, "sha256", &directory.path().join("db.qh"))
            .unwrap();
        assert_eq!(stats.files_processed, 1);
        assert_eq!(stats.files_failed, 1);
        assert_eq!(stats.failures.len(), 1);
    }
    make_readable(&root.join("secret.txt"));
}

// --- .hashignore ---------------------------------------------------------

#[test]
fn parent_hashignore_patterns_are_relative_to_their_own_directory() {
    let directory = tempfile::tempdir().unwrap();
    let parent = directory.path().canonicalize().unwrap();
    let root = parent.join("project");
    fs::create_dir_all(root.join("cache")).unwrap();
    fs::create_dir_all(root.join("project/cache")).unwrap();
    // Anchored at `parent`: means parent/project/cache, i.e. root/cache.
    fs::write(parent.join(".hashignore"), "/project/cache/\n").unwrap();
    fs::write(root.join("cache/skip.txt"), b"skip").unwrap();
    fs::write(root.join("project/cache/keep.txt"), b"keep").unwrap();

    let handler = quichash_core::ignore_handler::IgnoreHandler::new(&root).unwrap();
    assert!(handler.should_ignore(Path::new("cache"), true));
    assert!(!handler.should_ignore(Path::new("project/cache"), true));
}

#[test]
fn closer_hashignore_files_take_precedence() {
    let directory = tempfile::tempdir().unwrap();
    let parent = directory.path().canonicalize().unwrap();
    let root = parent.join("project");
    fs::create_dir(&root).unwrap();
    fs::write(parent.join(".hashignore"), "*.log\n").unwrap();
    fs::write(root.join(".hashignore"), "!keep.log\n").unwrap();
    let handler = quichash_core::ignore_handler::IgnoreHandler::new(&root).unwrap();
    assert!(handler.should_ignore(Path::new("other.log"), false));
    assert!(!handler.should_ignore(Path::new("keep.log"), false));
}

#[test]
fn invalid_hashignore_patterns_fail_the_scan() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("tree");
    fs::create_dir(&root).unwrap();
    fs::write(root.join(".hashignore"), "{unclosed\n").unwrap();
    fs::write(root.join("a.txt"), b"a").unwrap();
    assert!(quichash_core::ignore_handler::IgnoreHandler::new(&root).is_err());
    assert!(
        ScanEngine::new()
            .scan_directory(&root, "sha256", &directory.path().join("db.qh"))
            .is_err()
    );
}

// --- Database formats ----------------------------------------------------

#[test]
fn hashdeep_output_needs_every_algorithm_for_every_file() {
    let entry = |path: &str, algorithm: Algorithm| ManifestEntry {
        relative_path: PathBuf::from(path),
        size: 1,
        mode: HashMode::Full,
        digests: quichash_core::hash_bytes(b"x", &[algorithm]).unwrap(),
    };
    let manifest = Manifest {
        entries: vec![entry("a", Algorithm::Blake3), entry("b", Algorithm::Sha256)],
    };
    let mut output = Vec::new();
    assert!(
        DatabaseHandler::write_manifest(&mut output, &manifest, DatabaseFormat::Hashdeep).is_err()
    );
    assert!(output.is_empty());
}

#[cfg(unix)]
#[test]
fn hashdeep_rejects_names_with_line_breaks() {
    let mut output = Vec::new();
    let error = DatabaseHandler::write_hashdeep_entry(
        &mut output,
        1,
        &[sha256(b"x")],
        Path::new("evil\n1,abcd,forged"),
    )
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert!(output.is_empty());

    // A scan skips such a file and reports it instead of corrupting the file.
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("tree");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("good.txt"), b"good").unwrap();
    fs::write(root.join("bad\nname.txt"), b"bad").unwrap();
    let output = directory.path().join("db.hashdeep");
    let stats = ScanEngine::new()
        .with_format(DatabaseFormat::Hashdeep)
        .scan_directory(&root, "sha256", &output)
        .unwrap();
    assert_eq!(stats.files_processed, 1);
    assert_eq!(stats.files_failed, 1);
    let report = VerifyEngine::new().verify(&output, &root).unwrap();
    assert_eq!(report.matches, 1);
    assert!(report.failures.is_empty());
}

#[test]
fn conflicting_rows_for_one_file_are_reported() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("db.qh");
    fs::write(
        &database,
        format!(
            "{}  sha256  normal  a.txt\n{}  sha256  normal  a.txt\n{}  sha256  normal  a.txt\n",
            sha256(b"one"),
            sha256(b"two"),
            sha256(b"one"),
        ),
    )
    .unwrap();
    let read =
        DatabaseHandler::read_manifest_with_policy(&database, FailurePolicy::Continue).unwrap();
    assert_eq!(read.manifest.entries.len(), 1);
    assert_eq!(read.manifest.entries[0].digests[0].to_hex(), sha256(b"one"));
    assert_eq!(read.issues.len(), 1);
    assert_eq!(read.issues[0].line, 2);
    assert!(DatabaseHandler::read_manifest(&database).is_err());

    let checksums = directory.path().join("checks.sha256");
    fs::write(
        &checksums,
        format!("{}  a.txt\n{}  a.txt\n", sha256(b"one"), sha256(b"two")),
    )
    .unwrap();
    assert!(DatabaseHandler::read_checksum_manifest(&checksums).is_err());
}

#[test]
fn gnu_checksum_escapes_include_carriage_returns() {
    let directory = tempfile::tempdir().unwrap();
    let checksums = directory.path().join("checks.sha256");
    fs::write(&checksums, format!("\\{}  a\\rb\\\\c\\nd\n", sha256(b"x"))).unwrap();
    let manifest = DatabaseHandler::read_checksum_manifest(&checksums).unwrap();
    assert_eq!(
        manifest.entries[0].relative_path,
        PathBuf::from("a\rb\\c\nd")
    );
}

#[cfg(unix)]
#[test]
fn checksum_files_may_name_files_that_are_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let directory = tempfile::tempdir().unwrap();
    let checksums = directory.path().join("checks.sha256");
    let mut content = format!("{}  name_", sha256(b"x")).into_bytes();
    content.extend_from_slice(b"\xe9.txt\n");
    fs::write(&checksums, content).unwrap();
    let manifest = DatabaseHandler::read_checksum_manifest(&checksums).unwrap();
    assert_eq!(
        manifest.entries[0].relative_path,
        Path::new(OsStr::from_bytes(b"name_\xe9.txt"))
    );
}

// --- Compare -------------------------------------------------------------

#[test]
fn compare_uses_every_digest_of_multi_algorithm_databases() {
    let directory = tempfile::tempdir().unwrap();
    let first = directory.path().join("first.qh");
    let second = directory.path().join("second.qh");
    // Same content, rows in a different order.
    fs::write(
        &first,
        format!(
            "{}  sha256  normal  a.txt\n{}  blake3  normal  a.txt\n",
            sha256(b"a"),
            blake3(b"a")
        ),
    )
    .unwrap();
    fs::write(
        &second,
        format!(
            "{}  blake3  normal  a.txt\n{}  sha256  normal  a.txt\n",
            blake3(b"a"),
            sha256(b"a")
        ),
    )
    .unwrap();
    let report = CompareEngine::new().compare(&first, &second).unwrap();
    assert_eq!(report.unchanged_files, 1);
    assert!(report.changed_files.is_empty());
}

#[test]
fn compare_does_not_match_digests_of_different_algorithms_or_modes() {
    let directory = tempfile::tempdir().unwrap();
    let first = directory.path().join("first.qh");
    let second = directory.path().join("second.qh");
    let digest = "ab".repeat(32);
    fs::write(&first, format!("{digest}  sha256  normal  a.txt\n")).unwrap();
    fs::write(&second, format!("{digest}  blake3  normal  a.txt\n")).unwrap();
    let report = CompareEngine::new().compare(&first, &second).unwrap();
    assert_eq!(report.unchanged_files, 0);
    assert_eq!(report.changed_files.len(), 1);

    fs::write(&second, format!("{digest}  sha256  fast  a.txt\n")).unwrap();
    let report = CompareEngine::new().compare(&first, &second).unwrap();
    assert_eq!(report.changed_files.len(), 1);

    // Uppercase digests are the same digest.
    fs::write(
        &second,
        format!("{}  sha256  normal  a.txt\n", digest.to_uppercase()),
    )
    .unwrap();
    let report = CompareEngine::new().compare(&first, &second).unwrap();
    assert_eq!(report.unchanged_files, 1);
}

#[test]
fn compare_pairs_moves_deterministically() {
    let directory = tempfile::tempdir().unwrap();
    let first = directory.path().join("first.qh");
    let second = directory.path().join("second.qh");
    let digest = sha256(b"same");
    fs::write(
        &first,
        format!("{digest}  sha256  normal  b\n{digest}  sha256  normal  a\n"),
    )
    .unwrap();
    fs::write(
        &second,
        format!("{digest}  sha256  normal  d\n{digest}  sha256  normal  c\n"),
    )
    .unwrap();
    for _ in 0..20 {
        let report = CompareEngine::new().compare(&first, &second).unwrap();
        let pairs: Vec<_> = report
            .moved_files
            .iter()
            .map(|moved| (moved.from_path.clone(), moved.to_path.clone()))
            .collect();
        assert_eq!(
            pairs,
            [
                (PathBuf::from("a"), PathBuf::from("c")),
                (PathBuf::from("b"), PathBuf::from("d"))
            ]
        );
    }
}

// --- Dedup ---------------------------------------------------------------

#[cfg(unix)]
#[test]
fn hard_links_are_not_reclaimable_duplicates() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("a.bin"), vec![7_u8; 4096]).unwrap();
    fs::hard_link(root.join("a.bin"), root.join("a-link.bin")).unwrap();

    let report = quichash_core::dedup::DedupEngine::new()
        .find_duplicates(root)
        .unwrap();
    assert_eq!(report.stats.duplicate_groups, 0);
    assert_eq!(report.stats.wasted_space, 0);

    fs::write(root.join("copy.bin"), vec![7_u8; 4096]).unwrap();
    let report = quichash_core::dedup::DedupEngine::new()
        .find_duplicates(root)
        .unwrap();
    assert_eq!(report.stats.duplicate_groups, 1);
    assert_eq!(report.duplicate_groups[0].count, 3);
    assert_eq!(report.stats.wasted_space, 4096);
}

#[test]
fn dedup_rejects_a_file_as_root() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("file.txt");
    fs::write(&file, b"file").unwrap();
    assert!(
        quichash_core::dedup::DedupEngine::new()
            .find_duplicates(&file)
            .is_err()
    );
}

// --- Rendering -----------------------------------------------------------

#[cfg(all(unix, feature = "reporting"))]
#[test]
fn json_reports_serialize_paths_that_are_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let result = quichash_core::HashResult {
        algorithm: "sha256".to_owned(),
        hash: sha256(b"x"),
        file_path: PathBuf::from(OsStr::from_bytes(b"name_\xe9.txt")),
    };
    let json = serde_json::to_string(&result).unwrap();
    assert!(json.contains(r#""file_path":"name_\\xe9.txt""#), "{json}");
}

#[cfg(unix)]
#[test]
fn resolve_path_does_not_swap_in_a_different_unix_file() {
    let directory = tempfile::tempdir().unwrap();
    fs::create_dir_all(directory.path().join("dir/a")).unwrap();
    fs::write(directory.path().join("dir/a/b"), b"other").unwrap();
    // `dir/a\b` is a different (missing) file on Unix.
    let resolved = quichash_core::path_utils::resolve_path(Path::new("dir/a\\b"), directory.path());
    assert_eq!(resolved, directory.path().join("dir/a\\b"));
}
