//! A column that does not exist is an error, not a different answer (I #67),
//! plus GROUP BY alias resolution, GROUP_CONCAT, and empty-result formatting.

use std::fs;
use std::path::Path;

use mdql_core::executor::{self, QueryResult};

fn write(path: &Path, content: &str) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    fs::write(path, content).unwrap();
}

/// goals(title, status, Notes) and activities(title, goal, minutes).
fn fixture(root: &Path) {
    write(
        &root.join("_mdql.md"),
        "---\ntype: database\nname: strict\n\nforeign_keys:\n  - from: activities.goal\n    to: goals.path\n---\n\n# strict\n",
    );
    write(
        &root.join("goals/_mdql.md"),
        "---\ntype: schema\ntable: goals\nprimary_key: path\n\nfrontmatter:\n  title:\n    type: string\n    required: true\n  status:\n    type: string\n    required: true\n  retired:\n    type: string\n    required: false\n\nh1:\n  required: false\n\nsections:\n  Notes:\n    required: false\n---\n\n# goals\n",
    );
    write(
        &root.join("activities/_mdql.md"),
        "---\ntype: schema\ntable: activities\nprimary_key: path\n\nfrontmatter:\n  title:\n    type: string\n    required: true\n  goal:\n    type: string\n    required: true\n  minutes:\n    type: int\n    required: true\n\nh1:\n  required: false\n---\n\n# activities\n",
    );
    for (f, title, status, notes) in [
        ("g1", "Ship mdql", "ACTIVE", "\n\n## Notes\n\nfirst goal\n"),
        ("g2", "Learn Rust", "ACTIVE", ""),
        ("g3", "Write book", "DONE", ""),
    ] {
        write(
            &root.join(format!("goals/{f}.md")),
            &format!("---\ntitle: \"{title}\"\nstatus: \"{status}\"\n---{notes}"),
        );
    }
    for i in 1..=5 {
        let g = (i % 3) + 1;
        write(
            &root.join(format!("activities/a{i}.md")),
            &format!("---\ntitle: \"act{i}\"\ngoal: \"g{g}.md\"\nminutes: {}\n---\n", i * 10),
        );
    }
}

fn run(path: &Path, sql: &str) -> (Vec<mdql_core::model::Row>, Vec<String>) {
    match executor::execute(path, sql).unwrap().0 {
        QueryResult::Rows { rows, columns } => (rows, columns),
        QueryResult::Message(m) => panic!("expected rows, got: {m}"),
    }
}

fn err(path: &Path, sql: &str) -> String {
    executor::execute(path, sql).unwrap_err().to_string()
}

// ── Unknown columns (I #67) ───────────────────────────────────────────────

#[test]
fn an_unknown_column_is_an_error_in_every_clause() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();

    for (sql, clause) in [
        ("SELECT title, nope FROM goals", "SELECT"),
        ("SELECT SUM(nope) FROM activities", "SELECT"),
        ("SELECT title, minutes + nope AS x FROM activities", "SELECT"),
        ("SELECT title FROM goals WHERE nope = 'ACTIVE'", "WHERE"),
        ("SELECT title FROM goals WHERE status = 'A' AND nope IS NULL", "WHERE"),
        ("SELECT nope, COUNT(*) FROM goals GROUP BY nope", "SELECT"),
        ("SELECT COUNT(*) FROM goals GROUP BY nope", "GROUP BY"),
        ("SELECT status, COUNT(*) FROM goals GROUP BY status HAVING nope > 1", "HAVING"),
        ("SELECT title FROM goals ORDER BY nope", "ORDER BY"),
        (
            "SELECT title, ROW_NUMBER() OVER (PARTITION BY nope ORDER BY title) AS rn FROM goals",
            "SELECT",
        ),
    ] {
        let e = err(db, sql);
        assert!(
            e.contains("unknown column 'nope'") && e.contains(clause),
            "{sql}\n  expected unknown-column error naming {clause}, got: {e}"
        );
    }
}

#[test]
fn a_where_on_an_unknown_column_no_longer_looks_like_an_empty_result() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();

    // The row exists; `name` does not. Before, both answered "0 rows".
    assert_eq!(run(db, "SELECT path FROM goals WHERE path = 'g1.md'").0.len(), 1);
    assert!(err(db, "SELECT path FROM goals WHERE name = 'g1.md'").contains("unknown column"));
}

