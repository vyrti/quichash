use quichash_core::compare::CompareEngine;
use std::fs;
use std::path::{Path, PathBuf};

#[test]
fn test_compare_identical_databases() {
    // Create two identical databases
    let db1_path = "test_compare_identical_db1.txt";
    let db2_path = "test_compare_identical_db2.txt";

    let content = "af316ecb91a8ee7ae99210702b2d4758f30cdde3bf61e3d8e787d74681f90a6e  sha256  normal  file1.txt\n\
                   e7bf382f6e5915b3f88619b866223ebf1d51c4c5321cccde2e9ff700a3259086  sha256  normal  file2.txt\n\
                   42caa4abb7b60f8f914e5bfb8e6511d7d9bd9817de719b74251755d97fe97bf1  sha256  normal  file3.txt\n";

    fs::write(db1_path, content).unwrap();
    fs::write(db2_path, content).unwrap();

    let engine = CompareEngine::new();
    let report = engine
        .compare(Path::new(db1_path), Path::new(db2_path))
        .unwrap();

    assert_eq!(report.db1_total_files, 3);
    assert_eq!(report.db2_total_files, 3);
    assert_eq!(report.unchanged_files, 3);
    assert_eq!(report.changed_files.len(), 0);
    assert_eq!(report.removed_files.len(), 0);
    assert_eq!(report.added_files.len(), 0);
    assert_eq!(report.duplicates_db1.len(), 0);
    assert_eq!(report.duplicates_db2.len(), 0);

    fs::remove_file(db1_path).unwrap();
    fs::remove_file(db2_path).unwrap();
}

#[test]
fn test_compare_with_changed_files() {
    let db1_path = "test_compare_changed_db1.txt";
    let db2_path = "test_compare_changed_db2.txt";

    let content1 = "af316ecb91a8ee7ae99210702b2d4758f30cdde3bf61e3d8e787d74681f90a6e  sha256  normal  file1.txt\n\
                    e7bf382f6e5915b3f88619b866223ebf1d51c4c5321cccde2e9ff700a3259086  sha256  normal  file2.txt\n\
                    42caa4abb7b60f8f914e5bfb8e6511d7d9bd9817de719b74251755d97fe97bf1  sha256  normal  file3.txt\n";

    let content2 = "af316ecb91a8ee7ae99210702b2d4758f30cdde3bf61e3d8e787d74681f90a6e  sha256  normal  file1.txt\n\
                    c2e6f89898f298c92ca392a5f6b730043e90fed2475ed763dbaa59ce2fd35c13  sha256  normal  file2.txt\n\
                    42caa4abb7b60f8f914e5bfb8e6511d7d9bd9817de719b74251755d97fe97bf1  sha256  normal  file3.txt\n";

    fs::write(db1_path, content1).unwrap();
    fs::write(db2_path, content2).unwrap();

    let engine = CompareEngine::new();
    let report = engine
        .compare(Path::new(db1_path), Path::new(db2_path))
        .unwrap();

    assert_eq!(report.db1_total_files, 3);
    assert_eq!(report.db2_total_files, 3);
    assert_eq!(report.unchanged_files, 2);
    assert_eq!(report.changed_files.len(), 1);
    assert_eq!(report.removed_files.len(), 0);
    assert_eq!(report.added_files.len(), 0);

    let changed = &report.changed_files[0];
    assert_eq!(changed.path, PathBuf::from("file2.txt"));
    assert_eq!(
        changed.hash_db1,
        "e7bf382f6e5915b3f88619b866223ebf1d51c4c5321cccde2e9ff700a3259086"
    );
    assert_eq!(
        changed.hash_db2,
        "c2e6f89898f298c92ca392a5f6b730043e90fed2475ed763dbaa59ce2fd35c13"
    );

    fs::remove_file(db1_path).unwrap();
    fs::remove_file(db2_path).unwrap();
}

#[test]
fn test_compare_with_removed_files() {
    let db1_path = "test_compare_removed_db1.txt";
    let db2_path = "test_compare_removed_db2.txt";

    let content1 = "af316ecb91a8ee7ae99210702b2d4758f30cdde3bf61e3d8e787d74681f90a6e  sha256  normal  file1.txt\n\
                    e7bf382f6e5915b3f88619b866223ebf1d51c4c5321cccde2e9ff700a3259086  sha256  normal  file2.txt\n\
                    42caa4abb7b60f8f914e5bfb8e6511d7d9bd9817de719b74251755d97fe97bf1  sha256  normal  file3.txt\n";

    let content2 = "af316ecb91a8ee7ae99210702b2d4758f30cdde3bf61e3d8e787d74681f90a6e  sha256  normal  file1.txt\n\
                    42caa4abb7b60f8f914e5bfb8e6511d7d9bd9817de719b74251755d97fe97bf1  sha256  normal  file3.txt\n";

    fs::write(db1_path, content1).unwrap();
    fs::write(db2_path, content2).unwrap();

    let engine = CompareEngine::new();
    let report = engine
        .compare(Path::new(db1_path), Path::new(db2_path))
        .unwrap();

    assert_eq!(report.db1_total_files, 3);
    assert_eq!(report.db2_total_files, 2);
    assert_eq!(report.unchanged_files, 2);
    assert_eq!(report.changed_files.len(), 0);
    assert_eq!(report.removed_files.len(), 1);
    assert_eq!(report.added_files.len(), 0);

    assert_eq!(report.removed_files[0], PathBuf::from("file2.txt"));

    fs::remove_file(db1_path).unwrap();
    fs::remove_file(db2_path).unwrap();
}

