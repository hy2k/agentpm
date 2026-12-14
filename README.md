# agentpm

A small package manager for agent skills and MCP server definitions.

`agentpm` resolves git-pinned skill packs into `.agents/skills/`, merges their
MCP server declarations into the project's `.mcp.json`, and records everything
in a lockfile so installs are reproducible and pruning is safe. It exists because
general-purpose agent package managers carry policy, marketplace and multi-client
machinery that a single-repository workflow does not need.

- Skills are copied verbatim; names are never rewritten, so cross-skill
  references in upstream packs stay valid.
- Repo-local skills live in the same tree and are declared `local`; the tool
  never writes or prunes them.
- Every deployed file is hashed. Prune deletes only files whose on-disk hash
  still matches the lock.
- MCP servers are opt-out per dependency, written disabled, and enabled only by
  an explicit `agentpm approve`.
- A hand-edited MCP server or an unrecorded skill directory is kept, with a
  warning; `--force` is the only way to replace it.

## Install

Build from source:

```sh
cargo install --path .
```

Releases are produced by `cargo-dist`; install a release binary with mise:

```toml
[tools]
"github:hy2k/agentpm" = "0.5.0"
```

## Usage

```sh
agentpm add https://github.com/owner/skills --ref v1.2.0
agentpm add owner/skills --ref v1.2.0   # github.com shorthand
agentpm install
agentpm install --frozen   # verify against the lock; write nothing
agentpm check
agentpm list
agentpm why .agents/skills/example/SKILL.md
agentpm update
agentpm approve example-server
```

`add` is idempotent: re-adding the same repository, path, ref, skill subset, and
filters prints a skip message and exits successfully without reinstalling.
Re-adding the same repository and path with a different ref or filters updates
that entry; omitting `--ref` keeps the recorded ref. Adding another path from
the same repository gets a suffixed label (`owner-repo-2`). A skill name that
another dependency or a local directory already provides, an MCP server name
declared twice, an unrecorded destination directory, or any dependency ref that
does not resolve aborts the add before the manifest is written. `--force`
replaces an unrecorded destination directory.

`add` and `install` journal their changes before replacing managed directories.
A failure restores the previous manifest, lockfile, MCP document, and skill
directories. If the process dies, the next `add` or `install` restores them from
the journal; when the manifest changed after the interruption, recovery refuses
and points at the backup instead. Mutating commands hold
`.agentpm-operation.lock` beside the project manifest, or in
`$XDG_STATE_HOME/agentpm` for global commands, where journals and backups also
live; a live lock blocks a second command, a stale one is replaced. `check`
reports a pending journal instead of recovering it.
`--dry-run` plans and validates without writing anything. The label comes
from the canonical repository path, lowercased with separators collapsed:
`hy2k/skills` becomes `hy2k-skills`, so two owners' `skills` repositories do not
collide. `migrate` derives labels the same way.

Global (user-level) skills use the same commands under `global`:

```sh
agentpm global init          # host-only, before a sandbox can grant the paths
agentpm global add owner/skills --ref <sha>   # add --no-mcp if the package declares MCP
agentpm global install
agentpm global check
agentpm global list
agentpm global update
```

`agentpm migrate` imports an existing APM project (`apm.yml`, `apm.lock.yaml`,
`.apm/`, `.apm-local/`, `apm_modules/`), writes `agentpm.toml`, installs, and
removes the APM files unless `--keep-apm` is passed.

## Trying an unreleased skill

Pin the producer's branch, iterate against it, then pin the release:

```sh
agentpm add owner/skills --ref grilling-proposal
# edit, commit, and push in the producer repository
agentpm update hy2k-skills
agentpm add owner/skills --ref v0.7.0   # once it lands
```

`install` warns while a dependency tracks a branch, because that ref moves under
the project and a deleted branch fails the next install. The lockfile keeps the
resolved commit, so `install --frozen` reproduces the tree either way. A trial
deploys the skill directory alone: changes to a sibling skill or a file outside
it need the release pin.

## Manifest

```toml
version = 1
target  = ".agents/skills"
local   = ["my-local-skill"]

[dependencies.example-pack]
git    = "https://github.com/owner/skills"
path   = "skills"
ref    = "v1.2.0"
skills = ["alpha", "beta"]
include = ["SKILL.md", "agents/**"]   # optional strict allowlist
exclude = ["notes.md"]                # optional extra omissions
mcp    = true   # default; false skips the package's MCP servers
```

- `ref` is a branch, tag, or full 40-character commit. Branch and tag refs
  resolve again on each `install`; `update` reports and applies their movement.
  A full SHA stays manual: no branch or tag identity is inferred.
- A strict release tag (`v1.2.3`) advances to the newest release tag on
  `update`; `stable`, `nightly`, `lts`, and branch refs keep their ref text and
  refresh the locked commit to the current target. `outdated` prints
  `dep@v1.0.0 -> v1.0.1` for a release tag and `dep@ref (old -> new)` for a
  moved tag or branch.
- `add` with no `--ref` stores the default branch commit, so tracking a moving
  branch or tag is an explicit `--ref` choice.
