//! File names that are not valid UTF-8 must survive a database round trip.
//!
//! Regression tests for <https://github.com/vyrti/quichash/issues/15>: such
//! names used to be written with U+FFFD, so two of them could collide.
#![cfg(unix)]

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use quichash_core::compare::CompareEngine;
use quichash_core::database::{DatabaseFormat, DatabaseHandler};
use quichash_core::path_utils::display_path;
use quichash_core::{Algorithm, HashMode, Manifest, ManifestEntry, hash_bytes};
use tempfile::tempdir;

fn path(bytes: &[u8]) -> PathBuf {
    PathBuf::from(OsStr::from_bytes(bytes))
}

fn entry(name: &[u8], contents: &[u8]) -> ManifestEntry {
    ManifestEntry {
        relative_path: path(name),
        size: contents.len() as u64,
        mode: HashMode::Full,
        digests: hash_bytes(contents, &[Algorithm::Blake3]).unwrap(),
    }
}

/// The two names from the issue, which differ only in one invalid byte.
fn colliding_manifest() -> Manifest {
    let mut manifest = Manifest {
        entries: vec![
            entry(b"name_\xe9.txt", b"one"),
            entry(b"name_\xe8.txt", b"two"),
        ],
    };
    manifest.canonicalize();
    manifest
}

/// Paths and digests, ignoring sizes, which QuicHash rows do not store.
fn contents(manifest: &Manifest) -> Vec<(PathBuf, Vec<String>)> {
    let mut contents: Vec<_> = manifest
        .entries
        .iter()
        .map(|entry| {
            let digests = entry.digests.iter().map(|digest| digest.to_hex()).collect();
            (entry.relative_path.clone(), digests)
        })
        .collect();
    contents.sort();
    contents
}

fn sorted_paths(manifest: &Manifest) -> Vec<PathBuf> {
    let mut paths: Vec<_> = manifest
        .entries
        .iter()
        .map(|entry| entry.relative_path.clone())
        .collect();
    paths.sort();
    paths
}

#[test]
fn quichash_rows_escape_non_utf8_names() {
    let mut output = Vec::new();
    DatabaseHandler::write_manifest(&mut output, &colliding_manifest(), DatabaseFormat::Quichash)
        .unwrap();
    let text = String::from_utf8(output).expect("QuicHash output stays valid UTF-8");
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].starts_with('\\') && lines[0].ends_with("  name_\\xe8.txt"));
    assert!(lines[1].starts_with('\\') && lines[1].ends_with("  name_\\xe9.txt"));
}

#[test]
fn unicode_names_keep_the_existing_row_format() {
    let manifest = Manifest {
        entries: vec![entry("dir\\naïve  name.txt".as_bytes(), b"one")],
    };
    let mut output = Vec::new();
    DatabaseHandler::write_manifest(&mut output, &manifest, DatabaseFormat::Quichash).unwrap();
    let text = String::from_utf8(output).unwrap();
    assert!(!text.starts_with('\\'));
    assert!(text.ends_with("  blake3  normal  dir\\naïve  name.txt\n"));
}

#[test]
fn every_database_format_round_trips_non_utf8_names() {
    let temporary = tempdir().unwrap();
    let manifest = colliding_manifest();
    let expected = sorted_paths(&manifest);
    for (format, compressed) in [
        (DatabaseFormat::Quichash, false),
        (DatabaseFormat::Quichash, true),
        (DatabaseFormat::Hashdeep, false),
    ] {
        let written = DatabaseHandler::write_manifest_file(
            &temporary.path().join("db"),
            &manifest,
            format,
            compressed,
        )
        .unwrap();

        let read = DatabaseHandler::read_manifest(&written).unwrap();
        assert_eq!(sorted_paths(&read), expected, "{}", written.display());
        assert_eq!(
            contents(&read),
            contents(&manifest),
            "{}",
            written.display()
        );

        let mut legacy: Vec<_> = DatabaseHandler::read_database(&written)
            .unwrap()
            .into_keys()
            .collect();
        legacy.sort();
        assert_eq!(legacy, expected, "{}", written.display());
    }
}

#[test]
fn hashdeep_rows_store_raw_name_bytes() {
    let temporary = tempdir().unwrap();
    let written = DatabaseHandler::write_manifest_file(
        &temporary.path().join("db"),
        &colliding_manifest(),
        DatabaseFormat::Hashdeep,
        false,
    )
    .unwrap();
    let bytes = fs::read(written).unwrap();
    for name in [&b",name_\xe9.txt\n"[..], b",name_\xe8.txt\n"] {
        assert!(
            bytes.windows(name.len()).any(|window| window == name),
            "missing raw name {:?}",
            name.escape_ascii().to_string()
        );
    }
}

#[test]
fn names_with_line_breaks_round_trip() {
    let temporary = tempdir().unwrap();
    let manifest = Manifest {
        entries: vec![entry(b"first\nsecond\r.txt", b"one")],
    };
    let written = DatabaseHandler::write_manifest_file(
        &temporary.path().join("db"),
        &manifest,
        DatabaseFormat::Quichash,
        false,
    )
    .unwrap();
    assert_eq!(fs::read_to_string(&written).unwrap().lines().count(), 1);
    let read = DatabaseHandler::read_manifest(&written).unwrap();
    assert_eq!(contents(&read), contents(&manifest));
}

#[test]
fn malformed_escaped_rows_are_reported() {
    let temporary = tempdir().unwrap();
    let database = temporary.path().join("bad.qh");
    let digest = "0".repeat(64);
    fs::write(&database, format!("\\{digest}  blake3  normal  bad\\q\n")).unwrap();
    let error = DatabaseHandler::read_manifest(&database).unwrap_err();
    assert!(
        error.to_string().contains("unsupported path escape"),
        "{error}"
    );
}

#[test]
fn compare_reports_the_deleted_non_utf8_name() {
    let temporary = tempdir().unwrap();
    let old = colliding_manifest();
    let mut new = old.clone();
    new.entries
        .retain(|entry| entry.relative_path != path(b"name_\xe8.txt"));

    for (format, extension) in [
        (DatabaseFormat::Quichash, "qh"),
        (DatabaseFormat::Hashdeep, "hashdeep"),
    ] {
        let old_db = DatabaseHandler::write_manifest_file(
            &temporary.path().join(format!("old.{extension}")),
            &old,
            format,
            false,
        )
        .unwrap();
        let new_db = DatabaseHandler::write_manifest_file(
            &temporary.path().join(format!("new.{extension}")),
            &new,
            format,
            false,
        )
        .unwrap();

        let report = CompareEngine::new().compare(&old_db, &new_db).unwrap();
        assert_eq!(report.unchanged_files, 1, "{extension}");
        assert!(report.changed_files.is_empty(), "{extension}");
        assert!(report.added_files.is_empty(), "{extension}");
        assert_eq!(
            report.removed_files,
            vec![path(b"name_\xe8.txt")],
            "{extension}"
        );
        assert!(
            report.to_plain_text().contains("name_\\xe8.txt"),
            "{extension}"
        );
    }
}

#[test]
fn display_path_keeps_names_distinguishable() {
    assert_eq!(display_path(&path(b"name_\xe9.txt")), "name_\\xe9.txt");
    assert_eq!(display_path(Path::new("naïve.txt")), "naïve.txt");
}
