use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

use crate::manifest::LOCK_FILE;

pub const LOCK_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Lock {
    pub version: u32,
    #[serde(default, rename = "dependency")]
    pub dependencies: Vec<LockedDependency>,
    #[serde(default)]
    pub mcp: BTreeMap<String, LockedMcp>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LockedDependency {
    pub label: String,
    pub repo_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub commit: String,
    pub tree_hash: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub deployed: Vec<DeployedFile>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DeployedFile {
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LockedMcp {
    pub dependency: String,
    pub file: String,
    pub hash: String,
    pub approved: bool,
}

impl Lock {
    pub fn load(root: &Path) -> Result<Option<Self>> {
        let path = root.join(LOCK_FILE);
        if !path.is_file() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let mut lock: Lock =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        if lock.version != LOCK_VERSION {
            bail!(
                "unsupported lock version {} (expected {})",
                lock.version,
                LOCK_VERSION
            );
        }
        lock.normalise();
        Ok(Some(lock))
    }

    pub fn empty() -> Self {
        Self {
            version: LOCK_VERSION,
            dependencies: Vec::new(),
            mcp: BTreeMap::new(),
        }
    }

    pub fn normalise(&mut self) {
        self.dependencies.sort_by(|a, b| a.label.cmp(&b.label));
        for dep in &mut self.dependencies {
            dep.skills.sort();
            dep.deployed.sort_by(|a, b| a.path.cmp(&b.path));
        }
    }

    pub fn save(&self, root: &Path) -> Result<()> {
        let mut sorted = self.clone();
        sorted.normalise();
        let text = toml::to_string_pretty(&sorted).context("serialising lockfile")?;
        crate::util::atomic_write(&root.join(LOCK_FILE), text.as_bytes())
    }

    pub fn dependency(&self, label: &str) -> Option<&LockedDependency> {
        self.dependencies.iter().find(|d| d.label == label)
    }

    pub fn deployed_paths(&self) -> Vec<String> {
        self.dependencies
            .iter()
            .flat_map(|d| d.deployed.iter().map(|f| f.path.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_sorts() {
        let mut lock = Lock::empty();
        lock.dependencies.push(LockedDependency {
            label: "b".into(),
            repo_url: "example/b".into(),
            path: None,
            git_ref: "v1".into(),
            commit: "0".repeat(40),
            tree_hash: "sha256:00".into(),
            skills: vec!["z".into(), "a".into()],
            deployed: vec![
                DeployedFile {
                    path: "b/z".into(),
                    sha256: "sha256:02".into(),
                },
                DeployedFile {
                    path: "b/a".into(),
                    sha256: "sha256:01".into(),
                },
            ],
        });
        lock.dependencies.push(LockedDependency {
            label: "a".into(),
            repo_url: "example/a".into(),
            path: None,
            git_ref: "v1".into(),
            commit: "1".repeat(40),
            tree_hash: "sha256:03".into(),
            skills: vec![],
            deployed: vec![],
        });
        let text = toml::to_string_pretty(&{
            let mut l = lock.clone();
            l.normalise();
            l
        })
        .unwrap();
        assert!(text.find("label = \"a\"").unwrap() < text.find("label = \"b\"").unwrap());
        let parsed: Lock = toml::from_str(&text).unwrap();
        assert_eq!(parsed.dependencies[1].skills, vec!["a", "z"]);
    }
}
