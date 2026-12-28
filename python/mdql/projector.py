"""Shape query results for display.

Both functions are the Rust implementations in `mdql_core::projector`, reached
through the extension module. This file used to hold a hand-written Python port
of `transpose_results` whose docstring claimed it "mirrors" the Rust one; two
implementations of one algorithm stayed in step only as long as someone
remembered the second.
"""

from __future__ import annotations

from mdql._native import format_results, resolve_columns, transpose

FIELD_COLUMN = "field"
VALUE_COLUMN = "value"

__all__ = [
    "FIELD_COLUMN",
    "VALUE_COLUMN",
    "format_results",
    "resolve_columns",
    "transpose",
]
