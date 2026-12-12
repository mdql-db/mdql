---
title: "Webhook receiver for upstream changes"
id: 2
status: "IN_PROGRESS"
kind: "FEATURE"
priority: "P0"
decisions: ["0004-subscribe-to-upstream-webhooks.md"]
minutes: ["20261208-ingest-lag.md"]
pr: ["PR #12"]
external: ["I #31"]
opened: "2026-12-15"
created: "2026-12-15T00:00:00"
---

## Goal

Ingest upstream changes within seconds, per ADR 0004.

## Acceptance

- Signed webhook deliveries are verified and enqueued.
- Median lag under 10s over 24h in staging.

## Notes

Upstream retries for an hour on non-2xx, so the receiver only enqueues and
returns 202.
