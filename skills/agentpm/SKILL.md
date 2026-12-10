---
name: agentpm
description: Manage pinned agent skills with agentpm — inspect moved refs, apply updates, verify the deployed tree, and find which dependency owns a path or MCP server. Use when a repo pins skills in agentpm.toml or when asked to update skills.
---

# agentpm

The installed binary is the source of truth for syntax. Before running a command
or adding a flag, read `agentpm --help` and `agentpm <command> --help`. Do not
invent a command or flag that help does not list: the installed version may be
older than this skill. If help lacks an operation you need, report
`agentpm --version` and stop instead of guessing.

`agentpm.toml` is the editable source. `agentpm.lock` and the deployed tree are
CLI-owned: never hand-edit the lockfile, and never hand-edit a deployed file it
records. When the CLI has no command for a manifest change — labels, dependency
options, local skills — edit the manifest by hand, then run the CLI's install
command so it rewrites the lockfile and deployed tree.

## Lifecycle

- Inspect before changing: use the read-only commands that help lists to see
  current pins, deployed skills, ownership, and drift.
- Change pins through the CLI when it supports the change, or by editing
  `agentpm.toml`. Reinstall after any manifest edit so the CLI rewrites the
  lockfile.
- Verify with the CLI's verification command before reporting success. Resolve
  reported drift through the CLI, not by editing managed files.
- Keep MCP server changes and approvals in the CLI; do not edit the MCP
  document or its lock entries by hand.

## Ownership

- Read-only commands change nothing; mutations belong to the CLI.
- Repo-owned skills are the `local` entries in the manifest. The CLI neither
  rewrites nor prunes them; edit them in place.
- Deployed files recorded in `agentpm.lock` belong to the CLI.

## After an update

`agentpm` owns the deployed files, not the repository's documentation.

- Read the `SKILL.md` of the updated dependency's skills. A skill that
  documents its own update or refresh procedure owns that procedure; run it
  when present.
- If no updated `SKILL.md` documents one, check the pack's `README.md` at the
  new ref for a section that updates an installed copy or refreshes the repo
  docs. Follow that section when it exists.
- If neither documents a step, there is none. Do not infer one.
- A README is not automatically an update procedure: it may document only the
  package or its CLI.
