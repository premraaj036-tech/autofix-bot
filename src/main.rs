mod config;
mod linters;

use anyhow::{Context, Result};
use clap::Parser;
use octocrab::Octocrab;
use std::path::{Path, PathBuf};
use std::process::Command;
use tracing::{info, warn};

/// autofix-bot: scans the files changed in a pull request, runs the right linter for each
/// language it finds, auto-fixes what it can, asks Claude to fix what the linter couldn't, and
/// pushes the result back onto the pull request's branch.
#[derive(Parser, Debug)]
struct Args {
    /// owner/repo, e.g. "premraaj036-tech/autofix-bot". Defaults to $GITHUB_REPOSITORY.
    #[arg(long, env = "GITHUB_REPOSITORY")]
    repo: String,

    /// Pull request number to scan and comment on.
    #[arg(long, env = "PR_NUMBER")]
    pr_number: u64,

    /// GitHub token with permission to read the PR, push commits, and post comments.
    #[arg(long, env = "GITHUB_TOKEN")]
    github_token: String,

    /// Anthropic API key. When set, files a linter couldn't fully auto-fix are sent to Claude for
    /// a deeper fix. When not set, those files are just reported as needing manual review.
    #[arg(long, env = "ANTHROPIC_API_KEY")]
    anthropic_api_key: Option<String>,

    /// Shell command that runs this project's own test suite (e.g. "cargo test", "npm test",
    /// "pytest"). When set, it's run after applying fixes but before pushing them: if it fails,
    /// every fix from this run is reverted instead of pushed. When not set, fixes are pushed
    /// without this safety net.
    #[arg(long, env = "TEST_COMMAND")]
    test_command: Option<String>,

    /// Where the repo is checked out locally (the Action always checks it out before running us).
    #[arg(long, default_value = ".")]
    workdir: PathBuf,
}

/// What happened to one changed file.
enum FixStatus {
    /// The linter found nothing wrong.
    Clean,
    /// The linter's own `--fix` resolved everything.
    AutoFixed,
    /// The linter couldn't fully fix it, so Claude rewrote the file.
    ClaudeFixed,
    /// Still has issues: no fixer available, and no Claude key configured (or Claude failed).
    NeedsReview,
    /// A fix was made, but the project's own tests failed afterward, so it was reverted.
    RevertedTestsFailed,
}

/// What we found (and, if possible, fixed) in one file.
struct FileResult {
    path: String,
    language: &'static str,
    status: FixStatus,
    issues_summary: String,
    /// Did this run actually change the file's content? (Used to know which results to flip to
    /// `RevertedTestsFailed` if the post-fix test run fails.)
    modified: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();
    let args = Args::parse();
    let (owner, repo) = args
        .repo
        .split_once('/')
        .context("--repo must look like owner/repo")?;

    let octo = Octocrab::builder()
        .personal_token(args.github_token.clone())
        .build()
        .context("could not build a GitHub API client from GITHUB_TOKEN")?;

    let config = match config::Config::load(&args.workdir) {
        Ok(c) => c,
        Err(e) => {
            warn!("ignoring .autofix-bot.yml ({e:#}) — using default settings for this run");
            config::Config::default()
        }
    };

    info!("fetching the list of files changed in PR #{}", args.pr_number);
    let changed_files = octo
        .pulls(owner, repo)
        .list_files(args.pr_number)
        .await
        .context("could not list the pull request's changed files")?;

    let mut results = Vec::new();
    let mut any_modified = false;
    let mut claude_calls_used = 0usize;

