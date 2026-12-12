---
type: database
name: control-plane
foreign_keys:
- from: minutes.decisions
  to: decisions.path
- from: decisions.supersedes
  to: decisions.path
- from: decisions.superseded_by
  to: decisions.path
- from: work_items.parent
  to: work_items.path
- from: work_items.depends_on
  to: work_items.path
- from: work_items.decisions
  to: decisions.path
- from: work_items.minutes
  to: minutes.path
---

# control plane

A project's record of what was settled, what was discussed, and what is being
done about it. Copy this directory into a repo (`cp -r examples/control-plane
docs`), delete the sample rows, rename the database, and keep the schemas.

Three tables, each with a different strictness on purpose:

- `decisions` is strict. Four required sections, unknown ones rejected. A
  decision is a claim someone will rely on later, so the schema makes it carry
  its evidence.
- `minutes` is loose. One required `## Notes` column. Discussion is
  narrative, and fixed sections fight the form. The structure lives in
  frontmatter: date, topics, and the decisions the session produced.
- `work_items` sits between them. `Goal` and `Acceptance` are required so a
  ticket says when it is done; everything else goes under optional `Notes`.

Every cross-reference is a foreign key, so `mdql validate` catches a ticket
that depends on a deleted ticket or a minute citing a decision that was never
written.

## Agent loop

Write the file, then validate that one file:

```bash
mdql validate docs/decisions/0005-some-decision.md
```

Validating a single file checks its schema and the foreign keys it holds.
Exit code 1 on any error, so an agent retries until clean.

## Queries this layout answers

```sql
-- decisions with no measurement behind them
SELECT path, title FROM decisions WHERE Evidence LIKE '%No measurement%'

-- what was tried and thrown away
SELECT id, title FROM decisions WHERE status = 'REJECTED' ORDER BY id

-- open work and what it implements
SELECT id, title, status, decisions FROM work_items
WHERE status IN ('OPEN', 'IN_PROGRESS') ORDER BY priority, id

-- which tickets implement a given decision
SELECT w.id, w.title, d.title FROM work_items w
JOIN decisions d ON d.path = w.decisions
```