#[test]
fn every_real_column_is_still_accepted() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();

    // path and h1 are synthesized; Notes is a section; retired is declared but
    // set by no file; a qualified name comes from a join.
    for sql in [
        "SELECT path, h1, title, status FROM goals",
        "SELECT Notes FROM goals WHERE Notes IS NOT NULL",
        "SELECT title FROM goals WHERE retired IS NULL",
        "SELECT title, retired FROM goals",
        "SELECT g.title, a.minutes FROM goals g JOIN activities a ON a.goal = g.path",
        "SELECT title FROM goals ORDER BY status DESC, title",
        "SELECT title, ROW_NUMBER() OVER (PARTITION BY status ORDER BY title) AS rn FROM goals",
    ] {
        executor::execute(db, sql)
            .unwrap_or_else(|e| panic!("{sql}\n  rejected a legitimate column: {e}"));
    }
}

// ── GROUP BY aliases ──────────────────────────────────────────────────────

fn grouped(path: &Path, sql: &str) -> Vec<(String, i64)> {
    let (rows, _) = run(path, sql);
    let mut out: Vec<(String, i64)> = rows
        .iter()
        .map(|r| {
            let label = r
                .values()
                .find_map(|v| v.as_str().map(String::from))
                .unwrap_or_default();
            let n = r.values().find_map(|v| v.as_i64()).unwrap_or(-1);
            (label, n)
        })
        .collect();
    out.sort();
    out
}

#[test]
fn group_by_resolves_a_select_alias() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();

    let by_column = grouped(db, "SELECT status, COUNT(*) FROM goals GROUP BY status");
    assert_eq!(
        by_column,
        vec![("ACTIVE".to_string(), 2), ("DONE".to_string(), 1)]
    );

    // Used to answer one group of 3, labelled with the first row's value.
    let by_alias = grouped(db, "SELECT status AS st, COUNT(*) FROM goals GROUP BY st");
    assert_eq!(by_alias, by_column);
}

#[test]
fn group_by_resolves_an_expression_alias() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let (rows, _) = run(
        tmp.path(),
        "SELECT minutes / 20 AS bucket, COUNT(*) AS n FROM activities GROUP BY bucket",
    );
    assert_eq!(rows.len(), 3);
}

#[test]
fn null_and_the_empty_string_are_different_groups() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    // One goal has Notes, two do not: two groups, not one.
    let (rows, _) = run(tmp.path(), "SELECT Notes, COUNT(*) AS n FROM goals GROUP BY Notes");
    assert_eq!(rows.len(), 2);
}

// ── GROUP_CONCAT ──────────────────────────────────────────────────────────

fn concat_of(path: &Path, sql: &str, col: &str, group: &str) -> String {
    let (rows, _) = run(path, sql);
    rows.iter()
        .find(|r| r.values().any(|v| v.as_str() == Some(group)))
        .and_then(|r| r.get(col).and_then(|v| v.as_str()).map(String::from))
        .unwrap_or_else(|| panic!("no group '{group}' in {sql}"))
}

#[test]
fn group_concat_lists_a_groups_members() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();

    let sql = "SELECT status, GROUP_CONCAT(title) AS members FROM goals GROUP BY status";
    assert_eq!(concat_of(db, sql, "members", "DONE"), "Write book");
    let active = concat_of(db, sql, "members", "ACTIVE");
    assert!(active.contains("Ship mdql") && active.contains(", "), "got: {active}");
}

#[test]
fn group_concat_takes_a_separator() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let sql = "SELECT status, GROUP_CONCAT(title, ' | ') AS members FROM goals GROUP BY status";
    let active = concat_of(tmp.path(), sql, "members", "ACTIVE");
    assert!(active.contains(" | "), "got: {active}");
}

