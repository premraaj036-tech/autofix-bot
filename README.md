# autofix-bot

A GitHub Action, written in Rust, that scans a pull request's changed files, runs the right
linter for whatever language each file is written in, auto-fixes what it safely can, and comments
the results back on the PR. Where a linter can only *report* a problem rather than fix it, a later
phase hands that off to Claude to propose a patch.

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
4. Runs the linter's check command; if it reports problems and has a `--fix`-style flag, runs that too.
5. Posts a summary comment on the PR: which files were checked, in what language, and what happened.

## Project status — build phases

- [x] **Phase 1** — skeleton: Action boots, reads the PR, can talk to the GitHub API.
- [x] **Phase 2** — linter integration: detect language, run its linter, apply its own auto-fix, report back.
- [ ] **Phase 3** — many languages: the registry already lists ~15; the goal is broad real-world coverage, added incrementally and tested one at a time.
- [ ] **Phase 4** — deep fixes: for issues no linter can auto-fix, send the code + the problem to Claude and apply the patch it proposes.
- [ ] **Phase 5** — safety net: run the project's own tests after any fix, before committing, and automatically back out a fix that breaks them. Then: publish to the GitHub Marketplace.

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
