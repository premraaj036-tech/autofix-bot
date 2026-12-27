//! Optional per-repo settings, read from a `.autofix-bot.yml` file at the root of the repo being
//! scanned. Every field is optional and has a sensible default, so a repo that has no such file
//! (or an empty one) behaves exactly as before this existed.

use serde::Deserialize;
use std::path::Path;

/// Which languages to run. If both `enable` and `disable` are set, `enable` wins (only those
/// languages run). If neither is set, every language the bot knows how to lint runs.
#[derive(Debug, Deserialize, Default)]
pub struct LanguagesConfig {
    pub enable: Option<Vec<String>>,
    pub disable: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, Default)]
pub struct Config {
    pub languages: Option<LanguagesConfig>,
    /// Glob patterns (relative to the repo root) for files/paths to never lint, e.g.
    /// `["vendor/**", "**/*.generated.*"]`.
    #[serde(default)]
    pub ignore: Vec<String>,
    /// If true, only report what's wrong — never auto-fix, never commit, never push. A safe way
    /// for a repo to try the bot out before trusting it to push changes.
    #[serde(default)]
    pub dry_run: bool,
    /// How many files in a single run may be sent to Claude for a deep fix. Keeps a huge PR from
    /// running up a large Anthropic API bill in one go. `None` (the default, when the key is
    /// absent) means unlimited.
    pub max_claude_files: Option<usize>,
}

impl Config {
    /// Loads `.autofix-bot.yml` from the repo root, if present. A missing file is not an error —
    /// it just means "use every default". A present-but-invalid file IS reported as an error, so
    /// a typo in the config doesn't silently get ignored.
    pub fn load(workdir: &Path) -> anyhow::Result<Config> {
        let path = workdir.join(".autofix-bot.yml");
        if !path.exists() {
            return Ok(Config::default());
        }
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| anyhow::anyhow!("could not read .autofix-bot.yml: {e}"))?;
        serde_yaml::from_str(&raw)
            .map_err(|e| anyhow::anyhow!("could not parse .autofix-bot.yml: {e}"))
    }

    /// Should this language run, given the repo's `languages:` settings?
    pub fn language_enabled(&self, language: &str) -> bool {
        let Some(languages) = &self.languages else {
            return true;
        };
        if let Some(enable) = &languages.enable {
            return enable.iter().any(|l| l.eq_ignore_ascii_case(language));
        }
        if let Some(disable) = &languages.disable {
            return !disable.iter().any(|l| l.eq_ignore_ascii_case(language));
        }
        true
    }

    /// Should this file be skipped entirely, based on the `ignore:` glob patterns?
    pub fn is_ignored(&self, rel_path: &Path) -> bool {
        self.ignore.iter().any(|pattern| {
            glob::Pattern::new(pattern)
                .map(|p| p.matches_path(rel_path))
                .unwrap_or(false)
        })
    }
}
