use anyhow::{bail, Context, Result};
use serde_yaml::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::install::{install, InstallOptions};
use crate::layout::Layout;
use crate::manifest::{Dependency, Manifest, MANIFEST_FILE};

pub struct MigrateOptions {
    pub dry_run: bool,
    pub keep_apm: bool,
}

pub fn migrate(root: &Path, options: &MigrateOptions) -> Result<()> {
    let layout = Layout::project(root);
    let apm_manifest_path = root.join("apm.yml");
    let apm_lock_path = root.join("apm.lock.yaml");
    if !apm_manifest_path.is_file() {
        bail!("apm.yml not found in {}", root.display());
    }
    let apm: Value = serde_yaml::from_str(
        &std::fs::read_to_string(&apm_manifest_path)
            .with_context(|| format!("reading {}", apm_manifest_path.display()))?,
    )
    .context("parsing apm.yml")?;
    let lock: Option<Value> = if apm_lock_path.is_file() {
        Some(
            serde_yaml::from_str(
                &std::fs::read_to_string(&apm_lock_path)
                    .with_context(|| format!("reading {}", apm_lock_path.display()))?,
            )
            .context("parsing apm.lock.yaml")?,
        )
    } else {
        None
    };

    let mut dependencies: BTreeMap<String, Dependency> = BTreeMap::new();
    if let Some(entries) = apm
        .get("dependencies")
        .and_then(|d| d.get("apm"))
        .and_then(Value::as_sequence)
    {
        for entry in entries {
            let git = entry
                .get("git")
                .and_then(Value::as_str)
                .context("apm dependency without git URL")?;
            let reference = entry
                .get("ref")
                .and_then(Value::as_str)
                .context("apm dependency without ref")?;
            let path = entry
                .get("path")
                .and_then(Value::as_str)
                .map(|s| s.to_string());
            let skills = entry
                .get("skills")
                .and_then(Value::as_sequence)
                .map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.to_string())
                        .collect::<Vec<_>>()
                });
            let mut label = label_for(git);
            let mut suffix = 2;
            while dependencies.contains_key(&label) {
                label = format!("{}-{suffix}", label_for(git));
                suffix += 1;
            }
            dependencies.insert(
                label,
                Dependency {
                    git: git.to_string(),
                    path,
                    git_ref: reference.to_string(),
                    skills,
                    include: None,
                    exclude: None,
                    mcp: true,
                },
            );
        }
    }

    let deployed_dirs = managed_top_level_dirs(&lock);
    let target = root.join(".agents/skills");
    let mut local: BTreeSet<String> = BTreeSet::new();
    if let Ok(entries) = std::fs::read_dir(&target) {
        for entry in entries.flatten() {
            if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if !deployed_dirs.contains(&name) && name != ".agentpm-staging" {
                local.insert(name);
            }
        }
    }
    let apm_skills = root.join(".apm/skills");
    if let Ok(entries) = std::fs::read_dir(&apm_skills) {
        for entry in entries.flatten() {
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                let name = entry.file_name().to_string_lossy().into_owned();
                if target.join(&name).is_dir() {
                    if !same_tree(&entry.path(), &target.join(&name)) {
                        eprintln!(
                            "warning: {name} differs between .apm/skills and .agents/skills; keeping the deployed copy"
                        );
                    }
                } else {
                    local.insert(name);
                }
            }
        }
    }

    let manifest = Manifest {
        version: 1,
        target: ".agents/skills".to_string(),
        local: local.iter().cloned().collect(),
        dependencies,
    };
    manifest.validate()?;

    println!("migrate plan:");
    for (label, dep) in &manifest.dependencies {
        println!(
            "  {label}: {} @ {}{}{}",
            dep.git,
            dep.git_ref,
            dep.path
                .as_ref()
                .map(|p| format!(" (path {p})"))
                .unwrap_or_default(),
            dep.skills
                .as_ref()
                .map(|s| format!(" ({} skills)", s.len()))
                .unwrap_or_default()
        );
    }
    if !manifest.local.is_empty() {
        println!("  local: {}", manifest.local.join(", "));
    }

    if options.dry_run {
        println!("dry run: no files written");
        return Ok(());
    }

    manifest.save(layout.manifest())?;
    println!("wrote {MANIFEST_FILE}");

    install(
        &layout,
        &InstallOptions {
            adopt: true,
            ..InstallOptions::default()
        },
    )?;

    if let Some(apm_lock) = &lock {
        cleanup_stale_managed(&layout, apm_lock, &manifest)?;
    }

    if !options.keep_apm {
        cleanup_apm(root)?;
    }
    Ok(())
}

