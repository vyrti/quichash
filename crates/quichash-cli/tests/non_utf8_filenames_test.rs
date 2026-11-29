//! End-to-end check for <https://github.com/vyrti/quichash/issues/15>.
//!
//! Needs a filesystem that accepts file names that are not valid UTF-8, such
//! as ext4 on Linux. Where creating such a file fails (APFS on macOS, for
//! example), the test returns early.
#![cfg(unix)]

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::tempdir;

fn quichash_bin() -> &'static str {
    env!("CARGO_BIN_EXE_quichash")
}

fn run(arguments: &[&OsStr], directory: &Path) -> Output {
    let output = Command::new(quichash_bin())
        .args(arguments)
        .current_dir(directory)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "status: {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
    }
}

#[test]
fn compare_and_verify_keep_non_utf8_names_apart() {
    let temporary = tempdir().unwrap();
    let root = temporary.path();
    let first = OsStr::from_bytes(b"name_\xe9.txt");
    let second = OsStr::from_bytes(b"name_\xe8.txt");

    let old = root.join("old");
    fs::create_dir(&old).unwrap();
    if let Err(error) = fs::write(old.join(first), b"one") {
        eprintln!("skipping: filesystem rejects non-UTF-8 file names: {error}");
        return;
    }
    fs::write(old.join(second), b"two").unwrap();
    let new = root.join("new");
    copy_tree(&old, &new);
    fs::remove_file(new.join(second)).unwrap();

    for (format, extension) in [("quichash", "qh"), ("hashdeep", "hashdeep")] {
        for (name, directory) in [("old", &old), ("new", &new)] {
            run(
                &[
                    "scan".as_ref(),
                    "--format".as_ref(),
                    format.as_ref(),
                    "-b".as_ref(),
                    root.join(name).as_os_str(),
                    "-d".as_ref(),
                    directory.as_os_str(),
                ],
                root,
            );
        }
        let old_db = root.join(format!("old.{extension}"));
        let new_db = root.join(format!("new.{extension}"));

        let compare = run(
            &[
                "compare".as_ref(),
                old_db.as_os_str(),
                new_db.as_os_str(),
                "--format".as_ref(),
                "json".as_ref(),
            ],
            root,
        );
        let report: Value = serde_json::from_slice(&compare.stdout).unwrap();
        assert_eq!(
            report["summary"]["unchanged_count"], 1,
            "{format}: {report}"
        );
        assert_eq!(report["summary"]["changed_count"], 0, "{format}: {report}");
        assert_eq!(report["summary"]["added_count"], 0, "{format}: {report}");
        assert_eq!(
            report["removed_files"],
            serde_json::json!(["name_\\xe8.txt"]),
            "{format}: {report}"
        );

        let verify = run(
            &[
                "verify".as_ref(),
                "-b".as_ref(),
                old_db.as_os_str(),
                "-d".as_ref(),
                old.as_os_str(),
            ],
            root,
        );
        let stdout = String::from_utf8_lossy(&verify.stdout);
        assert!(
            stdout.contains("Matches:        2")
                && stdout.contains("Missing files:  0")
                && stdout.contains("New files:      0"),
            "{format}:\n{stdout}"
        );
    }
}
