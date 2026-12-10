use anyhow::{bail, Context, Result};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::git::canonical_repo_url;
use crate::hash::file_sha256;
use crate::lockfile::{DeployedFile, Lock};
use crate::manifest::validate_skill_name;
use crate::util::{copy_dir_filtered, relative_path, remove_empty_parents};

/// Repository metadata that cannot be skill content. Patterns are relative to
/// the selected skill directory, and `*` does not cross `/`.
///
/// Name-based document and media patterns are deliberately absent: a skill may
/// reference `README.md`, `SECURITY.md`, or a root-level image. Omit those with
/// an explicit `exclude` entry instead of guessing by filename.
const DEFAULT_EXCLUDES: &[&str] = &[".github/**", ".gitignore", ".gitattributes"];

#[derive(Debug, Clone)]
pub struct SkillSource {
    pub name: String,
    pub dir: PathBuf,
    pub include: Option<Vec<String>>,
    pub exclude: Vec<String>,
}

struct FileFilter {
    include: Option<GlobSet>,
    exclude: GlobSet,
}

impl FileFilter {
    fn new(include: Option<&[String]>, exclude: &[String]) -> Result<Self> {
        let mut builder = GlobSetBuilder::new();
        for pattern in DEFAULT_EXCLUDES
            .iter()
            .copied()
            .chain(exclude.iter().map(String::as_str))
        {
            let glob = GlobBuilder::new(pattern)
                .literal_separator(true)
                .build()
                .with_context(|| format!("invalid exclude pattern '{pattern}'"))?;
            builder.add(glob);
        }
        let exclude = builder.build().context("building exclude patterns")?;
        let include = match include {
            Some(patterns) => {
                let mut builder = GlobSetBuilder::new();
                for pattern in patterns {
                    let glob = GlobBuilder::new(pattern)
                        .literal_separator(true)
                        .build()
                        .with_context(|| format!("invalid include pattern '{pattern}'"))?;
                    builder.add(glob);
                }
                Some(builder.build().context("building include patterns")?)
            }
            None => None,
        };
        Ok(Self { include, exclude })
    }

    fn allows(&self, relative: &Path) -> bool {
        let relative = relative.to_string_lossy().replace('\\', "/");
        if relative == "SKILL.md" {
            return true;
        }
        if self.exclude.is_match(&relative) {
            return false;
        }
        self.include
            .as_ref()
            .map_or(true, |include| include.is_match(&relative))
    }
}

