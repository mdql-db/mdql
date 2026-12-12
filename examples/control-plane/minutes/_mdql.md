---
type: schema
table: minutes
primary_key: path

frontmatter:
  title:
    type: string
    required: true
  date:
    type: date
    required: true
  topics:
    type: string[]
    required: false
  decisions:
    type: string[]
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
  Notes:
    type: markdown
    required: true

rules:
  reject_unknown_frontmatter: true
  reject_unknown_sections: true
  reject_duplicate_sections: true
  normalize_numbered_headings: false

---

# minutes

What was discussed on a given day, including the reasoning that did not
survive into a decision. One content column on purpose: minutes are narrative,
and fixed sections fight the form. All prose goes under `## Notes` with `###`
sub-headings.

A minute is not a decision. When a discussion settles something, write the
decision record and list it in `decisions`.

## Field Notes

### date
The day of the discussion. Filenames are `YYYYMMDD-slug.md` so `ls` sorts.

### topics
Free list. Same vocabulary as `decisions.tags` where they overlap.

### decisions
FK to `decisions.path`, the records this session produced. A minute with an
empty list is normal; a long run of them means decisions are being made and
not recorded.
