# autofix-bot

A GitHub Action, written in Rust, that scans a pull request's changed files, runs the right
linter for whatever language each file is written in, auto-fixes what it safely can, asks Claude to
fix what the linter couldn't, and pushes the result straight back onto the PR's branch (plus a
summary comment explaining what happened to each file).

## Why "any language" is realistic

Writing a static analyzer for every programming language from scratch is a years-long project on
its own. Instead, this bot leans on the linters the community has already built for each language
(clippy for Rust, ruff for Python, ESLint for JS/TS, golangci-lint for Go, and so on — see
[`src/linters.rs`](src/linters.rs) for the full, growing list) and just orchestrates them:
detect the language → run its linter → apply its `--fix` if it has one. Adding a new language is
usually just one more entry in that list, not new analysis code.

## How it works

1. Triggered on a pull request (see [`.github/workflows/example-usage.yml`](.github/workflows/example-usage.yml) for how a repo wires this up).
2. Lists the files changed in that PR via the GitHub API.
3. For each file, looks up its language by extension and checks whether that language's linter is
   installed in this Action's container.
4. Runs the linter's check command; if it reports problems and has a `--fix`-style flag, runs that
   too, then re-checks to see if anything is left.
5. Anything still broken (no auto-fix available, or the auto-fix didn't resolve everything) is sent
   to Claude — the file's content plus the linter's complaint — if an `ANTHROPIC_API_KEY` was
   configured; Claude's rewritten file replaces the original.
6. If any file changed (by a linter's `--fix` or by Claude) and a `test-command` was configured,
   runs it. If it fails, every change from this run is reverted — a bad fix never gets committed.
7. If any file is still changed, commits all of them as `autofix-bot` and pushes straight onto the
   PR's branch.
8. Posts a summary comment on the PR: which files were checked, in what language, and what happened
   to each (clean / auto-fixed / fixed by Claude / needs manual review / reverted because tests failed).

## Setting it up in a repo (not needed in *this* repo)

1. **Settings → Actions → General → Workflow permissions** → select "Read and write permissions".
   Without this, the bot can comment but can't push its fixes.
2. *(Optional, for Phase 4 deep fixes)* **Settings → Secrets and variables → Actions** → add a
   repository secret named `ANTHROPIC_API_KEY`. Without it, files a linter can't auto-fix are just
   flagged "needs manual review" instead of being sent to Claude.
3. *(Optional, recommended, for Phase 5's safety net)* In the workflow file, set `test-command:` to
   however that repo runs its own tests (e.g. `"npm test"`, `"pytest"`, `"cargo test"`). Without it,
   fixes are pushed without being verified against the project's tests first.
4. Copy [`.github/workflows/example-usage.yml`](.github/workflows/example-usage.yml) into that
   repo's own `.github/workflows/` folder.

**Known limitations:**
- Pushing fixes back only works for pull requests from branches in the *same* repository. A PR
  from a fork can't be pushed to by a workflow running with the base repo's token — that's a
  GitHub security restriction, not something this bot can work around. Forked PRs still get the
  summary comment either way.
- C# and Swift are registered in [`src/linters.rs`](src/linters.rs) but have no linter installed
  in the Dockerfile — their toolchains (the full .NET SDK; the Swift compiler) are hundreds of MB
  to several GB, which didn't seem worth it for this image. Files in those languages are simply
  skipped for now, same as any tool that isn't installed.
- For ESLint, stylelint, and Checkstyle (which all refuse to run with zero configuration), the
  bundled [`configs/`](configs) folder supplies a small default ruleset as a fallback. A repo with
  its own `eslint.config.js` keeps using that instead; stylelint and Checkstyle, by contrast,
  always get the bundled config for now — a project-specific config for those isn't picked up yet.

## Project status — build phases

- [x] **Phase 1** — skeleton: Action boots, reads the PR, can talk to the GitHub API.
- [x] **Phase 2** — linter integration: detect language, run its linter, apply its own auto-fix, report back.
- [x] **Phase 3** — many languages: the registry lists ~15. Python, JavaScript, and Rust are verified end-to-end on a real PR; Go, Java, C, Ruby, PHP, CSS, and Kotlin now have their linters installed too (not yet each proven on a real PR); TypeScript and C++ share an installed linter with a sibling language (ESLint, clang-tidy) so likely work but aren't separately confirmed; C# and Swift are registered but intentionally not installed (see known limitations below).
- [x] **Phase 4** — deep fixes: issues no linter can auto-fix are sent to Claude, and every fix (linter's or Claude's) gets committed and pushed back to the PR branch.
- [x] **Phase 5** — safety net: if a `test-command` is configured, it's run after fixes and before pushing; a failing test reverts every fix from that run instead of pushing it. Remaining: publish to the GitHub Marketplace.

## Local development

```sh
cargo build
cargo clippy   # the bot lints its own code with its own idea of good practice
cargo test
```

To run it locally against a real PR (useful while developing, before pushing a whole Action run):

```sh
GITHUB_TOKEN=ghp_xxx cargo run -- --repo owner/repo --pr-number 42 --workdir /path/to/local/checkout
```

## Adding a language

Add one entry to the `LINTERS` list in [`src/linters.rs`](src/linters.rs): its name, the file
extensions it owns, the command to check a file, and — if the linter supports it — the command to
fix a file automatically. Then add that linter's install step to the [`Dockerfile`](Dockerfile) so
it's actually present when the Action runs.