    for file in &changed_files {
        let rel_path = PathBuf::from(&file.filename);
        let full_path = args.workdir.join(&rel_path);
        if config.is_ignored(&rel_path) {
            continue; // repo opted this path out via .autofix-bot.yml's `ignore:` list
        }
        let Some(linter) = linters::linter_for(&rel_path) else {
            continue; // we don't recognize this file's language yet — nothing to do (for now)
        };
        if !config.language_enabled(linter.name) {
            continue; // repo opted this language out via .autofix-bot.yml's `languages:` settings
        }
        if !full_path.exists() {
            continue; // e.g. the file was deleted in this PR
        }
        if !linters::is_available(linter) {
            warn!(
                "{} would be linted with {}, but it isn't installed on this runner — skipping",
                file.filename, linter.name
            );
            continue;
        }

        let file_arg = linter.per_file.then_some(full_path.as_path());

        let initial_check = linters::run(linter.check_cmd, file_arg)
            .with_context(|| format!("running {} on {}", linter.name, file.filename))?;
        let mut had_issues = !initial_check.status.success() || !initial_check.stdout.is_empty();
        let original_issue_count = if had_issues {
            count_issues(&initial_check.stdout)
        } else {
            0
        };

        let mut latest_output = initial_check;
        let mut modified = false;

        if had_issues {
            if let Some(fix_cmd) = linter.fix_cmd {
                let fix_result = linters::run(fix_cmd, file_arg)?;
                if fix_result.status.success() {
                    modified = true;
                    let recheck = linters::run(linter.check_cmd, file_arg).with_context(|| {
                        format!("re-checking {} after auto-fixing", file.filename)
                    })?;
                    had_issues = !recheck.status.success() || !recheck.stdout.is_empty();
                    latest_output = recheck;
                }
            }
        }

        // The cap only means anything when there's actually a Claude key to limit — without one,
        // every unfixable file already says "needs manual review" for the ordinary reason (no
        // key), and blaming that on a file-count cap that never got to do anything would be
        // misleading.
        let claude_limit_reached = args.anthropic_api_key.is_some()
            && matches!(config.max_claude_files, Some(max) if claude_calls_used >= max);

        let status = if !had_issues {
            if modified {
                FixStatus::AutoFixed
            } else {
                FixStatus::Clean
            }
        } else if claude_limit_reached {
            FixStatus::NeedsReview
        } else if let Some(api_key) = &args.anthropic_api_key {
            claude_calls_used += 1;
            match claude_fix(
                api_key,
                linter.name,
                &file.filename,
                &full_path,
                &latest_output.stdout,
            )
            .await
            {
                Ok(()) => {
                    modified = true;
                    FixStatus::ClaudeFixed
                }
                Err(e) => {
                    warn!("Claude could not fix {}: {e:#}", file.filename);
                    FixStatus::NeedsReview
                }
            }
        } else {
            FixStatus::NeedsReview
        };

        if modified {
            any_modified = true;
        }

        let issues_summary = match status {
            FixStatus::Clean => "clean".to_string(),
            FixStatus::AutoFixed => format!("{original_issue_count} issue(s) found, auto-fixed"),
            FixStatus::ClaudeFixed => {
                format!("{original_issue_count} issue(s) found, fixed by Claude")
            }
            FixStatus::NeedsReview if claude_limit_reached => format!(
                "{original_issue_count} issue(s) found, needs manual review — Claude fix skipped \
                 (max_claude_files limit of {} reached for this run)",
                config.max_claude_files.unwrap_or(0)
            ),
            FixStatus::NeedsReview => {
                format!("{original_issue_count} issue(s) found, needs manual review")
            }
            FixStatus::RevertedTestsFailed => {
                unreachable!("only assigned after the post-fix test run, below")
            }
        };

        results.push(FileResult {
            path: file.filename.clone(),
            language: linter.name,
            status,
            issues_summary,
            modified,
        });
    }

