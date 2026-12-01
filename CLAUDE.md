# herdr (fork workflow)

Upstream architecture, coding conventions, testing rules and contribution guardrails live in [AGENTS.md](AGENTS.md). Leave `AGENTS.md` untouched so this fork's `local` branch rebases cleanly onto `upstream/master`.

This repository (`robbarry/herdr`) maintains our fleet's local patches on the `local` branch on top of `upstream/master`. Never push fork commits or unrequested implementation PRs to `herdrdev/herdr`.

## Omnibus issue and PR workflow (`/land`)

Bundle multi-piece changes through one omnibus branch and one landing PR into `local` so we avoid repeated fleet builds and server handoffs.

This fork ships [.claude/ship.toml](.claude/ship.toml) so the **`/land`** skill works natively here: invoke `/land #<issue>` (for a leaf issue or an omnibus parent with native GitHub sub-issues) and it reads `base_branch = "local"`, the Herdr-safe `test_cmd`, globs and fork guardrails automatically.

### When to use it
- Use the omnibus pattern for any cluster of 3+ related fixes or features, especially anything requiring a fleet build, signing or live handoff/restart.
- Solo hotfixes and single-change updates still land directly as a single PR into `local`.

### Issues and wave plan
- Open one parent omnibus issue with **native GitHub sub-issues** — one issue per piece. A Markdown checklist in the parent body does not count.
- Settle open questions in the issues before coding and post a short wave plan grouping pieces that can run in parallel.

### Branches, worktrees and piece PRs
- Cut an omnibus branch off `local` (for example `omnibus/<slug>`).
- Give each piece its own branch, dedicated worktree and PR targeting the **omnibus branch** (never `local` or `master`).
- Split pieces that touch overlapping files into separate waves so parallel work stays conflict-free.
- Run builds and tests on each piece PR and again on the assembled omnibus branch after each wave merges in.

### Review and landing
- Run one assembled critic/reviewer pass across the full omnibus branch once all waves are in.
- Open **one PR** from the omnibus branch into `local` with an explicit `CHECK` section listing everything that has not been verified live yet.

### Rollout
- Keep **merge**, **build/handoff** and **live verification** as distinct steps.
- Close the piece sub-issues at merge time.
- If live verification turns up a bug or regression, file a new issue instead of reopening merged pieces.
