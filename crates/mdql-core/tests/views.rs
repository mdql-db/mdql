//! Views, CTEs and `SELECT *` must answer the same as the direct query.

use std::fs;
use std::path::Path;

use mdql_core::executor::{self, QueryResult};

fn write(path: &Path, content: &str) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    fs::write(path, content).unwrap();
}

/// strategies(title, score) with scores 10/20/30, plus backtests referencing them.
fn fixture(root: &Path) {
    write(
        &root.join("_mdql.md"),
        "---\ntype: database\nname: v\n---\n\n# v\n",
    );
    write(
        &root.join("strategies/_mdql.md"),
        "---\ntype: schema\ntable: strategies\nprimary_key: path\n\nfrontmatter:\n  title:\n    type: string\n    required: true\n  score:\n    type: int\n    required: true\n\nh1:\n  required: false\n---\n\n# strategies\n",
    );
    write(
        &root.join("backtests/_mdql.md"),
        "---\ntype: schema\ntable: backtests\nprimary_key: path\n\nfrontmatter:\n  title:\n    type: string\n    required: true\n  strategy:\n    type: string\n    required: true\n\nh1:\n  required: false\n---\n\n# backtests\n",
    );
    for i in 1..=3 {
        write(
            &root.join(format!("strategies/s{i}.md")),
            &format!("---\ntitle: \"s{i}\"\nscore: {}\n---\n", i * 10),
        );
        write(
            &root.join(format!("backtests/b{i}.md")),
            &format!("---\ntitle: \"b{i}\"\nstrategy: \"s{i}.md\"\n---\n"),
        );
    }
}

fn rows(path: &Path, sql: &str) -> (Vec<mdql_core::model::Row>, Vec<String>) {
    match executor::execute(path, sql).unwrap().0 {
        QueryResult::Rows { rows, columns } => (rows, columns),
        QueryResult::Message(m) => panic!("expected rows, got: {m}"),
    }
}

fn titles(path: &Path, sql: &str) -> Vec<String> {
    let (rows, _) = rows(path, sql);
    let mut t: Vec<String> = rows
        .iter()
        .filter_map(|r| r.get("title").and_then(|v| v.as_str()).map(String::from))
        .collect();
    t.sort();
    t
}

const SCALAR: &str = "SELECT title, score FROM strategies WHERE score = (SELECT MAX(score) FROM strategies)";
const IN_LIST: &str =
    "SELECT title, score FROM strategies WHERE score IN (SELECT score FROM strategies WHERE score > 15)";

#[test]
fn a_view_resolves_the_same_subquery_as_a_direct_query() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();

    for (name, sql, expected) in [
        ("best", SCALAR, vec!["s3".to_string()]),
        ("mid", IN_LIST, vec!["s2".to_string(), "s3".to_string()]),
    ] {
        assert_eq!(titles(db, sql), expected, "direct query changed: {sql}");

        executor::execute(db, &format!("CREATE VIEW {name} AS {sql}")).unwrap();
        assert_eq!(
            titles(db, &format!("SELECT * FROM {name}")),
            expected,
            "view '{name}' did not match the direct query"
        );
    }
}

#[test]
fn a_cte_resolves_the_same_subquery_as_a_direct_query() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();

    assert_eq!(
        titles(db, &format!("WITH b AS ({SCALAR}) SELECT * FROM b")),
        vec!["s3".to_string()]
    );
    assert_eq!(
        titles(db, &format!("WITH b AS ({IN_LIST}) SELECT * FROM b")),
        vec!["s2".to_string(), "s3".to_string()]
    );
}

#[test]
fn a_subquery_inside_a_subquery_resolves() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    assert_eq!(
        titles(
            tmp.path(),
            "SELECT title FROM strategies WHERE score = (SELECT MAX(score) FROM strategies \
             WHERE score IN (SELECT score FROM strategies WHERE score < 25))"
        ),
        vec!["s2".to_string()]
    );
}

