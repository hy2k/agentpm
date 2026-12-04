use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use toml_edit::{value, DocumentMut, Item, Table};

use crate::git::expand_repo_url;

pub const MANIFEST_FILE: &str = "agentpm.toml";
pub const LOCK_FILE: &str = "agentpm.lock";
pub const MANIFEST_VERSION: u32 = 1;
pub const DEFAULT_TARGET: &str = ".agents/skills";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Manifest {
    pub version: u32,
    #[serde(default = "default_target")]
    pub target: String,
    #[serde(default)]
    pub local: Vec<String>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, Dependency>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Dependency {
    pub git: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(rename = "ref")]
    pub git_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    /// Strict allowlist of glob patterns relative to each selected skill
    /// directory. When present, only matching files are deployed; `SKILL.md`
    /// is always kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include: Option<Vec<String>>,
    /// Additional glob patterns to omit, relative to each selected skill
    /// directory. Applied after the built-in repository-document denylist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude: Option<Vec<String>>,
    #[serde(default = "default_true")]
    pub mcp: bool,
}

fn default_target() -> String {
    DEFAULT_TARGET.to_string()
}

fn default_true() -> bool {
    true
}

impl Manifest {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut manifest: Manifest =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        for dependency in manifest.dependencies.values_mut() {
            dependency.git = expand_repo_url(&dependency.git);
        }
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn exists(path: &Path) -> bool {
        path.is_file()
    }

    pub fn validate(&self) -> Result<()> {
        if self.version != MANIFEST_VERSION {
            bail!(
                "unsupported manifest version {} (expected {})",
                self.version,
                MANIFEST_VERSION
            );
        }
        validate_relative(&self.target, "target")?;
        for name in &self.local {
            validate_skill_name(name)?;
        }
        for (label, dep) in &self.dependencies {
            if label.trim().is_empty() {
                bail!("dependency label must not be empty");
            }
            if dep.git.trim().is_empty() {
                bail!("dependency '{label}' has an empty git URL");
            }
            if dep.git_ref.trim().is_empty() {
                bail!("dependency '{label}' has an empty ref");
            }
            if let Some(path) = &dep.path {
                validate_relative(path, &format!("dependency '{label}' path"))?;
            }
            if let Some(skills) = &dep.skills {
                if skills.is_empty() {
                    bail!("dependency '{label}' has an empty skills list");
                }
                for skill in skills {
                    validate_skill_name(skill)?;
                }
            }
            validate_patterns(label, "include", dep.include.as_deref())?;
            validate_patterns(label, "exclude", dep.exclude.as_deref())?;
        }
        Ok(())
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let text = toml::to_string_pretty(self).context("serialising manifest")?;
        crate::util::atomic_write(path, text.as_bytes())
    }

    /// Add or replace a dependency while preserving comments and ordering of
    /// the rest of the document.
    pub fn edit_upsert(path: &Path, label: &str, dep: &Dependency) -> Result<()> {
        let mut doc: DocumentMut = std::fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?
            .parse()
            .with_context(|| format!("parsing {}", path.display()))?;
        if doc.get("version").is_none() {
            doc["version"] = value(MANIFEST_VERSION as i64);
        }
        let deps = doc
            .entry("dependencies")
            .or_insert(Item::Table(Table::new()))
            .as_table_mut()
            .context("dependencies must be a table")?;
        let mut table = Table::new();
        table["git"] = value(dep.git.clone());
        if let Some(path) = &dep.path {
            table["path"] = value(path.clone());
        }
        table["ref"] = value(dep.git_ref.clone());
        if let Some(skills) = &dep.skills {
            table["skills"] = value(toml_array(skills));
        }
        if let Some(include) = &dep.include {
            table["include"] = value(toml_array(include));
        }
        if let Some(exclude) = &dep.exclude {
            table["exclude"] = value(toml_array(exclude));
        }
        if !dep.mcp {
            table["mcp"] = value(false);
        }
        deps[label] = Item::Table(table);
        crate::util::atomic_write(path, doc.to_string().as_bytes())
    }

