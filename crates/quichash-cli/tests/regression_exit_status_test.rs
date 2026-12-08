//! Exit statuses, output-stream failures, and output-file safety of the CLI.

use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

fn quichash() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quichash"))
}

fn verify_status(database: &Path, directory: &Path, extra: &[&str]) -> Option<i32> {
    quichash()
        .arg("verify")
        .arg("-b")
        .arg(database)
        .arg("-d")
        .arg(directory)
        .args(extra)
        .output()
        .unwrap()
        .status
        .code()
}

#[test]
fn verify_exit_status_reflects_findings() {
    let temporary = tempfile::tempdir().unwrap();
    let tree = temporary.path().join("tree");
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join("a.txt"), b"a").unwrap();
    let database = temporary.path().join("db.qh");
    let status = quichash()
        .args(["scan", "-d"])
        .arg(&tree)
        .arg("-b")
        .arg(&database)
        .status()
        .unwrap();
    assert!(status.success());

    for mode in [&[][..], &["--hdd"][..], &["--json"][..]] {
        assert_eq!(verify_status(&database, &tree, mode), Some(0), "{mode:?}");
    }

    // A changed file.
    fs::write(tree.join("a.txt"), b"changed").unwrap();
    assert_eq!(verify_status(&database, &tree, &[]), Some(1));
    assert_eq!(verify_status(&database, &tree, &["--json"]), Some(1));
    fs::write(tree.join("a.txt"), b"a").unwrap();

    // A new file.
    fs::write(tree.join("b.txt"), b"b").unwrap();
    assert_eq!(verify_status(&database, &tree, &["--hdd"]), Some(1));
    fs::remove_file(tree.join("b.txt")).unwrap();

    // A missing file.
    fs::remove_file(tree.join("a.txt")).unwrap();
    assert_eq!(verify_status(&database, &tree, &[]), Some(1));

    // A malformed database.
    fs::write(&database, "not a database\n").unwrap();
    assert_eq!(verify_status(&database, &tree, &[]), Some(1));
}

#[cfg(unix)]
#[test]
fn scan_and_verify_fail_when_files_cannot_be_read() {
    use std::os::unix::fs::PermissionsExt;

    let temporary = tempfile::tempdir().unwrap();
    let tree = temporary.path().join("tree");
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join("a.txt"), b"a").unwrap();
    let secret = tree.join("secret.txt");
    fs::write(&secret, b"secret").unwrap();
    let database = temporary.path().join("db.qh");
    let status = quichash()
        .args(["scan", "-d"])
        .arg(&tree)
        .arg("-b")
        .arg(&database)
        .status()
        .unwrap();
    assert!(status.success());

    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&secret).is_ok() {
        // Running with privileges that ignore permissions.
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o644)).unwrap();
        return;
    }
    assert_eq!(verify_status(&database, &tree, &[]), Some(1));
    assert_eq!(verify_status(&database, &tree, &["--hdd"]), Some(1));

    let output = quichash()
        .args(["scan", "-d"])
        .arg(&tree)
        .arg("-b")
        .arg(temporary.path().join("second"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("secret.txt"), "{stderr}");
    assert!(temporary.path().join("second.qh").exists());
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o644)).unwrap();
}

#[test]
fn closing_the_output_pipe_ends_quietly() {
    let temporary = tempfile::tempdir().unwrap();
    // Enough output to fill any pipe buffer.
    for index in 0..4000 {
        fs::write(temporary.path().join(format!("{index:05}.txt")), b"x").unwrap();
    }
    let pattern = temporary.path().join("*.txt");
    let mut child = quichash()
        .arg(pattern)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut first = [0_u8; 16];
    stdout.read_exact(&mut first).unwrap();
    drop(stdout);
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

#[test]
fn reports_refuse_to_overwrite_their_inputs() {
    let temporary = tempfile::tempdir().unwrap();
    let file = temporary.path().join("data.txt");
    fs::write(&file, b"precious").unwrap();
    let output = quichash().arg(&file).arg("-b").arg(&file).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(fs::read(&file).unwrap(), b"precious");

    let database = temporary.path().join("db.qh");
    fs::write(
        &database,
        format!("{}  sha256  normal  data.txt\n", "ab".repeat(32)),
    )
    .unwrap();
    let before = fs::read(&database).unwrap();
    let output = quichash()
        .arg("compare")
        .arg(&database)
        .arg(&database)
        .arg("-b")
        .arg(&database)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let output = quichash()
        .args(["analyze", "-d"])
        .arg(&database)
        .arg("-b")
        .arg(&database)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(fs::read(&database).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn hash_output_escapes_names_that_would_break_lines() {
    let temporary = tempfile::tempdir().unwrap();
    let file = temporary.path().join("two\nlines.txt");
    fs::write(&file, b"x").unwrap();
    let output = quichash()
        .arg(&file)
        .args(["-a", "sha256"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    assert!(stdout.starts_with('\\'), "{stdout}");
    assert!(stdout.contains("two\\nlines.txt"), "{stdout}");

    // The escaped line is a valid checksum file for verification.
    let checksums = temporary.path().join("checks.sha256");
    let name = file
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .replace('\n', "\\n");
    let digest = stdout[1..65].to_owned();
    fs::write(&checksums, format!("\\{digest}  {name}\n")).unwrap();
    let tree = temporary.path();
    let output = quichash()
        .arg("verify")
        .arg("-b")
        .arg(&checksums)
        .arg("-d")
        .arg(tree)
        .arg("--json")
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("\"matches\": 1"), "{stdout}");
}

#[test]
fn hash_output_keeps_the_order_of_the_files() {
    let temporary = tempfile::tempdir().unwrap();
    for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        fs::write(temporary.path().join(name), name).unwrap();
    }
    let output = quichash()
        .arg(temporary.path().join("*.txt"))
        .args(["-a", "sha256", "-a", "blake3"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let names: Vec<_> = stdout
        .lines()
        .filter(|line| line.ends_with(".txt:"))
        .map(|line| {
            Path::new(line.trim_end_matches(':'))
                .file_name()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(names, ["a.txt", "b.txt", "c.txt", "d.txt"]);
}
