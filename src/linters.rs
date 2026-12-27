//! The "any language" trick: instead of writing our own analyzer for every language, we shell out
//! to whichever well-known linter already exists for that language. Each `Linter` below just
//! describes how to recognize files of that language and how to ask its linter to check (and, if
//! possible, auto-fix) them. Adding a new language is usually just adding one more entry here.

use std::path::Path;
use std::process::Command;

/// One language's linter integration.
pub struct Linter {
    /// Human-readable name, used in logs and PR comments.
    pub name: &'static str,
    /// File extensions (without the dot) this linter owns.
    pub extensions: &'static [&'static str],
    /// The command to run to CHECK files, in order (program name first).
    /// `{file}` is replaced with the file path.
    pub check_cmd: &'static [&'static str],
    /// The command to run to AUTO-FIX files, if the linter supports it. `None` if it can only
    /// report problems, never fix them itself (those problems go to the Claude-based fixer instead).
    pub fix_cmd: Option<&'static [&'static str]>,
    /// Does `check_cmd` understand `{file}`, or does it scan the whole project itself (and ignore it)?
    pub per_file: bool,
}

/// Every language we know how to lint. This list is meant to grow — that's the whole point of the
/// design. Not every linter below is guaranteed to be installed on a given machine; `is_available`
/// checks that before we ever try to run it.
pub const LINTERS: &[Linter] = &[
    Linter { name: "Rust", extensions: &["rs"], check_cmd: &["cargo", "clippy", "--message-format=json"], fix_cmd: Some(&["cargo", "clippy", "--fix", "--allow-dirty", "--allow-staged"]), per_file: false },
    Linter { name: "Python", extensions: &["py"], check_cmd: &["ruff", "check", "--output-format=json", "{file}"], fix_cmd: Some(&["ruff", "check", "--fix", "{file}"]), per_file: true },
    // JS/TS: `--config` points at a small bundled fallback ruleset, used only when the
    // target repo has no eslint.config.js of its own to pick up instead. ESLint prefers a
    // config file actually present in the directory tree over `--config`, so a repo with its
    // own setup keeps using it.
    Linter { name: "JavaScript", extensions: &["js", "jsx", "mjs", "cjs"], check_cmd: &["eslint", "--no-config-lookup", "--config", "/opt/lint-configs/eslint.config.js", "--format=json", "{file}"], fix_cmd: Some(&["eslint", "--no-config-lookup", "--config", "/opt/lint-configs/eslint.config.js", "--fix", "{file}"]), per_file: true },
    Linter { name: "TypeScript", extensions: &["ts", "tsx"], check_cmd: &["eslint", "--no-config-lookup", "--config", "/opt/lint-configs/eslint.config.js", "--format=json", "{file}"], fix_cmd: Some(&["eslint", "--no-config-lookup", "--config", "/opt/lint-configs/eslint.config.js", "--fix", "{file}"]), per_file: true },
    // v1.61.0's JSON output flag is `--out-format=json` (the `--output.json.path` form is
// from golangci-lint v2's newer config syntax, which this pinned v1 build doesn't understand).
Linter { name: "Go", extensions: &["go"], check_cmd: &["golangci-lint", "run", "--out-format=json"], fix_cmd: Some(&["golangci-lint", "run", "--fix"]), per_file: false },
    Linter { name: "Java", extensions: &["java"], check_cmd: &["checkstyle", "-f", "json", "-c", "/opt/lint-configs/checkstyle.xml", "{file}"], fix_cmd: None, per_file: true },
    // `--checks=*` because clang-tidy's own built-in default (with no `.clang-tidy` file in the
    // repo) enables almost nothing — this bundled default casts a much wider, more useful net.
    Linter { name: "C", extensions: &["c", "h"], check_cmd: &["clang-tidy", "--checks=*", "{file}", "--"], fix_cmd: Some(&["clang-tidy", "--checks=*", "--fix", "{file}", "--"]), per_file: true },
    Linter { name: "C++", extensions: &["cpp", "cc", "cxx", "hpp"], check_cmd: &["clang-tidy", "--checks=*", "{file}", "--"], fix_cmd: Some(&["clang-tidy", "--checks=*", "--fix", "{file}", "--"]), per_file: true },
    Linter { name: "Ruby", extensions: &["rb"], check_cmd: &["rubocop", "--format=json", "{file}"], fix_cmd: Some(&["rubocop", "--autocorrect", "{file}"]), per_file: true },
    Linter { name: "PHP", extensions: &["php"], check_cmd: &["phpcs", "--standard=PSR12", "--report=json", "{file}"], fix_cmd: Some(&["phpcbf", "--standard=PSR12", "{file}"]), per_file: true },
    Linter { name: "Shell", extensions: &["sh", "bash"], check_cmd: &["shellcheck", "--format=json", "{file}"], fix_cmd: None, per_file: true },
    Linter { name: "CSS", extensions: &["css", "scss"], check_cmd: &["stylelint", "--config", "/opt/lint-configs/stylelint.json", "--formatter=json", "{file}"], fix_cmd: Some(&["stylelint", "--config", "/opt/lint-configs/stylelint.json", "--fix", "{file}"]), per_file: true },
    Linter { name: "C#", extensions: &["cs"], check_cmd: &["dotnet", "format", "--verify-no-changes", "--report", "{file}"], fix_cmd: Some(&["dotnet", "format"]), per_file: false },
    Linter { name: "Swift", extensions: &["swift"], check_cmd: &["swiftlint", "lint", "--reporter", "json", "--path", "{file}"], fix_cmd: Some(&["swiftlint", "--fix", "--path", "{file}"]), per_file: true },
    Linter { name: "Kotlin", extensions: &["kt", "kts"], check_cmd: &["ktlint", "{file}"], fix_cmd: Some(&["ktlint", "-F", "{file}"]), per_file: true },
];

/// Find the linter (if any) responsible for this file, based on its extension.
pub fn linter_for(path: &Path) -> Option<&'static Linter> {
    let ext = path.extension()?.to_str()?;
    LINTERS.iter().find(|l| l.extensions.contains(&ext))
}

/// Is this linter's command actually installed on this machine? We check the first word of
/// `check_cmd` (the program name) with `which`, so we never try to run a tool that isn't there —
/// that file's problems (if any) just fall through to the Claude-based fixer instead.
pub fn is_available(linter: &Linter) -> bool {
    which::which(linter.check_cmd[0]).is_ok()
}

/// Run a linter's command (check or fix) against one file, substituting `{file}` where needed.
/// Returns the command's raw stdout, or an error if it couldn't even be launched.
pub fn run(cmd_template: &[&str], file: Option<&Path>) -> anyhow::Result<std::process::Output> {
    let args: Vec<String> = cmd_template
        .iter()
        .skip(1)
        .map(|part| match file {
            Some(f) => part.replace("{file}", &f.to_string_lossy()),
            None => part.to_string(),
        })
        .collect();
    Command::new(cmd_template[0])
        .args(args)
        .output()
        .map_err(|e| anyhow::anyhow!("failed to run {}: {e}", cmd_template[0]))
}
