---
name: agentpm
description: Manage pinned agent skills with agentpm — inspect moved refs, apply updates, verify the deployed tree, and find which dependency owns a path or MCP server. Use when a repo pins skills in agentpm.toml or when asked to update skills.
---

# agentpm

Use the `agentpm` CLI. Never hand-edit a deployed file that `agentpm.lock` records.

## Inspect

- `agentpm outdated` — read-only. Prints each pin that moved, old ref → new ref.
- `agentpm list` — dependencies with their skills, `local` directories, and MCP servers.
- `agentpm why <path>` — which dependency or `local` directory owns a deployed path or MCP server.

## Update

- `agentpm update [label]` — resolves branch, moving-tag, and release-tag refs, edits `agentpm.toml`, reinstalls, and rewrites `agentpm.lock`.
- `agentpm install --frozen` — verifies that the lockfile matches the pinned source, the manifest filters and subset, and the MCP servers; writes nothing and fails on drift.
- `agentpm check` — verifies the deployed tree against the lock: drift, orphans, dangling `skill://` references, frontmatter, and MCP approval.
- A full-SHA pin never moves; `update` skips it.

## After an update

`agentpm` owns the deployed files, not the repository's documentation.

- Read the `SKILL.md` of the updated dependency's skills. A skill that documents its own update or refresh procedure owns that procedure; run it when present.
- If no updated `SKILL.md` documents one, check the pack's `README.md` at the new ref for a section that updates an installed copy or refreshes the repo docs. Follow that section when it exists.
- If neither documents a step, there is none. Do not infer one.
- A README is not automatically an update procedure: it may document only the package or its CLI.
- Repo-owned skills are the `local` entries in `agentpm.toml`. `agentpm` neither rewrites nor prunes them; edit them in place.
