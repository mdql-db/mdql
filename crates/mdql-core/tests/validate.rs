//! Validation of single files, tables, and databases against the
//! `examples/control-plane` database.

use std::path::{Path, PathBuf};

use mdql_core::api::{Database, Table};
use mdql_core::errors::ValidationErrorKind;

fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples")
}

fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let to = dst.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), &to).unwrap();
        }
    }
}

/// Fresh copy of the control-plane example in a unique temp dir.
fn control_plane(name: &str) -> PathBuf {
    let dst = std::env::temp_dir().join(format!("mdql-validate-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dst);
    copy_dir(&examples().join("control-plane"), &dst);
    dst
}

fn set_line(file: &Path, prefix: &str, replacement: &str) {
    let text = std::fs::read_to_string(file).unwrap();
    let out: Vec<String> = text
        .lines()
        .map(|l| if l.starts_with(prefix) { replacement.to_string() } else { l.to_string() })
        .collect();
    std::fs::write(file, out.join("\n") + "\n").unwrap();
}

#[test]
fn control_plane_example_is_valid() {
    let db = Database::new(examples().join("control-plane")).unwrap();
    let report = db.validate_report().unwrap();
    assert!(report.is_valid(), "{:?}", report.errors());
    let counts: Vec<_> = report.tables.iter().map(|t| (t.table.as_str(), t.files, t.valid)).collect();
    assert_eq!(counts, vec![("decisions", 4, 4), ("minutes", 2, 2), ("work_items", 4, 4)]);
}

#[test]
fn report_counts_files_on_disk_not_valid_rows() {
    let dir = control_plane("counts");
    set_line(&dir.join("decisions/0002-reject-a-nightly-full-reindex.md"), "status:", "status: BOGUS");
    let report = Database::new(&dir).unwrap().validate_report().unwrap();
    let decisions = report.tables.iter().find(|t| t.table == "decisions").unwrap();
    assert_eq!((decisions.files, decisions.valid, decisions.invalid()), (4, 3, 1));
    assert_eq!(decisions.errors.len(), 1);
    assert_eq!(decisions.errors[0].file_path, "decisions/0002-reject-a-nightly-full-reindex.md");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn single_file_schema_error() {
    let dir = control_plane("file-schema");
    set_line(&dir.join("decisions/0001-keep-the-control-plane-in-mdql.md"), "status:", "status: MAYBE");
    let table = Table::new(dir.join("decisions")).unwrap();
    let errors = table.validate_file("0001-keep-the-control-plane-in-mdql.md").unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].field.as_deref(), Some("status"));
    // Other files are untouched by a single-file check.
    assert!(table.validate_file("0002-reject-a-nightly-full-reindex.md").unwrap().is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn single_file_in_database_checks_its_foreign_keys() {
    let dir = control_plane("file-fk");
    set_line(
        &dir.join("work_items/0004-replay-after-outage.md"),
        "depends_on:",
        "depends_on: [\"0099-missing.md\"]",
    );
    let db = Database::new(&dir).unwrap();
    let errors = db.validate_file("work_items", "0004-replay-after-outage.md").unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].error_type, ValidationErrorKind::FkViolation);
    assert_eq!(errors[0].file_path, "work_items/0004-replay-after-outage.md");
    // The FK error belongs to that file only.
    assert!(db.validate_file("work_items", "0002-webhook-receiver.md").unwrap().is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn single_file_parse_error_is_a_validation_error() {
    let dir = control_plane("file-parse");
    std::fs::write(dir.join("minutes/20261209-broken.md"), "---\ntitle: [unclosed\n---\n").unwrap();
    let table = Table::new(dir.join("minutes")).unwrap();
    let errors = table.validate_file("20261209-broken").unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].error_type, ValidationErrorKind::ParseError);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn single_file_missing_or_schema_is_an_error() {
    let table = Table::new(examples().join("control-plane/decisions")).unwrap();
    assert!(table.validate_file("nope.md").is_err());
    assert!(table.validate_file("_mdql.md").is_err());
}

#[test]
fn nested_database_is_not_read_as_a_table() {
    let db = Database::new(examples()).unwrap();
    assert_eq!(db.table_names(), vec!["backtests".to_string(), "strategies".to_string()]);
}
