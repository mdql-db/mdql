---
title: "Retire the five-minute poller"
id: 3
status: "OPEN"
kind: "CHORE"
priority: "P2"
parent: "0002-webhook-receiver.md"
depends_on: ["0002-webhook-receiver.md", "0004-replay-after-outage.md"]
decisions: ["0004-subscribe-to-upstream-webhooks.md"]
opened: "2026-12-15"
created: "2026-12-15T00:00:00"
---

## Goal

Stop spending rate-limit quota on polling once webhooks carry the load.

## Acceptance

- Poller cron removed.
- Replay path (WI-4) covers the outage case the poller used to cover.