#[test]
fn group_concat_default_output_name_and_bad_arguments() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();

    let (_, columns) = run(db, "SELECT status, GROUP_CONCAT(title) FROM goals GROUP BY status");
    assert!(columns.contains(&"GROUP_CONCAT(title)".to_string()), "{columns:?}");

    assert!(err(db, "SELECT GROUP_CONCAT(title, 5) FROM goals").contains("quoted string"));
    assert!(err(db, "SELECT SUM(minutes, ', ') FROM activities").contains("one argument"));
}

#[test]
fn group_concat_skips_nulls_and_is_null_for_an_all_null_group() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let (rows, _) = run(
        tmp.path(),
        "SELECT status, GROUP_CONCAT(retired) AS r FROM goals GROUP BY status",
    );
    assert!(rows.iter().all(|r| r.get("r").map_or(true, |v| v.is_null())));
}

// ── Empty results ─────────────────────────────────────────────────────────

#[test]
fn an_empty_result_is_valid_in_its_own_format() {
    use mdql_core::projector::format_results;

    let columns = vec!["title".to_string(), "status".to_string()];
    assert_eq!(format_results(&[], Some(&columns), "json", 0), "[]");
    assert_eq!(format_results(&[], Some(&columns), "csv", 0), "title,status\n");
    assert_eq!(format_results(&[], Some(&columns), "table", 0), "No results.");
}

// ── JOIN with no ON, from the declared foreign key ────────────────────────

#[test]
fn a_join_without_on_uses_the_declared_foreign_key() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();

    let explicit = "SELECT g.title, a.minutes FROM goals g \
                    JOIN activities a ON a.goal = g.path ORDER BY a.minutes";
    let implied = "SELECT g.title, a.minutes FROM goals g JOIN activities a ORDER BY a.minutes";

    let (want, want_cols) = run(db, explicit);
    let (got, got_cols) = run(db, implied);
    assert_eq!(got_cols, want_cols);
    assert_eq!(got.len(), want.len());
    assert_eq!(got.len(), 5);
    for (g, w) in got.iter().zip(want.iter()) {
        assert_eq!(g.get("a.minutes"), w.get("a.minutes"));
        assert_eq!(g.get("g.title"), w.get("g.title"));
    }
}

#[test]
fn a_join_without_on_works_in_either_direction_and_without_aliases() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();

    // The foreign key points activities -> goals; either side may be the FROM.
    assert_eq!(run(db, "SELECT a.title, g.status FROM activities a JOIN goals g").0.len(), 5);
    assert_eq!(run(db, "SELECT g.status, a.title FROM goals g JOIN activities a").0.len(), 5);
    // Unaliased, the table name qualifies the columns.
    assert_eq!(
        run(db, "SELECT goals.title, activities.minutes FROM goals JOIN activities").0.len(),
        5
    );
}

#[test]
fn a_join_without_on_works_inside_a_view() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();

    executor::execute(
        db,
        "CREATE VIEW effort AS SELECT g.title AS goal, SUM(a.minutes) AS mins \
         FROM goals g JOIN activities a GROUP BY g.title",
    )
    .unwrap();
    let (rows, _) = run(db, "SELECT * FROM effort");
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|r| r.get("mins").map_or(false, |v| !v.is_null())));
}

#[test]
fn a_join_without_on_and_no_foreign_key_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();
    // Same tables, no foreign_keys block.
    write(
        &db.join("_mdql.md"),
        "---\ntype: database\nname: strict\n---\n\n# strict\n",
    );

    let e = err(db, "SELECT g.title FROM goals g JOIN activities a");
    assert!(e.contains("no foreign key connects"), "got: {e}");
    // Writing the ON clause is still accepted.
    assert_eq!(
        run(db, "SELECT g.title FROM goals g JOIN activities a ON a.goal = g.path").0.len(),
        5
    );
}

#[test]
fn a_join_without_on_and_several_candidate_keys_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path();
    write(
        &db.join("_mdql.md"),
        "---\ntype: database\nname: strict\n\nforeign_keys:\n  - from: activities.goal\n    to: goals.path\n  - from: activities.title\n    to: goals.title\n---\n\n# strict\n",
    );

    let e = err(db, "SELECT g.title FROM goals g JOIN activities a");
    assert!(e.contains("foreign keys could apply"), "got: {e}");
    assert!(e.contains("activities.goal -> goals.path"), "got: {e}");
}
