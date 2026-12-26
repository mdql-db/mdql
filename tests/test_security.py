"""Regressions for the escape-the-table-directory class of bug."""

from pathlib import Path

import pytest

from mdql import Database, Table
from mdql.api import _slugify
from mdql.errors import MdqlError

SCHEMA = """---
type: schema
table: {name}
primary_key: title

frontmatter:
  title:
    type: string
    required: true
---

# {name}
"""


@pytest.fixture
def db(tmp_path: Path) -> Path:
    """A database with one table `items`, plus an `outside` table that sits
    next to the database rather than in it."""
    (tmp_path / "db").mkdir()
    (tmp_path / "db" / "_mdql.md").write_text(
        "---\ntype: database\nname: db\n---\n\n# db\n"
    )
    (tmp_path / "db" / "items").mkdir()
    (tmp_path / "db" / "items" / "_mdql.md").write_text(SCHEMA.format(name="items"))
    (tmp_path / "db" / "items" / "hello.md").write_text('---\ntitle: "hello"\n---\n')
    (tmp_path / "outside").mkdir()
    (tmp_path / "outside" / "_mdql.md").write_text(SCHEMA.format(name="outside"))
    (tmp_path / "outside" / "keep.md").write_text('---\ntitle: "keep"\n---\n')
    return tmp_path


BAD_FILENAMES = [
    "../escaped",
    "../../escaped",
    "sub/escaped",
    "/tmp/escaped",
    "..",
    "",
]


@pytest.mark.parametrize("filename", BAD_FILENAMES)
def test_insert_filename_cannot_escape_the_table_directory(db: Path, filename: str):
    table = Table(db / "db" / "items")
    with pytest.raises(MdqlError, match="Invalid filename"):
        table.insert({"title": "x"}, filename=filename)
    assert not (db / "outside" / "escaped.md").exists()
    assert not (db / "db" / "escaped.md").exists()


@pytest.mark.parametrize("filename", BAD_FILENAMES)
def test_update_filename_cannot_escape_the_table_directory(db: Path, filename: str):
    table = Table(db / "db" / "items")
    with pytest.raises(MdqlError, match="Invalid filename"):
        table.update(filename, {"title": "x"})
    assert (db / "outside" / "keep.md").read_text().strip().endswith("---")


def test_a_plain_filename_still_works(db: Path):
    table = Table(db / "db" / "items")
    table.insert({"title": "fine"}, filename="fine")
    assert (db / "db" / "items" / "fine.md").exists()


@pytest.mark.parametrize(
    "sql",
    [
        "INSERT INTO `../outside` (title) VALUES ('pwned')",
        "UPDATE `../outside` SET title = 'pwned'",
        "DELETE FROM `../outside`",
    ],
)
def test_sql_table_name_cannot_escape_the_database_directory(db: Path, sql: str):
    with pytest.raises(MdqlError):
        Database(db / "db").execute(sql)
    assert not (db / "outside" / "pwned.md").exists()
    assert (db / "outside" / "keep.md").exists()


def test_a_long_non_ascii_title_does_not_panic(db: Path):
    # 131 bytes, 70 chars: byte-slicing this at 80 landed mid-codepoint.
    title = "Стратегия базисной торговли для фьючерсов на биткоин и эфириум сегодня и завтра"
    Table(db / "db" / "items").insert({"title": title})
    written = [
        p.name
        for p in (db / "db" / "items").iterdir()
        if p.suffix == ".md" and p.name not in ("_mdql.md", "hello.md")
    ]
    assert len(written) == 1


def test_slugify_truncates_on_character_boundaries():
    slug = _slugify("ä" * 100, max_length=80)
    assert len(slug) == 80
