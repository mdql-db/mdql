---
title: "Replay missed changes after a receiver outage"
id: 4
status: "OPEN"
kind: "FEATURE"
priority: "P1"
parent: "0002-webhook-receiver.md"
depends_on: ["0002-webhook-receiver.md"]
decisions: ["0004-subscribe-to-upstream-webhooks.md"]
opened: "2026-12-15"
created: "2026-12-15T00:00:00"
---

## Goal

Recover changes upstream gave up delivering while the receiver was down.

## Acceptance

- After a simulated two-hour outage, every change in the window is ingested.