    if any_modified {
        if config.dry_run {
            info!("dry-run mode (.autofix-bot.yml): reverting fixes instead of pushing them");
            if let Err(e) = revert_working_tree(&args.workdir) {
                warn!("could not revert the working tree after dry-run: {e:#}");
            }
        } else {
            let tests_ok = match &args.test_command {
                None => true, // no safety net configured — push as-is, same as before Phase 5
                Some(cmd) => match run_tests(&args.workdir, cmd) {
                    Ok(passed) => passed,
                    Err(e) => {
                        warn!(
                            "could not run the test command `{cmd}` ({e:#}) — pushing fixes \
                             without the safety-net check"
                        );
                        true
                    }
                },
            };

            if tests_ok {
                if let Err(e) = commit_and_push(&args.workdir, args.pr_number) {
                    warn!("could not push fixes back to the PR branch: {e:#}");
                }
            } else {
                warn!(
                    "`{}` failed after applying fixes — reverting every change from this run",
                    args.test_command.as_deref().unwrap_or("")
                );
                if let Err(e) = revert_working_tree(&args.workdir) {
                    warn!("could not revert the fixes after the test command failed: {e:#}");
                }
                for r in results.iter_mut() {
                    if r.modified {
                        r.status = FixStatus::RevertedTestsFailed;
                        r.issues_summary = format!(
                            "fix reverted — broke `{}`",
                            args.test_command.as_deref().unwrap_or("the test command")
                        );
                    }
                }
            }
        }
    }

    post_summary_comment(&octo, owner, repo, args.pr_number, &results, config.dry_run).await?;

    if let Err(e) = post_check_run(&octo, owner, repo, args.pr_number, &results, config.dry_run).await {
        // A rich Check Run is a nice-to-have on top of the comment above, which already carries
        // the full result. TEMPORARY DEBUG AID: this run's own console output isn't visible in
        // the Action log, so post the actual error as a PR comment too, instead of only logging
        // it, so it can actually be seen while this feature is being verified.
        warn!("could not create a Check Run for this scan: {e:#}");
        let _ = octo
            .issues(owner, repo)
            .create_comment(
                args.pr_number,
                format!("🧪 debug: creating the Check Run failed: {e:#}"),
            )
            .await;
    }

    Ok(())
}

/// Posts the same results as a GitHub Check Run (shown in the PR's "Checks" tab, alongside
/// everything else that ran), in addition to the plain-text PR comment. Needs the workflow's
/// token to have `checks: write` permission — if it doesn't, this just fails quietly and the
/// PR comment is still there with the full story.
async fn post_check_run(
    octo: &Octocrab,
    owner: &str,
    repo: &str,
    pr_number: u64,
    results: &[FileResult],
    dry_run: bool,
) -> Result<()> {
    use octocrab::params::checks::{CheckRunConclusion, CheckRunOutput, CheckRunStatus};

    let pr = octo
        .pulls(owner, repo)
        .get(pr_number)
        .await
        .context("could not look up the PR to find its head commit")?;
    let head_sha = pr.head.sha;

    let needs_attention = results.iter().any(|r| {
        matches!(
            r.status,
            FixStatus::NeedsReview | FixStatus::RevertedTestsFailed
        )
    });
    let conclusion = if needs_attention {
        CheckRunConclusion::Neutral // advisory, not a hard failure — doesn't block merging by itself
    } else {
        CheckRunConclusion::Success
    };

    let title = if results.is_empty() {
        "No recognized languages in this PR".to_string()
    } else if needs_attention {
        "Some files need manual review".to_string()
    } else {
        "All scanned files are clean or auto-fixed".to_string()
    };

    let dry_run_note = if dry_run {
        "_Dry-run mode: nothing was committed or pushed._\n\n"
    } else {
        ""
    };
    let summary = if results.is_empty() {
        format!("{dry_run_note}No files in this PR matched a language this bot currently lints.")
    } else {
        let mut lines = vec![format!("{dry_run_note}| File | Language | Result |"), "|---|---|---|".to_string()];
        for r in results {
            let status_label = match r.status {
                FixStatus::Clean => "✅ checked",
                FixStatus::AutoFixed => "🛠️ auto-fixed",
                FixStatus::ClaudeFixed => "🧠 fixed by Claude",
                FixStatus::NeedsReview => "⚠️ needs manual review",
                FixStatus::RevertedTestsFailed => "↩️ fix reverted",
            };
            lines.push(format!(
                "| `{}` | {} | {} — {} |",
                r.path, r.language, status_label, r.issues_summary
            ));
        }
        lines.join("\n")
    };

    octo.checks(owner, repo)
        .create_check_run("autofix-bot", head_sha)
        .status(CheckRunStatus::Completed)
        .conclusion(conclusion)
        .output(CheckRunOutput {
            title,
            summary,
            text: None,
            annotations: vec![],
            images: vec![],
        })
        .send()
        .await
        .context("could not create the Check Run")?;
    Ok(())
}

