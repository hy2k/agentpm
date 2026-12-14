use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

use crate::manifest::{DEFAULT_TARGET, LOCK_FILE, MANIFEST_FILE};

/// Where a manifest, its lockfile, and the deployed tree live.
///
/// A project layout roots everything at the project directory. The global
/// layout follows the XDG base directory specification for agentpm's own
/// files while deploying skills into the harness-agnostic store:
///
/// - manifest: `$XDG_CONFIG_HOME/agentpm/agentpm.toml`
/// - lock: `$XDG_STATE_HOME/agentpm/agentpm.lock`
/// - base: `$HOME`; the manifest's relative `target` resolves below it, so
///   the default `.agents/skills` lands in `$HOME/.agents/skills`.
/// - state: `$XDG_STATE_HOME/agentpm`; the operation lock, journals, and
///   backups live here, not in `$HOME`, which a sandbox need not grant.
#[derive(Debug, Clone)]
pub struct Layout {
    manifest: PathBuf,
    lock: PathBuf,
    base: PathBuf,
    state: PathBuf,
    global: bool,
}

impl Layout {
    pub fn project(root: &Path) -> Self {
        Self {
            manifest: root.join(MANIFEST_FILE),
            lock: root.join(LOCK_FILE),
            base: root.to_path_buf(),
            state: root.to_path_buf(),
            global: false,
        }
    }

    pub fn global() -> Result<Self> {
        let home = env_dir("HOME")
            .context("HOME is not set to an absolute path; cannot resolve the global layout")?;
        let config = env_dir("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        let state = env_dir("XDG_STATE_HOME").unwrap_or_else(|| home.join(".local/state"));
        Ok(Self {
            manifest: config.join("agentpm").join(MANIFEST_FILE),
            lock: state.join("agentpm").join(LOCK_FILE),
            base: home,
            state: state.join("agentpm"),
            global: true,
        })
    }

    pub fn manifest(&self) -> &Path {
        &self.manifest
    }

    pub fn lock(&self) -> &Path {
        &self.lock
    }

    pub fn base(&self) -> &Path {
        &self.base
    }

    /// Directory for agentpm's own transient files: the operation lock,
    /// journals, and backups. It is the project root for a project layout and
    /// the XDG state directory for a global one.
    pub fn state(&self) -> &Path {
        &self.state
    }

    pub fn is_global(&self) -> bool {
        self.global
    }

    /// Directories global writes need: the manifest parent, the lock parent,
    /// and the resolved target below `base`. Empty for a project layout.
    pub fn global_dirs(&self, target: &str) -> Vec<PathBuf> {
        if !self.global {
            return Vec::new();
        }
        let mut dirs = Vec::new();
        if let Some(parent) = self.manifest.parent() {
            dirs.push(parent.to_path_buf());
        }
        if let Some(parent) = self.lock.parent() {
            dirs.push(parent.to_path_buf());
        }
        dirs.push(self.base.join(target));
        dirs
    }

    /// Create the global directories that must exist before a write. No-op for
    /// a project layout.
    pub fn ensure_global_dirs(&self, target: &str) -> Result<()> {
        for dir in self.global_dirs(target) {
            std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        Ok(())
    }

    /// Warn when a global target is not the ecosystem default, so harnesses
    /// that read `$HOME/.agents/skills` will not discover it.
    pub fn target_warning(&self, target: &str) -> Option<String> {
        if self.global && target != DEFAULT_TARGET {
            Some(format!(
                "global target '{target}' differs from the default '{DEFAULT_TARGET}'; harnesses that read the default location will not discover these skills"
            ))
        } else {
            None
        }
    }
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}
