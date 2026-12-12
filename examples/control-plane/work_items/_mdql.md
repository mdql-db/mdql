---
type: schema
table: work_items
primary_key: path

frontmatter:
  title:
    type: string
    required: true
  id:
    type: int
    required: true
  status:
    type: string
    required: true
    enum: [OPEN, IN_PROGRESS, DONE, DROPPED]
  kind:
    type: string
    required: true
    enum: [FEATURE, BUG, CHORE, SPIKE]
  priority:
    type: string
    required: false
    enum: [P0, P1, P2, P3]
  parent:
    type: string
    required: false
  depends_on:
    type: string[]
    required: false
  decisions:
    type: string[]
    required: false
  minutes:
    type: string[]
    required: false
  pr:
    type: string[]
    required: false
  external:
    type: string[]
    required: false
  opened:
    type: date
    required: true
  closed:
    type: date
    required: false
  created:
    type: datetime
    required: true
  modified:
    type: datetime
    required: false

h1:
  required: false

sections:
  Goal:
    type: markdown
    required: true
  Acceptance:
    type: markdown
    required: true
  Notes:
    type: markdown
    required: false

rules:
  reject_unknown_frontmatter: true
  reject_unknown_sections: true
  reject_duplicate_sections: true
  normalize_numbered_headings: false

---

# work_items

Tickets. One file per unit of work, numbered like decisions. A ticket links to
other tickets, to the decisions it implements, and to the minutes where it was
raised. Every link is an FK, so a dangling reference fails validation instead
of rotting silently.

## Field Notes

### id
Sequential, never reused. Cite as "WI-12". Filename `NNNN-slug.md`, same
number zero-padded.

### status
- **OPEN** - agreed, not started.
- **IN_PROGRESS** - someone is on it.
- **DONE** - `Acceptance` is met; set `closed`.
- **DROPPED** - will not be done; say why under `Notes` and set `closed`. If
  the reason is a measured result, that is a REJECTED decision, so write it.

There is no BLOCKED status. A ticket is blocked when something in
`depends_on` is not DONE, and that is a query, not a field someone has to keep
in sync.

### kind
FEATURE, BUG, CHORE, or SPIKE. A SPIKE ends in a decision record, not code.

### parent
FK to `work_items.path`. One level of grouping: an epic and its parts.

### depends_on
FK list to `work_items.path`. Tickets that must be DONE before this one can
start. Only the forward edge is stored; "what does this block" is the reverse
query.

### decisions
FK list to `decisions.path`. The decisions this ticket implements or is bound
by.

### minutes
FK list to `minutes.path`. Where the work was raised or discussed.

### pr
Disambiguated: `PR #74`.

### external
IDs that live outside this database: `I #31` for a GitHub issue, a tracker
key, an incident number. Free text, not checked.

**Why Goal and Acceptance are required.** A ticket without acceptance criteria
cannot be closed honestly. `Goal` says why, `Acceptance` says when it is done,
and anything else is `Notes`.