    pub fn edit_remove(path: &Path, label: &str) -> Result<bool> {
        let mut doc: DocumentMut = std::fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?
            .parse()
            .with_context(|| format!("parsing {}", path.display()))?;
        let Some(deps) = doc.get_mut("dependencies").and_then(|i| i.as_table_mut()) else {
            return Ok(false);
        };
        let removed = deps.remove(label).is_some();
        if removed {
            crate::util::atomic_write(path, doc.to_string().as_bytes())?;
        }
        Ok(removed)
    }

    pub fn edit_set_ref(path: &Path, label: &str, new_ref: &str) -> Result<()> {
        let mut doc: DocumentMut = std::fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?
            .parse()
            .with_context(|| format!("parsing {}", path.display()))?;
        let deps = doc
            .get_mut("dependencies")
            .and_then(|i| i.as_table_mut())
            .context("manifest has no dependencies table")?;
        let dep = deps
            .get_mut(label)
            .and_then(|i| i.as_table_mut())
            .with_context(|| format!("dependency '{label}' not found"))?;
        dep["ref"] = value(new_ref);
        crate::util::atomic_write(path, doc.to_string().as_bytes())
    }
}

fn toml_array(values: &[String]) -> toml_edit::Array {
    let mut array = toml_edit::Array::new();
    for value in values {
        array.push(value.clone());
    }
    array
}

fn validate_patterns(label: &str, field: &str, patterns: Option<&[String]>) -> Result<()> {
    let Some(patterns) = patterns else {
        return Ok(());
    };
    for pattern in patterns {
        if pattern.trim().is_empty() {
            bail!("dependency '{label}' has an empty {field} pattern");
        }
        if pattern.starts_with('/') || pattern.starts_with('\\') {
            bail!("dependency '{label}' {field} pattern must be relative: {pattern}");
        }
        if pattern
            .split(['/', '\\'])
            .any(|component| component == "..")
        {
            bail!("dependency '{label}' {field} pattern must not contain '..': {pattern}");
        }
        globset::GlobBuilder::new(pattern)
            .literal_separator(true)
            .build()
            .with_context(|| {
                format!("dependency '{label}' has an invalid {field} pattern: {pattern}")
            })?;
    }
    Ok(())
}

pub fn validate_relative(value: &str, what: &str) -> Result<()> {
    if value.starts_with('/') || value.starts_with('\\') {
        bail!("{what} must be relative: {value}");
    }
    for component in value.split(['/', '\\']) {
        if component == ".." {
            bail!("{what} must not contain '..': {value}");
        }
    }
    Ok(())
}

pub fn validate_skill_name(name: &str) -> Result<()> {
    if name.is_empty() {
        bail!("skill name must not be empty");
    }
    if name.contains('/') || name.contains('\\') {
        bail!("skill name must not contain path separators: {name}");
    }
    if name == "." || name == ".." {
        bail!("invalid skill name: {name}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_manifest() {
        let manifest: Manifest = toml::from_str(
            r#"
version = 1

[dependencies.one]
git = "https://example.com/one"
ref = "v1"
"#,
        )
        .unwrap();
        manifest.validate().unwrap();
        assert_eq!(manifest.target, ".agents/skills");
        assert!(manifest.dependencies["one"].mcp);
    }

    #[test]
    fn load_expands_github_shorthand() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(MANIFEST_FILE);
        std::fs::write(
            &path,
            "version = 1\n\n[dependencies.one]\ngit = \"owner/repo\"\nref = \"v1\"\n",
        )
        .unwrap();

        let manifest = Manifest::load(&path).unwrap();
        assert_eq!(
            manifest.dependencies["one"].git,
            "https://github.com/owner/repo.git"
        );
    }

    #[test]
    fn rejects_parent_paths() {
        let manifest: Manifest = toml::from_str(
            r#"
version = 1

[dependencies.one]
git = "https://example.com/one"
path = "../escape"
ref = "v1"
"#,
        )
        .unwrap();
        assert!(manifest.validate().is_err());
    }
}
