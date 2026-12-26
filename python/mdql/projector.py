"""Shape query results for display.

`transpose` mirrors `mdql_core::projector::transpose_results` exactly, so the
Python wheel's `mdql query -T` and the Rust binary's `mdql query -T` print the
same thing.
"""

from __future__ import annotations

FIELD_COLUMN = "field"
VALUE_COLUMN = "value"


def resolve_columns(rows: list[dict], columns: list[str] | None = None) -> list[str]:
    """Column list for a result set, derived from the rows in key order when
    the caller has none."""
    if columns is not None:
        return list(columns)
    seen: list[str] = []
    known: set[str] = set()
    for row in rows:
        for key in row:
            if key not in known:
                known.add(key)
                seen.append(key)
    return seen


def transpose(
    rows: list[dict],
    columns: list[str] | None = None,
) -> tuple[list[dict], list[str]]:
    """Swap rows and columns, the way `DataFrame.T` does in pandas.

    The first output column is ``field`` and carries the original column names.
    One column follows per input row, labelled ``value`` for a single row and
    by the row's ordinal (``0``, ``1``, …) otherwise.

    >>> transpose([{"title": "alpha", "score": 7}], ["title", "score"])
    ([{'field': 'title', 'value': 'alpha'}, {'field': 'score', 'value': 7}], ['field', 'value'])
    """
    cols = resolve_columns(rows, columns)
    if not rows or not cols:
        return [], []

    labels = [VALUE_COLUMN] if len(rows) == 1 else [str(i) for i in range(len(rows))]
    out_columns = [FIELD_COLUMN, *labels]
    out_rows = [
        {FIELD_COLUMN: col, **{label: rows[i].get(col) for i, label in enumerate(labels)}}
        for col in cols
    ]
    return out_rows, out_columns
