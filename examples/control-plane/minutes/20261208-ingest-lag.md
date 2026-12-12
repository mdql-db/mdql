---
title: "2026-12-08: ingest lag"
date: "2026-12-08"
topics: ["ingest"]
decisions: ["0002-reject-a-nightly-full-reindex.md", "0003-poll-the-upstream-feed.md"]
created: "2026-12-08T00:00:00"
---

## Notes

### The re-index numbers

Three runs, all near three hours, none fixing intra-day lag. Rejected; the
numbers are in ADR 0002.

### Polling

Five-minute polling fits the rate limit. Adopted as ADR 0003 until upstream
ships webhooks, which they say is this month.
