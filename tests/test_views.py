"""Views, CTEs and SELECT * must answer the same as the direct query."""

from pathlib import Path

import pytest

from mdql import Database

DB_SCHEMA = "---\ntype: database\nname: v\n---\n\n# v\n"

TABLE_SCHEMA = """---
type: schema
table: {name}
primary_key: path

frontmatter:
{fields}
h1:
  required: false
---

# {name}
"""

FIELDS = {
    "strategies": "  title:\n    type: string\n    required: true\n  score:\n    type: int\n    required: true\n\n",
    "backtests": "  title:\n    type: string\n    required: true\n  strategy:\n    type: string\n    required: true\n\n",
}

SCALAR = (
    "SELECT title, score FROM strategies "
    "WHERE score = (SELECT MAX(score) FROM strategies)"
)
IN_LIST = (
    "SELECT title, score FROM strategies "
    "WHERE score IN (SELECT score FROM strategies WHERE score > 15)"
)


@pytest.fixture
def db(tmp_path: Path) -> Database:
    (tmp_path / "_mdql.md").write_text(DB_SCHEMA)
    for name, fields in FIELDS.items():
        (tmp_path / name).mkdir()
        (tmp_path / name / "_mdql.md").write_text(
            TABLE_SCHEMA.format(name=name, fields=fields)
        )
    for i in (1, 2, 3):
        (tmp_path / "strategies" / f"s{i}.md").write_text(
            f'---\ntitle: "s{i}"\nscore: {i * 10}\n---\n'
        )
        (tmp_path / "backtests" / f"b{i}.md").write_text(
            f'---\ntitle: "b{i}"\nstrategy: "s{i}.md"\n---\n'
        )
    return Database(tmp_path)


def titles(db: Database, sql: str) -> list[str]:
    rows, _ = db.query(sql)
    return sorted(r["title"] for r in rows)


@pytest.mark.parametrize(
    "name,sql,expected",
    [("best", SCALAR, ["s3"]), ("mid", IN_LIST, ["s2", "s3"])],
)
def test_a_view_resolves_the_same_subquery_as_a_direct_query(db, name, sql, expected):
    assert titles(db, sql) == expected
    db.execute(f"CREATE VIEW {name} AS {sql}")
    assert titles(db, f"SELECT * FROM {name}") == expected


@pytest.mark.parametrize("sql,expected", [(SCALAR, ["s3"]), (IN_LIST, ["s2", "s3"])])
def test_a_cte_resolves_the_same_subquery_as_a_direct_query(db, sql, expected):
    assert titles(db, f"WITH b AS ({sql}) SELECT * FROM b") == expected


def test_a_subquery_inside_a_subquery_resolves(db):
    assert titles(
        db,
        "SELECT title FROM strategies WHERE score = (SELECT MAX(score) FROM strategies "
        "WHERE score IN (SELECT score FROM strategies WHERE score < 25))",
    ) == ["s2"]


def test_select_star_is_in_schema_order_and_does_not_vary(db):
    _, columns = db.query("SELECT * FROM strategies")
    assert columns == ["path", "title", "score"]
    for _ in range(25):
        _, again = db.query("SELECT * FROM strategies")
        assert again == columns


def test_select_star_on_a_view_keeps_the_views_column_order(db):
    db.execute("CREATE VIEW ordered AS SELECT title, score FROM strategies")
    _, columns = db.query("SELECT * FROM ordered")
    assert columns == ["title", "score"]
    for _ in range(25):
        _, again = db.query("SELECT * FROM ordered")
        assert again == columns
