---
type: schema
table: decisions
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
    enum: [PROPOSED, ACCEPTED, REJECTED, SUPERSEDED]
  recorded:
    type: date
    required: true
  pr:
    type: string[]
    required: false
  tags:
    type: string[]
    required: false
  supersedes:
    type: string[]
    required: false
  superseded_by:
    type: string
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
  Context:
    type: markdown
    required: true
  Decision:
    type: markdown
    required: true
  Evidence:
    type: markdown
    required: true
  Consequences:
    type: markdown
    required: true

rules:
  reject_unknown_frontmatter: true
  reject_unknown_sections: true
  reject_duplicate_sections: true
  normalize_numbered_headings: false

---

# decisions

One file per decision. Numbered, never renumbered, never deleted. A decision
that turned out wrong gets a successor and a `superseded_by` link, so the
record shows what was believed and when it stopped being believed.

Many of the decisions worth recording are negative: an approach that was built,
measured, and not shipped. Code records what was built, not what was tried, so
without the record the same idea is proposed again later and killed again at
full cost. Recording rejections is the main reason this table exists.

## Field Notes

### id
Sequential, stable across renames. Cite as "ADR 0005". The filename
`NNNN-slug.md` carries the same number zero-padded so `ls` sorts; `id` is the
queryable form.

### status
- **PROPOSED** - the next thing to try, not yet built.
- **ACCEPTED** - in force.
- **REJECTED** - built or measured, then thrown away. The expensive thing to
  forget, and the reason `Evidence` is required.
- **SUPERSEDED** - replaced; `superseded_by` names the successor. Never edit an
  accepted decision's meaning in place.

### recorded
The day the decision was made, not the day the file was written. `created` is
the file's own timestamp.

### pr
Disambiguated references: `PR #74`, never a bare number.

### tags
Free list, used to find the decisions that bear on one area of the system.
Keep a short vocabulary and list it here when adopting the schema.

### supersedes, superseded_by
Both FKs to `decisions.path`. Set both sides when one decision replaces
another: the successor's `supersedes` and the predecessor's `superseded_by`.

**Why four required sections.** `Evidence` is the point of the table. A
decision with no numbers under that heading is a preference, and the schema
forces it to say so: "No measurement, reasoning only" is a valid Evidence
section, an empty one is not. A single `## Decision` column cannot answer
"which decisions have no numbers". Sub-headings inside a section use `###` or
deeper: every `##` is a column and the schema rejects any that is not one of
the four.
