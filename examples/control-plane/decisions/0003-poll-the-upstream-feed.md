---
title: "ADR 0003: poll the upstream feed every five minutes"
id: 3
status: "SUPERSEDED"
recorded: "2026-12-08"
tags: ["ingest"]
superseded_by: "0004-subscribe-to-upstream-webhooks.md"
created: "2026-12-08T00:00:00"
---

## Context

ADR 0002 left ingest lag unsolved. Upstream offers a change feed.

## Decision

Poll the change feed every five minutes.

## Evidence

Median lag in a one-day trial: 2m 40s. Upstream rate limit allows one
request per minute, so five minutes leaves headroom.

## Consequences

Superseded once upstream shipped webhooks: polling cost quota for nothing on
quiet days.