/// Read the `name:` field from a SKILL.md frontmatter block.
pub fn frontmatter_name(skill_md: &Path) -> Option<String> {
    let text = std::fs::read_to_string(skill_md).ok()?;
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    for line in lines {
        let line = line.trim_end();
        if line.trim() == "---" {
            break;
        }
        if let Some(rest) = line.strip_prefix("name:") {
            let value = rest.trim().trim_matches('"').trim_matches('\'');
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

pub fn frontmatter_description(skill_md: &Path) -> Option<String> {
    let text = std::fs::read_to_string(skill_md).ok()?;
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    for line in lines {
        let line = line.trim_end();
        if line.trim() == "---" {
            break;
        }
        if let Some(rest) = line.strip_prefix("description:") {
            let value = rest.trim().trim_matches('"').trim_matches('\'');
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn repo_name(url: &str) -> String {
    canonical_repo_url(url)
        .rsplit('/')
        .next()
        .unwrap_or("skill")
        .to_string()
}

pub fn select_skills(
    label: &str,
    url: &str,
    checkout: &Path,
    dep_path: Option<&str>,
    subset: Option<&[String]>,
    include: Option<&[String]>,
    exclude: Option<&[String]>,
) -> Result<Vec<SkillSource>> {
    let mut base = match dep_path {
        Some(path) => checkout.join(path),
        None => checkout.to_path_buf(),
    };
    if !base.is_dir() {
        bail!(
            "dependency '{label}': path '{}' does not exist",
            base.display()
        );
    }
    // Plugin repositories keep skills under a conventional subdirectory and
    // often have no apm.yml to say so; probe the common roots.
    if !base.join("SKILL.md").is_file() && child_skills(&base)?.is_empty() {
        for candidate in [
            ".apm/skills",
            ".claude/skills",
            "skills",
            ".agents/skills",
            ".cursor/skills",
        ] {
            let dir = checkout.join(candidate);
            if dir.is_dir() && !child_skills(&dir)?.is_empty() {
                base = dir;
                break;
            }
        }
    }

    let root_skill = base.join("SKILL.md");
    let mut skills = Vec::new();
    if root_skill.is_file() {
        let name = frontmatter_name(&root_skill).unwrap_or_else(|| repo_name(url));
        validate_skill_name(&name)?;
        if let Some(subset) = subset {
            if !subset.iter().any(|s| s == &name) {
                bail!(
                    "dependency '{label}': '{}' is a single skill named '{name}', not one of {subset:?}",
                    url
                );
            }
        }
        skills.push(SkillSource {
            name,
            dir: base.clone(),
            include: None,
            exclude: Vec::new(),
        });
    } else {
        let available = child_skills(&base)?;
        match subset {
            None => skills = available,
            Some(subset) => {
                for name in subset {
                    let found = available
                        .iter()
                        .find(|s| &s.name == name)
                        .with_context(|| {
                            format!("dependency '{label}': skill '{name}' not found")
                        })?;
                    skills.push(found.clone());
                }
            }
        }
    }

    if skills.is_empty() {
        bail!(
            "dependency '{label}': no skills found at {}",
            base.display()
        );
    }
    for skill in &mut skills {
        skill.include = include.map(|patterns| patterns.to_vec());
        skill.exclude = exclude.unwrap_or_default().to_vec();
    }
    Ok(skills)
}

/// Files that `deploy` would copy for one skill, as `(relative path, sha256)`
/// with `/` separators. Exposed so `--frozen` can re-derive the expected
/// deployment from the pinned source without writing anything.
pub fn source_files(skill: &SkillSource) -> Result<Vec<(String, String)>> {
    let filter = FileFilter::new(skill.include.as_deref(), &skill.exclude)
        .with_context(|| format!("building filters for skill '{}'", skill.name))?;
    let mut files = Vec::new();
    for entry in walkdir::WalkDir::new(&skill.dir).sort_by_file_name() {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(&skill.dir)
            .with_context(|| format!("relativising {}", entry.path().display()))?;
        if !filter.allows(relative) {
            continue;
        }
        let relative = relative.to_string_lossy().replace('\\', "/");
        files.push((relative, file_sha256(entry.path())?));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

fn child_skills(base: &Path) -> Result<Vec<SkillSource>> {
    let mut available = Vec::new();
    for entry in std::fs::read_dir(base).with_context(|| format!("reading {}", base.display()))? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let dir = entry.path();
        if dir.join("SKILL.md").is_file() {
            let name = entry.file_name().to_string_lossy().into_owned();
            validate_skill_name(&name)?;
            available.push(SkillSource {
                name,
                dir,
                include: None,
                exclude: Vec::new(),
            });
        }
    }
    available.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(available)
}

pub struct DeployOutcome {
    pub deployed: Vec<DeployedFile>,
    pub warnings: Vec<String>,
}

pub fn deploy(
    root: &Path,
    target: &Path,
    local: &[String],
    skills: &[SkillSource],
    old_lock: Option<&Lock>,
    force: bool,
    dry_run: bool,
) -> Result<DeployOutcome> {
    let target_abs = root.join(target);
    let staging = target_abs.join(format!(".agentpm-staging-{}", std::process::id()));
    if !dry_run {
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging)
            .with_context(|| format!("creating {}", staging.display()))?;
    }

    let warnings = Vec::new();
    for skill in skills {
        if local.iter().any(|o| o == &skill.name) {
            bail!(
                "skill '{}' collides with a local directory; rename it upstream or drop it from the manifest",
                skill.name
            );
        }
        let destination = target_abs.join(&skill.name);
        if dry_run {
            println!(
                "would deploy {} -> {}",
                skill.dir.display(),
                destination.display()
            );
            continue;
        }
        let staged = staging.join(&skill.name);
        let filter = FileFilter::new(skill.include.as_deref(), &skill.exclude)
            .with_context(|| format!("building filters for skill '{}'", skill.name))?;
        copy_dir_filtered(&skill.dir, &staged, |relative| filter.allows(relative))
            .with_context(|| format!("staging skill '{}'", skill.name))?;
        if destination.exists() {
            let recorded = old_lock
                .map(|lock| recorded_matches(root, target, lock, &skill.name))
                .transpose()?
                .unwrap_or(false);
            if !recorded && !force {
                bail!(
                    "{} already exists and is not recorded in {}; pass --force to replace it",
                    destination.display(),
                    crate::manifest::LOCK_FILE
                );
            }
            std::fs::remove_dir_all(&destination)
                .with_context(|| format!("removing {}", destination.display()))?;
        }
        std::fs::rename(&staged, &destination).with_context(|| {
            format!("moving {} into {}", staged.display(), destination.display())
        })?;
    }
    if !dry_run {
        let _ = std::fs::remove_dir_all(&staging);
    }

    let mut deployed = Vec::new();
    if !dry_run {
        for skill in skills {
            let dir = target_abs.join(&skill.name);
            for entry in walkdir::WalkDir::new(&dir).sort_by_file_name() {
                let entry = entry?;
                if entry.file_type().is_file() {
                    let rel = relative_path(root, entry.path())?;
                    let sha = file_sha256(entry.path())?;
                    deployed.push(DeployedFile {
                        path: rel,
                        sha256: sha,
                    });
                }
            }
        }
        deployed.sort_by(|a, b| a.path.cmp(&b.path));
    }
    Ok(DeployOutcome { deployed, warnings })
}

/// True when every file under the managed skill directory matches the lock and
/// the directory has no extra files.
pub(crate) fn recorded_matches(
    root: &Path,
    target: &Path,
    lock: &Lock,
    name: &str,
) -> Result<bool> {
    let prefix = format!("{}/{}/", target.to_string_lossy(), name);
    let recorded: Vec<&DeployedFile> = lock
        .dependencies
        .iter()
        .flat_map(|dep| dep.deployed.iter())
        .filter(|file| file.path.starts_with(&prefix))
        .collect();
    if recorded.is_empty() {
        return Ok(false);
    }
    for file in &recorded {
        let path = root.join(&file.path);
        if !path.is_file() || file_sha256(&path)? != file.sha256 {
            return Ok(false);
        }
    }
    let dir = root.join(target).join(name);
    for entry in walkdir::WalkDir::new(&dir) {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = relative_path(root, entry.path())?;
        if !recorded.iter().any(|file| file.path == rel) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Delete recorded files that the new plan no longer contains, but only while
/// the on-disk hash still matches the lock.
pub fn prune(
    root: &Path,
    target: &Path,
    old_lock: &Lock,
    keep: &BTreeSet<String>,
    dry_run: bool,
) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    let target_abs = root.join(target);
    for path in old_lock.deployed_paths() {
        if keep.contains(&path) {
            continue;
        }
        let abs = root.join(&path);
        if !abs.exists() {
            continue;
        }
        let recorded = old_lock
            .dependencies
            .iter()
            .flat_map(|d| d.deployed.iter())
            .find(|f| f.path == path)
            .map(|f| f.sha256.clone());
        let current = file_sha256(&abs)?;
        if Some(&current) == recorded.as_ref() {
            if dry_run {
                println!("would remove {path}");
            } else {
                std::fs::remove_file(&abs)
                    .with_context(|| format!("removing {}", abs.display()))?;
                if let Some(parent) = abs.parent() {
                    remove_empty_parents(parent, &target_abs);
                }
            }
        } else {
            warnings.push(format!(
                "kept {path}: it was modified after install (lock hash {recorded:?}, disk {current})"
            ));
        }
    }
    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(body.as_bytes()).unwrap();
    }

    #[test]
    fn selects_child_skills_and_subset() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("a/SKILL.md"),
            "---\nname: a\ndescription: A\n---\n",
        );
        write(
            &dir.path().join("b/SKILL.md"),
            "---\nname: b\ndescription: B\n---\n",
        );
        let subset = vec!["b".to_string()];
        let skills = select_skills(
            "x",
            "https://github.com/o/x",
            dir.path(),
            None,
            Some(&subset),
            None,
            None,
        )
        .unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "b");
    }

    #[test]
    fn root_skill_uses_frontmatter_name() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("SKILL.md"),
            "---\nname: custom-name\ndescription: A\n---\n",
        );
        let skills = select_skills(
            "x",
            "https://github.com/o/x",
            dir.path(),
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(skills[0].name, "custom-name");
    }
}
