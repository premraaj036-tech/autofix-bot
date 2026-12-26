mod linters;

use anyhow::{Context, Result};
use clap::Parser;
use octocrab::Octocrab;
use std::path::PathBuf;
use tracing::{info, warn};

/// autofix-bot: scans the files changed in a pull request, runs the right linter for each
/// language it finds, auto-fixes what it can, and reports back on the PR.
#[derive(Parser, Debug)]
struct Args {
    /// owner/repo, e.g. "premraaj036-tech/autofix-bot". Defaults to $GITHUB_REPOSITORY.
    #[arg(long, env = "GITHUB_REPOSITORY")]
    repo: String,

    /// Pull request number to scan and comment on.
    #[arg(long, env = "PR_NUMBER")]
    pr_number: u64,

    /// GitHub token with permission to read the PR and post comments. Defaults to $GITHUB_TOKEN.
    #[arg(long, env = "GITHUB_TOKEN")]
    github_token: String,

    /// Where the repo is checked out locally (the Action always checks it out before running us).
    #[arg(long, default_value = ".")]
    workdir: PathBuf,
}

/// What we found (and, if possible, fixed) in one file.
struct FileResult {
    path: String,
    language: &'static str,
    checked: bool,
    fixed: bool,
    issues_summary: String,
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

    info!("fetching the list of files changed in PR #{}", args.pr_number);
    let changed_files = octo
        .pulls(owner, repo)
        .list_files(args.pr_number)
        .await
        .context("could not list the pull request's changed files")?;

    let mut results = Vec::new();
    for file in &changed_files {
        let rel_path = PathBuf::from(&file.filename);
        let full_path = args.workdir.join(&rel_path);
        let Some(linter) = linters::linter_for(&rel_path) else {
            continue; // we don't recognize this file's language yet — nothing to do (for now)
        };
        if !full_path.exists() {
            continue; // e.g. the file was deleted in this PR
        }
        if !linters::is_available(linter) {
            warn!("{} would be linted with {}, but it isn't installed on this runner — skipping", file.filename, linter.name);
            continue;
        }

        let file_arg = linter.per_file.then_some(full_path.as_path());
        let check_output = linters::run(linter.check_cmd, file_arg)
            .with_context(|| format!("running {} on {}", linter.name, file.filename))?;
        let had_issues = !check_output.status.success() || !check_output.stdout.is_empty();

        let mut fixed = false;
        if had_issues {
            if let Some(fix_cmd) = linter.fix_cmd {
                let fix_output = linters::run(fix_cmd, file_arg)?;
                fixed = fix_output.status.success();
            }
        }

        results.push(FileResult {
            path: file.filename.clone(),
            language: linter.name,
            checked: true,
            fixed,
            issues_summary: if had_issues {
                format!("{} issue(s) found", count_issues(&check_output.stdout))
            } else {
                "clean".to_string()
            },
        });
    }

    post_summary_comment(&octo, owner, repo, args.pr_number, &results).await?;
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
) -> Result<()> {
    let body = if results.is_empty() {
        "🤖 autofix-bot looked at this PR's changed files but didn't find any languages it currently knows how to lint. \
         (It's still early days — more languages are on the way!)".to_string()
    } else {
        let mut lines = vec!["🤖 **autofix-bot** scanned this PR:\n".to_string()];
        for r in results {
            let status = if r.fixed { "🛠️ auto-fixed" } else if r.checked { "✅ checked" } else { "skipped" };
            lines.push(format!("- `{}` ({}) — {} — {}", r.path, r.language, status, r.issues_summary));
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
