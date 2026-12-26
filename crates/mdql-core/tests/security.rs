//! Regressions for the escape-the-database-directory class of bug.

use std::fs;
use std::path::Path;

use mdql_core::executor;

fn write(path: &Path, content: &str) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    fs::write(path, content).unwrap();
}

/// A database with one table `items`, plus a second table `outside` that sits
/// next to the database rather than in it.
fn fixture(root: &Path) {
    write(
        &root.join("db/_mdql.md"),
        "---\ntype: database\nname: db\n---\n\n# db\n",
    );
    let schema = |name: &str| {
        format!(
            "---\ntype: schema\ntable: {}\nprimary_key: title\n\nfrontmatter:\n  title:\n    type: string\n    required: true\n---\n\n# {}\n",
            name, name
        )
    };
    write(&root.join("db/items/_mdql.md"), &schema("items"));
    write(
        &root.join("db/items/hello.md"),
        "---\ntitle: \"hello\"\n---\n",
    );
    write(&root.join("outside/_mdql.md"), &schema("outside"));
    write(
        &root.join("outside/keep.md"),
        "---\ntitle: \"keep\"\n---\n",
    );
}

#[test]
fn insert_cannot_escape_the_database_directory() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path().join("db");

    for sql in [
        "INSERT INTO `../outside` (title) VALUES ('pwned')",
        "INSERT INTO items/../../outside (title) VALUES ('pwned')",
        "INSERT INTO `/tmp` (title) VALUES ('pwned')",
    ] {
        let err = executor::execute(&db, sql).unwrap_err().to_string();
        assert!(
            err.contains("Invalid table name"),
            "{sql} was not rejected: {err}"
        );
    }

    assert!(
        !tmp.path().join("outside/pwned.md").exists(),
        "a row file was written outside the database"
    );
}

#[test]
fn update_and_delete_cannot_escape_the_database_directory() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path().join("db");

    for sql in [
        "UPDATE `../outside` SET title = 'x'",
        "DELETE FROM `../outside`",
        "DELETE FROM `../outside` CASCADE",
    ] {
        let err = executor::execute(&db, sql).unwrap_err().to_string();
        assert!(
            err.contains("Invalid table name") || err.contains("not found"),
            "{sql} was not rejected: {err}"
        );
    }

    assert!(
        tmp.path().join("outside/keep.md").exists(),
        "a row file outside the database was deleted"
    );
}

#[test]
fn a_plain_table_name_still_works() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path().join("db");

    executor::execute(&db, "INSERT INTO items (title) VALUES ('fine')").unwrap();
    assert!(tmp.path().join("db/items/fine.md").exists());
}

#[test]
fn a_long_non_ascii_title_does_not_panic() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
    let db = tmp.path().join("db");

    // 131 bytes, 70 chars: byte-slicing this at 80 landed mid-codepoint.
    let title = "Стратегия базисной торговли для фьючерсов на биткоин и эфириум сегодня и завтра";
    let sql = format!("INSERT INTO items (title) VALUES ('{}')", title);
    executor::execute(&db, &sql).unwrap();

    let written: Vec<_> = fs::read_dir(tmp.path().join("db/items"))
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n != "_mdql.md" && n != "hello.md" && !n.starts_with('.'))
        .collect();
    assert_eq!(written.len(), 1, "expected one new row file, got {written:?}");
    assert!(written[0].ends_with(".md"));
}

#[test]
fn slugify_truncates_on_character_boundaries() {
    let slug = mdql_core::api::slugify(&"ä".repeat(100), 80);
    assert_eq!(slug.chars().count(), 80);
}

#[test]
fn sync_config_rejects_ssh_option_injection() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        &tmp.path().join("_mdql.md"),
        "---\ntype: database\nname: db\n\nsync:\n  remote_host: \"-oProxyCommand=touch /tmp/pwned\"\n  remote_path: \"/srv/db\"\n---\n\n# db\n",
    );
    // The database still loads — a bad sync block must not break queries.
    let config = mdql_core::database::load_database_config(tmp.path()).unwrap();
    let err = config.sync.unwrap().check().unwrap_err().to_string();
    assert!(err.contains("must not start with '-'"), "got: {err}");
}

#[test]
fn sync_config_accepts_an_ordinary_host() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        &tmp.path().join("_mdql.md"),
        "---\ntype: database\nname: db\n\nsync:\n  remote_host: \"deploy@example.com\"\n  remote_path: \"/srv/db\"\n---\n\n# db\n",
    );
    let config = mdql_core::database::load_database_config(tmp.path()).unwrap();
    let sync = config.sync.unwrap();
    sync.check().unwrap();
    assert_eq!(sync.remote_host, "deploy@example.com");
    assert_eq!(sync.remote_path, "/srv/db");
}
