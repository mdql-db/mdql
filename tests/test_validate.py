"""Single-file, table, and database validation, and the wheel's mdql CLI."""

import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

import mdql
from mdql.api import Database, Table
from mdql.cli import main
from mdql.errors import MdqlError

CONTROL_PLANE = Path(__file__).parent.parent / "examples" / "control-plane"
WI4 = "0004-replay-after-outage.md"


@pytest.fixture
def db(tmp_path):
    dst = tmp_path / "control-plane"
    shutil.copytree(CONTROL_PLANE, dst)
    return dst


def set_field(path: Path, key: str, value: str) -> None:
    text = path.read_text()
    path.write_text(re.sub(rf"^{key}:.*$", f"{key}: {value}", text, count=1, flags=re.M))


class TestValidateFunction:
    def test_database_valid(self, db):
        assert mdql.validate(db) == []

    def test_table_folder(self, db):
        set_field(db / "decisions" / "0001-keep-the-control-plane-in-mdql.md", "status", "MAYBE")
        errors = mdql.validate(db / "decisions")
        assert len(errors) == 1 and "status" in errors[0]

    def test_single_file_valid(self, db):
        assert mdql.validate(db / "work_items" / WI4) == []

    def test_single_file_schema_error(self, db):
        set_field(db / "work_items" / WI4, "kind", "EPIC")
        errors = mdql.validate(db / "work_items" / WI4)
        assert len(errors) == 1
        assert errors[0].startswith(f"work_items/{WI4}")

    def test_single_file_fk_error(self, db):
        set_field(db / "work_items" / WI4, "depends_on", '["0099-missing.md"]')
        errors = mdql.validate(db / "work_items" / WI4)
        assert errors == [
            f"work_items/{WI4}: depends_on = '0099-missing.md' not found in work_items.path"
        ]

    def test_schema_file(self, db):
        assert mdql.validate(db / "decisions" / "_mdql.md") == []
        assert mdql.validate(db / "_mdql.md") == []

    def test_file_outside_a_table(self, tmp_path):
        loose = tmp_path / "loose.md"
        loose.write_text("# loose\n")
        with pytest.raises(MdqlError, match="not in an mdql table"):
            mdql.validate(loose)


class TestDatabaseValidate:
    def test_valid(self, db):
        assert Database(db).validate() == []

    def test_errors_name_their_table(self, db):
        set_field(db / "minutes" / "20261201-kickoff.md", "date", "not-a-date")
        errors = Database(db).validate()
        assert errors[0].startswith("minutes/20261201-kickoff.md: Field 'date'")
        # An invalid row drops out, so a ticket that references it fails its FK too.
        assert errors[1].startswith("work_items/0001-scaffold-the-control-plane.md: minutes =")

    def test_validate_file(self, db):
        set_field(db / "work_items" / WI4, "parent", '"0099-missing.md"')
        errors = Database(db).validate_file("work_items", WI4)
        assert len(errors) == 1 and "parent" in errors[0]

    def test_table_validate_file(self, db):
        assert Table(db / "decisions").validate_file("0003-poll-the-upstream-feed") == []


class TestCli:
    def test_validate_exit_codes(self, db, capsys):
        assert main(["validate", str(db / "work_items" / WI4)]) == 0
        set_field(db / "work_items" / WI4, "status", "BLOCKED")
        assert main(["validate", "-q", str(db / "work_items" / WI4)]) == 1
        assert capsys.readouterr().err == ""

    def test_query_json(self, db, capsys):
        assert main(["query", str(db), "SELECT id FROM work_items ORDER BY id", "--format", "json"]) == 0
        assert '"id": 4' in capsys.readouterr().out

    def test_full_cli_only_command(self, capsys):
        assert main(["create", "x"]) == 2
        assert "full mdql CLI" in capsys.readouterr().err

    def test_error_exits_1(self, tmp_path, capsys):
        assert main(["validate", str(tmp_path / "missing")]) == 1
        assert capsys.readouterr().err.startswith("Error:")

    def test_python_dash_m(self, db):
        r = subprocess.run(
            [sys.executable, "-m", "mdql", "validate", str(db)],
            capture_output=True, text=True,
        )
        assert r.returncode == 0, r.stderr
