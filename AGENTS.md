# Herdr

Terminal runtime for coding agents. This checkout is the **robbarry/herdr**
fork. Work in an isolated branch off `origin/local`. Check `gh auth status`,
`git remote -v` and repository permissions before writing. Use
`gh pr create -R robbarry/herdr --base local`. GitHub defaults to `master`.
Never push directly to either branch, post or push upstream or publish a release.
Fork access grants no [upstream privileges](docs/agents/upstream.md).

## Work and checks

- Run `/land #<issue>` with [ship.toml](.claude/ship.toml). See the
  [fork workflow](docs/agents/fork.md) for grouped changes and rollout.
- Use `just --list`. For a code leaf, export `LAND_TEST_FILTER` with a matching
  test name or module for `just test-one <filter>`. Docs-only changes skip the
  suite. Check links and `git diff --check`.
- Coordinate heavy builds and full suites on Pollux with Coward. Leave the live
  binary, config and default server alone. Use only
  [disposable named sessions](.agents/skills/herdr-throwaway-repro/SKILL.md)
  with inherited `HERDR_*` variables cleared for probes.
- Agree on the commit subject first. Use descriptive lowercase conventional
  commits with a `refs #<issue>` body line. No closing keywords in commits,
  emoji or AI co-author lines.

## Where to work

- `src/app/` and `src/workspace/` own pure state. Separate PTYs from state.
  Compute geometry in `src/ui.rs` before rendering. Keep drawing pure.
  Read [performance rules](docs/agents/development.md#multiplicative-performance-paths)
  before widening per-pane work.
- Shared behavior belongs in `src/server/` and `src/api/`. Presentation stays in
  `src/client/`. [Generation 1 codecs and endpoint contracts](docs/agents/development.md#stable-client-endpoint-contract)
  are frozen. Check both release channels before changing the private wire version.
- Compile-gate OS code in `src/platform/`. No production `unwrap()`.
  Before changing detection, capture bottom-buffer evidence and follow the
  [manifest workflow](docs/agents/development.md#agent-detection-updates).
- See [development](docs/agents/development.md) for refactors, vendored patches,
  Rust conventions and release docs. Keep feature work out of release snapshots,
  changelogs and the stable skill.

Edit this file only when agents must work differently, such as a new command
or a pitfall. Put feature notes and test lists in the PR or searchable docs.
