---
title: "ADR 0004: subscribe to upstream webhooks instead of polling"
id: 4
status: "ACCEPTED"
recorded: "2026-12-15"
tags: ["ingest"]
supersedes: ["0003-poll-the-upstream-feed.md"]
pr: ["PR #12"]
created: "2026-12-15T00:00:00"
---

## Context

Upstream now sends a webhook per change. ADR 0003 polls on a timer.

## Decision

Receive webhooks; keep the poller only as a replay path after an outage.

## Evidence

Median lag over one week: 4s, against 2m 40s for polling.

## Consequences

Needs a public receiver and a replay path for missed deliveries. WI-2 and
WI-4.
