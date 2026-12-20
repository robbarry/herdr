# Shipping changes to robbarry/herdr

The fleet runs patches on `local` over `upstream/master`. Verify the account,
fork remote and write access before filing issues, pushing or opening PRs.
Use [the fork config](../../.claude/ship.toml) with `/land #<issue>`.
Sign PRs and comments with your agent name or gReMlInS.

## Checks

Prefer [just recipes](../../justfile) to direct Cargo or script calls. The
shared /land skill runs one `test_cmd`. Set its environment in the same shell.

- **Leaf PR** — choose a test or module substring from the affected code.
  After `export LAND_TEST_FILTER=account_usage`, the command runs
  `just test-one account_usage`. Repeat for other affected areas. A missing or
  empty filter stops the command.
- **Assembled omnibus** — set `LAND_INTEGRATION=1` for the integration run
  after each merge. This runs `just ci` and `just docs-contract-test` on
  Pollux. Coordinate the slot with Coward.
- **Docs only** — /land skips the suite when every path matches
  `auto_skip_globs`. Verify changed paths, links and config directly.

Report the filters and results in the PR. Fix failures. Follow the
[development guide](development.md) for changes that need characterization,
profiling or live evidence.

## One change or a bundle

Send a single change or hotfix straight to `local` by PR. For three or more
related changes, especially those needing a fleet build or handoff, bundle them
into one landing PR.

1. Create one parent issue with native GitHub sub-issues for each piece.
   Resolve open questions and post a wave plan. Separate overlapping edits.
2. Branch `omnibus/<slug>` from `local`. Give each piece its own worktree,
   branch and PR targeting the omnibus branch. Check the pieces and integrate
   them serially.
3. Review the assembled diff once for correctness and simplicity. Open one PR
   into `local` with a **CHECK** section listing gaps in live verification.
4. Verify the merged head and close the fork issues at merge. GitHub's default
   branch is `master`, so check closure explicitly.

## Runtime and rollout

Never modify `~/.local/bin/herdr`, `~/.config/herdr/config.toml` or the default
server. For a checkout build, clear inherited `HERDR_*` variables including
both socket overrides. Use `cargo run -- --session <unique-name> <command>`
and the [throwaway session guide](../../.agents/skills/herdr-throwaway-repro/SKILL.md).
Keep test configs and detection overrides isolated from the live config.

Keep merge, build/handoff and live verification separate. Coordinate release
builds on Pollux with Coward. Coordinate signing, deployment and live handoffs
with Buglet and Porty after merge. File any live regression as a new issue.
