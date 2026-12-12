---
title: "ADR 0001: keep the control plane in mdql"
id: 1
status: "ACCEPTED"
recorded: "2026-12-01"
tags: ["process"]
created: "2026-12-01T00:00:00"
---

## Context

Decisions lived in PR descriptions and chat. Nobody could answer which
approaches had already been tried and rejected, so the same ones came back.

## Decision

Keep decisions, minutes, and work items as markdown files in `docs/`, one
mdql table each, validated in CI.

## Evidence

No measurement, reasoning only. The files are readable without the tool, diff
in review, and the schema enforces the sections that matter.

## Consequences

Every decision gets a file. CI runs `mdql validate docs/`, so a broken
reference fails the build.
