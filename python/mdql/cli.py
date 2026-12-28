"""``mdql`` command shipped with the Python wheel.

Covers the commands a project needs in CI and in an agent loop: validate,
query, and schema. The full CLI (REPL, web client, rename, stamp, sync) is the
Rust binary: ``brew install mdql-db/tap/mdql`` or ``cargo install mdql``.
"""

from __future__ import annotations

import argparse
import csv
import json
import os
import sys
from pathlib import Path

from mdql._native import is_database_dir
from mdql.api import Database, Table, validate
from mdql.errors import MdqlError
from mdql.projector import transpose

FULL_CLI_ONLY = {
    "create", "inspect", "stamp", "repl", "rename", "rename-table",
    "client", "sync", "checksums",
}
FULL_CLI_HINT = (
    "'{cmd}' is only in the full mdql CLI. "
    "Install it with `brew install mdql-db/tap/mdql` or `cargo install mdql`."
)


def _resolve(path: str | None) -> Path:
    if path:
        return Path(path)
    env = os.environ.get("MDQL_DATABASE_PATH")
    if env:
        return Path(env)
    raise MdqlError("No path provided and MDQL_DATABASE_PATH not set")


def _cmd_validate(args: argparse.Namespace) -> int:
    target = _resolve(args.path)
    errors = validate(target)
    if not args.quiet:
        if errors:
            for e in errors:
                print(e, file=sys.stderr)
            print(f"\n{target}: {len(errors)} error(s)", file=sys.stderr)
        else:
            print(f"{target}: valid")
    return 1 if errors else 0


def _open(path: Path):
    return Database(path) if is_database_dir(str(path)) else Table(path)


def _is_select(sql: str) -> bool:
    head = sql.lstrip().split(None, 1)[0].upper() if sql.strip() else ""
    return head in ("SELECT", "WITH")


def _print_rows(rows: list[dict], columns: list[str], fmt: str, truncate: int) -> None:
    if fmt == "json":
        print(json.dumps(rows, indent=2, default=str))
        return
    if fmt == "csv":
        w = csv.writer(sys.stdout)
        w.writerow(columns)
        for r in rows:
            w.writerow(["" if r.get(c) is None else r.get(c) for c in columns])
        return

    # Matches the Rust formatter: an empty table result says so rather than
    # printing a header with nothing under it.
    if not rows:
        print("No results.")
        return

    def cell(v) -> str:
        s = "" if v is None else str(v).replace("\n", " ")
        return s if len(s) <= truncate else s[: truncate - 1] + "…"

    table = [[cell(r.get(c)) for c in columns] for r in rows]
    widths = [max([len(c)] + [len(row[i]) for row in table]) for i, c in enumerate(columns)]
    print("  ".join(c.ljust(w) for c, w in zip(columns, widths)))
    print("  ".join("-" * w for w in widths))
    for row in table:
        print("  ".join(v.ljust(w) for v, w in zip(row, widths)))


def _cmd_query(args: argparse.Namespace) -> int:
    target = _open(Path(args.path))
    if _is_select(args.sql):
        rows, columns = target.query(args.sql)
        if args.transpose:
            rows, columns = transpose(rows, columns)
        _print_rows(rows, columns, args.format, args.truncate)
    elif isinstance(target, Database):
        print(target.execute(args.sql))
    else:
        print(target.execute_sql(args.sql))
    return 0


def _cmd_schema(args: argparse.Namespace) -> int:
    path = Path(args.path)
    if is_database_dir(str(path)):
        db = Database(path)
        for name in db.tables:
            _print_schema(db.table(name))
            print()
    else:
        _print_schema(Table(path))
    return 0


def _print_schema(table: Table) -> None:
    s = table.schema
    print(f"table: {s.table}")
    print("frontmatter:")
    for name, f in s.frontmatter.items():
        req = "required" if f.required else "optional"
        enum = f"  enum={f.enum}" if f.enum else ""
        print(f"  {name}: {f.type} ({req}){enum}")
    print("sections:")
    for name, sec in s.sections.items():
        req = "required" if sec.required else "optional"
        print(f"  {name}: {sec.type} ({req})")


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        prog="mdql",
        description=(
            "MDQL from the Python wheel: validate, query, schema. "
            "The full CLI is `brew install mdql-db/tap/mdql` or `cargo install mdql`."
        ),
    )
    sub = p.add_subparsers(dest="command", required=True)

    v = sub.add_parser("validate", help="Validate a database folder, a table folder, or one .md file")
    v.add_argument("path", nargs="?", help="falls back to MDQL_DATABASE_PATH")
    v.add_argument("--strict", action="store_true", help="accepted for parity; errors always exit 1")
    v.add_argument("-q", "--quiet", action="store_true", help="no output, exit code only")
    v.set_defaults(func=_cmd_validate)

    q = sub.add_parser("query", help="Run a SQL statement against a table or database")
    q.add_argument("path")
    q.add_argument("sql")
    q.add_argument("--format", choices=["table", "json", "csv"], default="table")
    q.add_argument("-t", "--truncate", type=int, default=80)
    q.add_argument(
        "-T", "--transpose", action="store_true",
        help="swap rows and columns, like .T in pandas",
    )
    q.set_defaults(func=_cmd_query)

    s = sub.add_parser("schema", help="Print the effective schema")
    s.add_argument("path")
    s.set_defaults(func=_cmd_schema)
    return p


def main(argv: list[str] | None = None) -> int:
    argv = sys.argv[1:] if argv is None else argv
    if argv and argv[0] in FULL_CLI_ONLY:
        print(FULL_CLI_HINT.format(cmd=argv[0]), file=sys.stderr)
        return 2
    args = build_parser().parse_args(argv)
    try:
        return args.func(args)
    except (MdqlError, FileNotFoundError, ValueError, RuntimeError) as e:
        print(f"Error: {e}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
