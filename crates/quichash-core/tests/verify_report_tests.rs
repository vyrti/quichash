use quichash_core::verify::{Mismatch, VerifyFailure, VerifyReport};
use std::path::PathBuf;

#[test]
fn test_verify_report_display_all_good() {
    let report = VerifyReport {
        matches: 5,
        mismatches: Vec::new(),
        missing_files: Vec::new(),
        new_files: Vec::new(),
        failures: Vec::new(),
    };
    assert!(!report.has_issues());
    report.display();
}

#[test]
fn test_verify_report_display_with_all_issues() {
    let report = VerifyReport {
        matches: 2,
        mismatches: vec![Mismatch {
            path: PathBuf::from("a.txt"),
            expected: "aaa".to_string(),
            actual: "bbb".to_string(),
        }],
        missing_files: vec![PathBuf::from("deleted.txt")],
        new_files: vec![PathBuf::from("added.txt")],
        failures: vec![VerifyFailure {
            path: Some(PathBuf::from("unreadable.txt")),
            message: "Permission denied".to_string(),
        }],
    };
    assert!(report.has_issues());
    report.display();
}

#[test]
fn test_verify_report_failures_alone_are_issues() {
    let report = VerifyReport {
        matches: 3,
        mismatches: Vec::new(),
        missing_files: Vec::new(),
        new_files: Vec::new(),
        failures: vec![VerifyFailure {
            path: None,
            message: "directory could not be read".to_string(),
        }],
    };
    assert!(report.has_issues());
}
