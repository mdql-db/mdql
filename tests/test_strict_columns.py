"""Unknown columns raise (I #67); GROUP BY aliases; GROUP_CONCAT; empty output."""

import json
import subprocess
import sys
from pathlib import Path

import pytest

from mdql import Database
from mdql.errors import MdqlError

GOALS = """---
type: schema
table: goals
primary_key: path

frontmatter:
  title:
    type: string
    required: true
  status:
    type: string
    required: true
  retired:
    type: string
    required: false

h1:
  required: false

sections:
  Notes:
    required: false
---

# goals
"""

ACTIVITIES = """---
type: schema
table: activities
primary_key: path

frontmatter:
  title:
    type: string
    required: true
  goal:
    type: string
    required: true
  minutes:
    type: int
    required: true

h1:
  required: false
---

# activities
"""


@pytest.fixture
def db(tmp_path: Path) -> Database:
    (tmp_path / "_mdql.md").write_text(
        "---\ntype: database\nname: strict\n\nforeign_keys:\n"
        "  - from: activities.goal\n    to: goals.path\n---\n\n# strict\n"
    )
    (tmp_path / "goals").mkdir()
    (tmp_path / "goals" / "_mdql.md").write_text(GOALS)
    (tmp_path / "activities").mkdir()
    (tmp_path / "activities" / "_mdql.md").write_text(ACTIVITIES)

    for f, title, status, notes in [
        ("g1", "Ship mdql", "ACTIVE", "\n\n## Notes\n\nfirst goal\n"),
        ("g2", "Learn Rust", "ACTIVE", ""),
        ("g3", "Write book", "DONE", ""),
    ]:
        (tmp_path / "goals" / f"{f}.md").write_text(
            f'---\ntitle: "{title}"\nstatus: "{status}"\n---{notes}'
        )
    for i in range(1, 6):
        g = (i % 3) + 1
        (tmp_path / "activities" / f"a{i}.md").write_text(
            f'---\ntitle: "act{i}"\ngoal: "g{g}.md"\nminutes: {i * 10}\n---\n'
        )
    return Database(tmp_path)


@pytest.mark.parametrize(
    "sql,clause",
    [
        ("SELECT title, nope FROM goals", "SELECT"),
        ("SELECT SUM(nope) FROM activities", "SELECT"),
        ("SELECT title FROM goals WHERE nope = 'ACTIVE'", "WHERE"),
        ("SELECT COUNT(*) FROM goals GROUP BY nope", "GROUP BY"),
        ("SELECT status, COUNT(*) FROM goals GROUP BY status HAVING nope > 1", "HAVING"),
        ("SELECT title FROM goals ORDER BY nope", "ORDER BY"),
    ],
)
def test_an_unknown_column_is_an_error(db, sql, clause):
    with pytest.raises(MdqlError, match=f"unknown column 'nope' in {clause}"):
        db.query(sql)


def test_a_where_on_an_unknown_column_is_not_an_empty_result(db):
    rows, _ = db.query("SELECT path FROM goals WHERE path = 'g1.md'")
    assert len(rows) == 1
    with pytest.raises(MdqlError, match="unknown column"):
        db.query("SELECT path FROM goals WHERE name = 'g1.md'")


@pytest.mark.parametrize(
    "sql",
    [
        "SELECT path, h1, title, status FROM goals",
        "SELECT Notes FROM goals WHERE Notes IS NOT NULL",
        "SELECT title FROM goals WHERE retired IS NULL",
        "SELECT g.title, a.minutes FROM goals g JOIN activities a ON a.goal = g.path",
        "SELECT title, ROW_NUMBER() OVER (PARTITION BY status ORDER BY title) AS rn FROM goals",
    ],
)
def test_real_columns_are_still_accepted(db, sql):
    db.query(sql)


def test_group_by_resolves_a_select_alias(db):
    by_column, _ = db.query("SELECT status, COUNT(*) AS n FROM goals GROUP BY status")
    by_alias, _ = db.query("SELECT status AS st, COUNT(*) AS n FROM goals GROUP BY st")
    assert sorted((r["status"], r["n"]) for r in by_column) == [("ACTIVE", 2), ("DONE", 1)]
    assert sorted((r["st"], r["n"]) for r in by_alias) == [("ACTIVE", 2), ("DONE", 1)]


def test_group_by_resolves_an_expression_alias(db):
    rows, _ = db.query(
        "SELECT minutes / 20 AS bucket, COUNT(*) AS n FROM activities GROUP BY bucket"
    )
    assert len(rows) == 3


def test_group_concat_lists_members(db):
    rows, _ = db.query(
        "SELECT status, GROUP_CONCAT(title) AS members FROM goals GROUP BY status"
    )
    by_status = {r["status"]: r["members"] for r in rows}
    assert by_status["DONE"] == "Write book"
    assert set(by_status["ACTIVE"].split(", ")) == {"Ship mdql", "Learn Rust"}


def test_group_concat_separator(db):
    rows, _ = db.query(
        "SELECT status, GROUP_CONCAT(title, ' | ') AS members FROM goals GROUP BY status"
    )
    assert any(" | " in r["members"] for r in rows)


def test_group_concat_default_output_name(db):
    _, columns = db.query(
        "SELECT status, GROUP_CONCAT(title) FROM goals GROUP BY status"
    )
    assert "GROUP_CONCAT(title)" in columns


def test_group_concat_over_a_join(db):
    rows, _ = db.query(
        "SELECT g.title, SUM(a.minutes) AS mins, GROUP_CONCAT(a.title) AS acts "
        "FROM goals g JOIN activities a ON a.goal = g.path GROUP BY g.title"
    )
    assert len(rows) == 3
    assert all(r["acts"] for r in rows)


def _cli(path: Path, *args) -> str:
    return subprocess.run(
        [sys.executable, "-m", "mdql", "query", str(path), *args],
        capture_output=True, text=True, check=True,
    ).stdout


def test_empty_result_is_valid_json(db):
    out = _cli(db.path, "SELECT title FROM goals WHERE status = 'NOPE'", "--format", "json")
    assert json.loads(out) == []


def test_empty_result_csv_is_a_bare_header(db):
    out = _cli(
        db.path, "SELECT title, status FROM goals WHERE status = 'NOPE'", "--format", "csv"
    )
    assert out.splitlines() == ["title,status"]


def test_empty_result_table_still_says_no_results(db):
    out = _cli(db.path, "SELECT title FROM goals WHERE status = 'NOPE'")
    assert "No results." in out
