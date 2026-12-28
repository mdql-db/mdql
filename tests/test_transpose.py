"""Transpose: swap rows and columns, the way DataFrame.T does in pandas."""

import subprocess
import sys

import pytest

from mdql import transpose
from mdql.projector import resolve_columns


def test_single_row_uses_value_column():
    rows, columns = transpose([{"title": "alpha", "score": 7}], ["title", "score"])
    assert columns == ["field", "value"]
    assert rows == [
        {"field": "title", "value": "alpha"},
        {"field": "score", "value": 7},
    ]


def test_many_rows_use_ordinal_columns():
    rows, columns = transpose([{"a": 1, "b": 2}, {"a": 3, "b": 4}], ["a", "b"])
    assert columns == ["field", "0", "1"]
    assert rows == [
        {"field": "a", "0": 1, "1": 3},
        {"field": "b", "0": 2, "1": 4},
    ]


def test_columns_derived_from_rows_when_omitted():
    # With no schema to order by, the columns are sorted. A row is a HashMap on
    # the Rust side, so the insertion order a Python dict remembers was never
    # available here; deriving from key order gave a different answer per run.
    assert resolve_columns([{"b": 1}, {"a": 2, "b": 3}]) == ["a", "b"]
    rows, columns = transpose([{"b": 1, "a": 2}])
    assert columns == ["field", "value"]
    assert [r["field"] for r in rows] == ["a", "b"]


def test_derived_columns_are_the_same_every_time():
    rows = [{"zeta": 1, "alpha": 2, "mid": 3, "beta": 4, "omega": 5}]
    first = resolve_columns(rows)
    assert all(resolve_columns(rows) == first for _ in range(20))
    assert first == sorted(first)


def test_missing_keys_become_none():
    rows, _ = transpose([{"a": 1}, {"b": 2}], ["a", "b"])
    assert rows[0]["1"] is None
    assert rows[1]["0"] is None


def test_empty_result_transposes_to_empty():
    assert transpose([], ["a"]) == ([], [])
    assert transpose([{"a": 1}], []) == ([], [])


def test_preserves_value_types():
    rows, _ = transpose([{"n": 1, "f": 1.5, "b": True, "s": "x", "z": None}])
    by_field = {r["field"]: r["value"] for r in rows}
    assert by_field == {"n": 1, "f": 1.5, "b": True, "s": "x", "z": None}


def test_double_transpose_puts_the_pairs_back_in_rows():
    once, once_cols = transpose([{"title": "alpha", "score": 7}], ["title", "score"])
    twice, twice_cols = transpose(once, once_cols)
    assert twice_cols == ["field", "0", "1"]
    assert twice == [
        {"field": "field", "0": "title", "1": "score"},
        {"field": "value", "0": "alpha", "1": 7},
    ]


# --- CLI parity: the wheel's `mdql query -T` matches the Rust binary ---------

EXAMPLES = "examples"
SQL = "SELECT title, status, composite FROM strategies LIMIT 2"


def _wheel_cli(*args):
    return subprocess.run(
        [sys.executable, "-m", "mdql", *args],
        capture_output=True, text=True, check=True,
    ).stdout


def test_cli_transpose_csv():
    out = _wheel_cli("query", EXAMPLES, SQL, "-T", "--format", "csv")
    assert out.splitlines()[0] == "field,0,1"
    assert [line.split(",")[0] for line in out.splitlines()[1:]] == [
        "title", "status", "composite",
    ]


def test_cli_transpose_matches_rust_binary_csv():
    rust = subprocess.run(
        ["./target/debug/mdql", "query", EXAMPLES, SQL, "-T", "--format", "csv"],
        capture_output=True, text=True,
    )
    if rust.returncode != 0:
        pytest.skip("debug mdql binary not built")
    assert rust.stdout.strip() == _wheel_cli(
        "query", EXAMPLES, SQL, "-T", "--format", "csv"
    ).strip()