/// Remove directories the APM lock managed that the new lock does not, but only
/// when every file still matches the APM-recorded hash.
fn cleanup_stale_managed(layout: &Layout, apm_lock: &Value, manifest: &Manifest) -> Result<()> {
    let root = layout.base();
    let Some(new_lock) = crate::lockfile::Lock::load(layout.lock())? else {
        return Ok(());
    };
    let target = root.join(&manifest.target);
    let managed: BTreeSet<String> = new_lock
        .dependencies
        .iter()
        .flat_map(|dep| dep.deployed.iter())
        .filter_map(|file| {
            file.path
                .strip_prefix(&format!("{}/", manifest.target))
                .and_then(|rest| rest.split('/').next())
                .map(|name| name.to_string())
        })
        .collect();
    let local: BTreeSet<String> = manifest.local.iter().cloned().collect();
    let hashes = apm_deployed_hashes(apm_lock);
    for (name, files) in apm_managed_dirs(apm_lock) {
        if managed.contains(&name) || local.contains(&name) {
            continue;
        }
        let dir = target.join(&name);
        if !dir.exists() {
            continue;
        }
        let mut intact = true;
        for path in &files {
            let full = root.join(path);
            if full.is_dir() {
                continue;
            }
            let Some(hash) = hashes.get(path) else {
                intact = false;
                break;
            };
            if !full.is_file() || &crate::hash::file_sha256(&full)? != hash {
                intact = false;
                break;
            }
        }
        if intact {
            std::fs::remove_dir_all(&dir)
                .with_context(|| format!("removing stale managed directory {}", dir.display()))?;
            println!("removed stale managed directory {name}");
        } else {
            eprintln!(
                "warning: kept {name}: it was edited after the APM install; remove it by hand"
            );
        }
    }
    Ok(())
}

fn apm_managed_dirs(lock: &Value) -> BTreeMap<String, Vec<String>> {
    let mut dirs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Some(entries) = lock.get("dependencies").and_then(Value::as_sequence) else {
        return dirs;
    };
    for entry in entries {
        if let Some(files) = entry.get("deployed_files").and_then(Value::as_sequence) {
            for file in files.iter().filter_map(Value::as_str) {
                let mut parts = file.split('/');
                if parts.next() == Some(".agents") && parts.next() == Some("skills") {
                    if let Some(name) = parts.next() {
                        if !name.contains('.') {
                            dirs.entry(name.to_string())
                                .or_default()
                                .push(file.to_string());
                        }
                    }
                }
            }
        }
    }
    dirs
}

fn apm_deployed_hashes(lock: &Value) -> BTreeMap<String, String> {
    let mut hashes = BTreeMap::new();
    let Some(entries) = lock.get("dependencies").and_then(Value::as_sequence) else {
        return hashes;
    };
    for entry in entries {
        if let Some(map) = entry
            .get("deployed_file_hashes")
            .and_then(Value::as_mapping)
        {
            for (path, hash) in map {
                if let (Some(path), Some(hash)) = (path.as_str(), hash.as_str()) {
                    hashes.insert(path.to_string(), hash.to_string());
                }
            }
        }
    }
    hashes
}

fn managed_top_level_dirs(lock: &Option<Value>) -> BTreeSet<String> {
    let mut dirs = BTreeSet::new();
    let Some(lock) = lock else {
        return dirs;
    };
    let Some(entries) = lock.get("dependencies").and_then(Value::as_sequence) else {
        return dirs;
    };
    for entry in entries {
        if let Some(files) = entry.get("deployed_files").and_then(Value::as_sequence) {
            for file in files.iter().filter_map(Value::as_str) {
                let mut parts = file.split('/');
                if parts.next() == Some(".agents") && parts.next() == Some("skills") {
                    if let Some(name) = parts.next() {
                        if !name.contains('.') {
                            dirs.insert(name.to_string());
                        }
                    }
                }
            }
        }
    }
    dirs
}

fn cleanup_apm(root: &Path) -> Result<()> {
    for path in ["apm.yml", "apm.lock.yaml"] {
        let full = root.join(path);
        if full.is_file() {
            std::fs::remove_file(&full).with_context(|| format!("removing {}", full.display()))?;
            println!("removed {path}");
        }
    }
    for dir in [".apm", ".apm-local", "apm_modules"] {
        let full = root.join(dir);
        if full.exists() {
            std::fs::remove_dir_all(&full)
                .with_context(|| format!("removing {}", full.display()))?;
            println!("removed {dir}/");
        }
    }
    let mise = root.join("mise.toml");
    if mise.is_file() {
        let mut text = std::fs::read_to_string(&mise)?;
        text = text.replace(
            "setup = \"apm install --only apm\"",
            "setup = \"agentpm install\"",
        );
        text = text.replace("setup = \"apm install\"", "setup = \"agentpm install\"");
        crate::util::atomic_write(&mise, text.as_bytes())?;
        println!("updated mise.toml setup task");
    }
    Ok(())
}

fn same_tree(a: &Path, b: &Path) -> bool {
    let mut left = Vec::new();
    let mut right = Vec::new();
    for entry in walkdir::WalkDir::new(a)
        .sort_by_file_name()
        .into_iter()
        .flatten()
    {
        if entry.file_type().is_file() {
            if let Ok(rel) = entry.path().strip_prefix(a) {
                left.push(rel.to_string_lossy().into_owned());
            }
        }
    }
    for entry in walkdir::WalkDir::new(b)
        .sort_by_file_name()
        .into_iter()
        .flatten()
    {
        if entry.file_type().is_file() {
            if let Ok(rel) = entry.path().strip_prefix(b) {
                right.push(rel.to_string_lossy().into_owned());
            }
        }
    }
    if left != right {
        return false;
    }
    for rel in left {
        let (Ok(x), Ok(y)) = (
            crate::hash::file_sha256(&a.join(&rel)),
            crate::hash::file_sha256(&b.join(&rel)),
        ) else {
            return false;
        };
        if x != y {
            return false;
        }
    }
    true
}

fn label_for(url: &str) -> String {
    let canonical = crate::git::canonical_repo_url(url);
    let mut label: String = canonical
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while label.contains("--") {
        label = label.replace("--", "-");
    }
    let label = label.trim_matches('-').to_string();
    if label.is_empty() {
        "dependency".to_string()
    } else {
        label
    }
}