#[test]
fn test_compare_with_added_files() {
    let db1_path = "test_compare_added_db1.txt";
    let db2_path = "test_compare_added_db2.txt";

    let content1 = "af316ecb91a8ee7ae99210702b2d4758f30cdde3bf61e3d8e787d74681f90a6e  sha256  normal  file1.txt\n\
                    e7bf382f6e5915b3f88619b866223ebf1d51c4c5321cccde2e9ff700a3259086  sha256  normal  file2.txt\n";

    let content2 = "af316ecb91a8ee7ae99210702b2d4758f30cdde3bf61e3d8e787d74681f90a6e  sha256  normal  file1.txt\n\
                    e7bf382f6e5915b3f88619b866223ebf1d51c4c5321cccde2e9ff700a3259086  sha256  normal  file2.txt\n\
                    42caa4abb7b60f8f914e5bfb8e6511d7d9bd9817de719b74251755d97fe97bf1  sha256  normal  file3.txt\n";

    fs::write(db1_path, content1).unwrap();
    fs::write(db2_path, content2).unwrap();

    let engine = CompareEngine::new();
    let report = engine
        .compare(Path::new(db1_path), Path::new(db2_path))
        .unwrap();

    assert_eq!(report.db1_total_files, 2);
    assert_eq!(report.db2_total_files, 3);
    assert_eq!(report.unchanged_files, 2);
    assert_eq!(report.changed_files.len(), 0);
    assert_eq!(report.removed_files.len(), 0);
    assert_eq!(report.added_files.len(), 1);

    assert_eq!(report.added_files[0], PathBuf::from("file3.txt"));

    fs::remove_file(db1_path).unwrap();
    fs::remove_file(db2_path).unwrap();
}

#[test]
fn test_compare_with_duplicates() {
    let db1_path = "test_compare_duplicates_db1.txt";
    let db2_path = "test_compare_duplicates_db2.txt";

    // DB1 has duplicates: file1 and file2 have the same hash
    let content1 = "48bfd0f6fd6e3f8206bca4678e072061be0489bdda170aec1da129f3de1e3ec1  sha256  normal  file1.txt\n\
                    48bfd0f6fd6e3f8206bca4678e072061be0489bdda170aec1da129f3de1e3ec1  sha256  normal  file2.txt\n\
                    42caa4abb7b60f8f914e5bfb8e6511d7d9bd9817de719b74251755d97fe97bf1  sha256  normal  file3.txt\n";

    // DB2 has different duplicates: file3 and file4 have the same hash
    let content2 = "af316ecb91a8ee7ae99210702b2d4758f30cdde3bf61e3d8e787d74681f90a6e  sha256  normal  file1.txt\n\
                    e7bf382f6e5915b3f88619b866223ebf1d51c4c5321cccde2e9ff700a3259086  sha256  normal  file2.txt\n\
                    3f8df690bf6b8e9f324fa1cf7cf2c8d7ac7946e733d180d4402f44a06d6db6db  sha256  normal  file3.txt\n\
                    3f8df690bf6b8e9f324fa1cf7cf2c8d7ac7946e733d180d4402f44a06d6db6db  sha256  normal  file4.txt\n";

    fs::write(db1_path, content1).unwrap();
    fs::write(db2_path, content2).unwrap();

    let engine = CompareEngine::new();
    let report = engine
        .compare(Path::new(db1_path), Path::new(db2_path))
        .unwrap();

    assert_eq!(report.db1_total_files, 3);
    assert_eq!(report.db2_total_files, 4);
    assert_eq!(report.duplicates_db1.len(), 1);
    assert_eq!(report.duplicates_db2.len(), 1);

    // Check DB1 duplicates
    let dup1 = &report.duplicates_db1[0];
    assert_eq!(
        dup1.hash,
        "48bfd0f6fd6e3f8206bca4678e072061be0489bdda170aec1da129f3de1e3ec1"
    );
    assert_eq!(dup1.count, 2);
    assert_eq!(dup1.paths.len(), 2);

    // Check DB2 duplicates
    let dup2 = &report.duplicates_db2[0];
    assert_eq!(
        dup2.hash,
        "3f8df690bf6b8e9f324fa1cf7cf2c8d7ac7946e733d180d4402f44a06d6db6db"
    );
    assert_eq!(dup2.count, 2);
    assert_eq!(dup2.paths.len(), 2);

    fs::remove_file(db1_path).unwrap();
    fs::remove_file(db2_path).unwrap();
}
