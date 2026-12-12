---
title: "ADR 0002: reject a nightly full re-index"
id: 2
status: "REJECTED"
recorded: "2026-12-08"
tags: ["ingest", "negative-result"]
created: "2026-12-08T00:00:00"
---

## Context

Search results lagged the upstream feed by up to a day. A nightly full
re-index was proposed to bound the lag.

## Decision

Do not ship the nightly re-index.

## Evidence

Prototype on a copy of production, three runs:

| run | duration | peak memory |
|-----|----------|-------------|
| 1   | 2h 41m   | 11.2 GB     |
| 2   | 2h 37m   | 11.0 GB     |
| 3   | 2h 52m   | 11.4 GB     |

Lag after the run was still up to 24h for items changed during the day, so it
bounds nothing that matters.

## Consequences

Lag is fixed at the ingest side instead. See ADR 0003 and its successor.