- `path` selects a subdirectory; omit it for a repository whose root holds the
  skills (a root `SKILL.md` makes the repository one skill).
- `skills` selects immediate child directories that contain `SKILL.md`; omit it
  to take every one.
- `include` is a strict allowlist of glob patterns relative to each selected
  skill directory. When present, only matching files are copied; `SKILL.md` is
  always kept. Use it only when the skill's file set is known and maintained.
- `exclude` adds glob patterns to the built-in denylist. The built-in list is
  limited to repository metadata that cannot be skill content: `.github/**`,
  `.gitignore`, and `.gitattributes`. `LICENSE` and `NOTICE` are kept.
- Documents and media are not excluded by name. A skill may reference
  `README.md`, `SECURITY.md`, or a root-level image, so omit them explicitly
  with `exclude = ["README.md", "*.png"]` when they are repository-only.
- Globs are relative to the skill directory. `*` does not cross `/`; use `**`
  for recursive matches. A skill's arbitrary files (`agents/`, root Markdown,
  scripts) are kept unless they match an exclusion.
- `local` names directories under `target` that the tool must never touch. They
  are checked-in source: edit them directly, and the tool neither rewrites nor
  prunes them.

## Global mode

`agentpm global <command>` manages user-level skills instead of a project:

- manifest: `$XDG_CONFIG_HOME/agentpm/agentpm.toml` (fallback `~/.config/...`)
- lock: `$XDG_STATE_HOME/agentpm/agentpm.lock` (fallback `~/.local/state/...`)
- base: `$HOME`; the manifest's relative `target` resolves below it, so the
  default `.agents/skills` deploys to `$HOME/.agents/skills`
- MCP is rejected: no cross-harness global MCP file exists, so a dependency with
  `mcp = true` fails `global install`. `global add` checks the package first:
  skill-only packages are added with `mcp = false` without needing `--no-mcp`;
  a package that declares MCP servers is rejected unless `--no-mcp` is passed.
- `global init` is an optional, idempotent host bootstrap. It creates the
  manifest directory, the lock directory, and the resolved target, printing
  each path as created or existing. It writes no manifest. A sandbox cannot
  create a grant target it was never granted, so run it outside the sandbox
  once whenever the directories are missing.
- Write commands (`add`, `install`) create missing global directories when the
  process is allowed to; read commands (`list`, `check`, `why`, `outdated`) do
  not.
- A non-default global `target` is allowed. `add`/`install` and `check` warn
  that harnesses reading `$HOME/.agents/skills` will not discover it.

`list --json` always includes `scope` (`project` or `global`), `manifest` and
`lock` paths, and `base`, the directory deployed paths are relative to. Text
`list` prints those fields only in global mode.

Global commands are `init`, `install`, `check`, `list`, `add`, `remove`,
`update`, `outdated` and `why`; project-only commands (`migrate`, `approve`,
`revoke`) stay out of the global namespace.

## Lockfile

`agentpm.lock` records, per dependency: the resolved commit, a hash of the
selected source tree, every deployed path with a SHA-256, and every managed MCP
server with a canonical-JSON hash and approval state. Text files are hashed with
CRLF normalised to LF so the lock is stable across platforms.

## Commands

| Command | Purpose |
| --- | --- |
| `install` | Resolve, deploy, merge MCP, prune recorded files, write the lock |
| `check` | Drift, orphans, dangling `skill://` references, frontmatter, MCP approval |
| `list` | Dependencies grouped with their skills and servers |
| `add` / `remove` | Edit the manifest and install |
| `update` / `outdated` | Refresh branch, moving-tag, and version refs; `outdated` reports without writing |
| `why` | Which dependency owns a path or server |
| `global <command>` | Same operations against the XDG config/state files and `$HOME/.agents/skills`; no MCP |
| `migrate` | Import an APM project |
| `approve` / `revoke` | Enable or disable a recorded MCP server |

Exit codes: `0` success, `1` check failures, `2` usage or I/O error.

## Design notes

- Git work is delegated to the `git` CLI; repositories and commit checkouts are
  cached under `$AGENTPM_CACHE_DIR` (default `$XDG_CACHE_HOME/agentpm`, fallback
  `~/.cache/agentpm`), so reinstalls work offline.
- No renames. A skill's frontmatter `name` is authoritative for agent routing;
  rewriting it would break upstream orchestration skills that name their peers.
- MCP definitions come from a package's own `.mcp.json`. The project file is
  `.mcp.json` when present, otherwise `mcp.json`; a new file is `.mcp.json`.
  Global mode never writes MCP servers because no cross-harness global MCP file
  exists.
- Linux is the supported platform for now.

## Development

```sh
cargo fmt --check
cargo clippy -- -D warnings
cargo test
```

No test CI is configured; the release task runs the checks above. Cut a release
with:

```sh
mise run release X.Y.Z
```

The task verifies the worktree and tags, bumps `Cargo.toml`, `Cargo.lock`, and
the README install pin, runs the checks, commits `chore(release): X.Y.Z`, and
tags `vX.Y.Z`. It never pushes; publish the branch and tag separately as
printed.

## Licence

MIT.