#[test]
fn a_view_over_a_join_still_works() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();
    executor::execute(
        db,
        "CREATE VIEW joined AS SELECT s.title, b.title AS bt FROM strategies s \
         JOIN backtests b ON b.strategy = s.path",
    )
    .unwrap();
    let (rows, _) = rows(db, "SELECT * FROM joined");
    assert_eq!(rows.len(), 3);
}

#[test]
fn select_star_is_in_schema_order_and_does_not_vary() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();

    let (_, columns) = rows(db, "SELECT * FROM strategies");
    assert_eq!(columns, vec!["path", "title", "score"]);

    // A HashMap is seeded per map, so a per-row read of the keys used to give a
    // different order each time. Same process, many maps: all must agree.
    for _ in 0..25 {
        let (_, again) = rows(db, "SELECT * FROM strategies");
        assert_eq!(again, columns);
    }
}

#[test]
fn select_star_on_a_view_keeps_the_views_column_order() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();
    executor::execute(db, "CREATE VIEW ordered AS SELECT title, score FROM strategies").unwrap();

    let (_, columns) = rows(db, "SELECT * FROM ordered");
    assert_eq!(columns, vec!["title", "score"]);
    for _ in 0..25 {
        let (_, again) = rows(db, "SELECT * FROM ordered");
        assert_eq!(again, columns);
    }
}

#[test]
fn select_star_over_a_join_does_not_vary() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();
    let sql = "SELECT * FROM strategies s JOIN backtests b ON b.strategy = s.path";
    let (_, columns) = rows(db, sql);
    for _ in 0..25 {
        let (_, again) = rows(db, sql);
        assert_eq!(again, columns);
    }
}

/// Write view definitions into the database `_mdql.md` in the given order.
fn set_views(root: &Path, views: &[(&str, &str)]) {
    let mut fm = String::from("---\ntype: database\nname: v\nviews:\n");
    for (name, query) in views {
        fm.push_str(&format!("- name: {name}\n  query: {query}\n"));
    }
    fm.push_str("---\n\n# v\n");
    write(&root.join("_mdql.md"), &fm);
}

#[test]
fn a_view_reading_another_view_does_not_depend_on_declaration_order() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();

    let high = ("high", "SELECT title, score FROM strategies WHERE score > 15");
    let higher = ("higher", "SELECT title FROM high WHERE score > 25");

    // Dependency last: the order a fixpoint pass is needed for.
    set_views(db, &[higher, high]);
    assert_eq!(titles(db, "SELECT * FROM higher"), vec!["s3".to_string()]);

    // Dependency first: worked before, must keep working.
    set_views(db, &[high, higher]);
    assert_eq!(titles(db, "SELECT * FROM higher"), vec!["s3".to_string()]);
}

#[test]
fn a_view_that_cannot_be_built_is_reported_not_dropped() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();
    set_views(
        db,
        &[
            ("broken", "SELECT title FROM nosuchtable"),
            ("cyclic_a", "SELECT title FROM cyclic_b"),
            ("cyclic_b", "SELECT title FROM cyclic_a"),
            ("good", "SELECT title FROM strategies"),
        ],
    );

    let report = mdql_core::api::Database::new(db).unwrap().validate_report().unwrap();
    let mut broken: Vec<String> = report
        .view_errors
        .iter()
        .filter_map(|e| e.field.clone())
        .collect();
    broken.sort();
    assert_eq!(broken, vec!["broken", "cyclic_a", "cyclic_b"]);
    assert!(!report.is_valid());

    // The view that can be built still is.
    assert_eq!(titles(db, "SELECT * FROM good").len(), 3);
}

#[test]
fn a_healthy_database_reports_no_view_errors() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();
    set_views(db, &[("good", "SELECT title FROM strategies")]);

    let report = mdql_core::api::Database::new(db).unwrap().validate_report().unwrap();
    assert!(report.view_errors.is_empty());
    assert!(report.is_valid());
}
