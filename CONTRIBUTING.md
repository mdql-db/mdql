# Contributing to mdql

## The CLA, first

mdql is AGPL-3.0 with commercial licenses available. That only works while one
party holds the rights to the whole work, so **every contribution needs the
Contributor License Agreement**, which is in
[LICENSE.md](LICENSE.md#contributor-license-agreement-cla).

Read it before you write code. It assigns copyright in your contribution, with
a fallback license grant for jurisdictions that do not permit assignment, and
it grants you back an unrestricted license to your own work.

To accept it, tick the box in the pull request template or write this line in
the pull request description:

> I have read and agree to the mdql Contributor License Agreement in LICENSE.md.

A pull request without that acknowledgement will not be merged. This is not
negotiable and it is not personal: a contribution accepted without it could
never appear in a commercially licensed build, which would split the project
permanently.

## Build and test

```bash
# Rust
cargo test --workspace

# Python: rebuild the bindings, then run the suite
PATH=".venv/bin:$PATH" maturin develop
.venv/bin/python -m pytest tests/ -x -q
```

Both suites must pass. A change to query behaviour needs a test in `tests/`
that fails without it.

## Layout

- `crates/mdql-core/` - parser, schema, validator, query engine, API
- `crates/mdql/` - the CLI binary
- `crates/mdql-web/` - web UI server
- `python/src/lib.rs` - PyO3 bindings
- `python/mdql/` - Python wrapper package
- `tests/` - Python test suite

## Branches

`development` is the default branch and where work lands. `main` is kept in
sync with it, and release tags are created on `main`. Branch from
`development` and open the pull request against it.

## Commits

Conventional commits, imperative subject, lowercase, no trailing period. No AI
attribution lines of any kind.

## What makes a change easy to accept

- A test that fails before and passes after.
- `README.md` updated when user-facing behaviour changes. The README is the
  documentation; there is no separate manual.
- One concern per pull request. Two unrelated fixes are two pull requests.
- New query syntax: say what SQL dialect you are following and why. The
  documented gaps (correlated subqueries, tuple `IN`, views referencing views)
  are gaps, not invitations to improvise.

## Reporting a problem

Say what you ran, what you expected and what happened, and paste the markdown
that triggered it. A row that silently fails validation and disappears from
query results is the failure mode worth reporting in most detail - include the
file and its `_mdql.md` schema.