/// Runs the project's own test command. `Ok(true)` means it passed, `Ok(false)` means it ran and
/// failed, `Err` means we couldn't even run it (bad command, missing shell, etc.).
fn run_tests(workdir: &Path, test_command: &str) -> Result<bool> {
    let status = Command::new("sh")
        .arg("-c")
        .arg(test_command)
        .current_dir(workdir)
        .status()
        .with_context(|| format!("running the test command `{test_command}`"))?;
    Ok(status.success())
}

/// Throws away every uncommitted change in the working tree — used when the post-fix test run
/// fails, so a bad fix never gets committed or pushed.
fn revert_working_tree(workdir: &Path) -> Result<()> {
    let status = Command::new("git")
        .current_dir(workdir)
        .args(["checkout", "--", "."])
        .status()
        .context("running git checkout -- .")?;
    if !status.success() {
        anyhow::bail!("git checkout -- . exited with {status}");
    }
    Ok(())
}

/// Ask Claude to rewrite a file so it resolves the linter's remaining complaints, and write the
/// result back over the original file. The actual commit/push happens later, once per run.
async fn claude_fix(
    api_key: &str,
    language: &str,
    rel_path: &str,
    full_path: &Path,
    lint_output: &[u8],
) -> Result<()> {
    let original = std::fs::read_to_string(full_path)
        .with_context(|| format!("reading {rel_path} to send to Claude"))?;
    let lint_text = String::from_utf8_lossy(lint_output);

    let prompt = format!(
        "You are fixing a {language} source file so it passes its linter.\n\n\
         Linter output describing the problems:\n{lint_text}\n\n\
         Current full contents of `{rel_path}`:\n{original}\n\n\
         Return ONLY the complete corrected file content that should replace this file. \
         Do not include any explanation, commentary, or Markdown code fences — just the raw \
         file content, nothing else."
    );

    let client = reqwest::Client::new();
    let response = client
        .post("https://api.anthropic.com/v1/messages")
        .header("x-api-key", api_key)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .json(&serde_json::json!({
            "model": "claude-sonnet-5",
            "max_tokens": 4096,
            "messages": [{"role": "user", "content": prompt}]
        }))
        .send()
        .await
        .context("calling the Anthropic API")?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        anyhow::bail!("Anthropic API returned {status}: {body}");
    }

    let parsed: serde_json::Value = response
        .json()
        .await
        .context("parsing the Anthropic API's response")?;
    let text = parsed
        .get("content")
        .and_then(|c| c.get(0))
        .and_then(|b| b.get("text"))
        .and_then(|t| t.as_str())
        .context("the Anthropic API's response had no text content")?;

    let cleaned = strip_code_fences(text);
    std::fs::write(full_path, cleaned)
        .with_context(|| format!("writing Claude's fix back to {rel_path}"))?;
    Ok(())
}

/// Claude sometimes wraps its answer in a ```lang fence even when asked not to; strip it off so we
/// never write literal backticks into the file.
fn strip_code_fences(text: &str) -> String {
    let trimmed = text.trim();
    let body = if let Some(rest) = trimmed.strip_prefix("```") {
        let rest = rest.strip_prefix(|c: char| c.is_alphanumeric()).unwrap_or(rest);
        let rest = rest.split_once('\n').map(|(_, r)| r).unwrap_or(rest);
        rest.strip_suffix("```").unwrap_or(rest).trim()
    } else {
        trimmed
    };
    format!("{body}\n")
}

/// Commits every working-tree change (the linters' and Claude's fixes) and pushes it to whatever
/// branch is currently checked out — which, as long as the workflow checked out the PR's own head
/// branch (not GitHub's synthetic merge ref), is the pull request's branch itself.
fn commit_and_push(workdir: &Path, pr_number: u64) -> Result<()> {
    let run_git = |args: &[&str]| -> Result<()> {
        let status = Command::new("git")
            .current_dir(workdir)
            .args(args)
            .status()
            .with_context(|| format!("running git {args:?}"))?;
        if !status.success() {
            anyhow::bail!("git {args:?} exited with {status}");
        }
        Ok(())
    };

    run_git(&["config", "user.name", "autofix-bot"])?;
    run_git(&[
        "config",
        "user.email",
        "autofix-bot@users.noreply.github.com",
    ])?;
    run_git(&["add", "-A"])?;

    let nothing_to_commit = Command::new("git")
        .current_dir(workdir)
        .args(["diff", "--cached", "--quiet"])
        .status()
        .context("checking whether the fixes changed anything")?
        .success();
    if nothing_to_commit {
        info!("fixes didn't change any file's content — nothing to commit");
        return Ok(());
    }

    run_git(&[
        "commit",
        "-m",
        &format!("autofix-bot: automated fixes for PR #{pr_number}"),
    ])?;
    run_git(&["push"])?;
    info!("pushed autofix-bot's fixes to the PR branch");
    Ok(())
}

/// A rough count of how many problems a linter reported, good enough for a summary comment.
/// Most linters' JSON output is either an array of findings, or an object with one key per file
/// whose value is such an array — we don't need to understand every format perfectly here, just
/// well enough to say "looks like N things".
fn count_issues(raw_output: &[u8]) -> usize {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(raw_output) else {
        return if raw_output.is_empty() { 0 } else { 1 };
    };
    match value {
        serde_json::Value::Array(items) => items.len(),
        serde_json::Value::Object(map) => map
            .values()
            .map(|v| if let serde_json::Value::Array(a) = v { a.len() } else { 1 })
            .sum(),
        _ => 1,
    }
}

async fn post_summary_comment(
    octo: &Octocrab,
    owner: &str,
    repo: &str,
    pr_number: u64,
    results: &[FileResult],
    dry_run: bool,
) -> Result<()> {
    let dry_run_banner = if dry_run {
        "🧪 **Dry-run mode** (set via `.autofix-bot.yml`) — this only reports what was found. \
         No fixes were committed or pushed.\n\n"
    } else {
        ""
    };

    let body = if results.is_empty() {
        format!(
            "{dry_run_banner}🤖 autofix-bot looked at this PR's changed files but didn't find any languages it currently knows how to lint. \
             (It's still early days — more languages are on the way!)"
        )
    } else {
        let mut lines = vec![format!("{dry_run_banner}🤖 **autofix-bot** scanned this PR:\n")];
        for r in results {
            let status_label = match r.status {
                FixStatus::Clean => "✅ checked",
                FixStatus::AutoFixed => "🛠️ auto-fixed",
                FixStatus::ClaudeFixed => "🧠 fixed by Claude",
                FixStatus::NeedsReview => "⚠️ needs manual review",
                FixStatus::RevertedTestsFailed => "↩️ fix reverted",
            };
            lines.push(format!(
                "- `{}` ({}) — {} — {}",
                r.path, r.language, status_label, r.issues_summary
            ));
        }
        lines.join("\n")
    };

    octo.issues(owner, repo)
        .create_comment(pr_number, body)
        .await
        .context("could not post the summary comment on the pull request")?;
    info!("posted summary comment on PR #{pr_number}");
    Ok(())
}
