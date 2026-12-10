use anyhow::{Context, Result};
use regex::Regex;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

use crate::hash::file_sha256;
use crate::layout::Layout;
use crate::lockfile::Lock;
use crate::manifest::Manifest;
use crate::mcp;
use crate::skills::{frontmatter_description, frontmatter_name};

#[derive(Debug, Default, Serialize)]
pub struct CheckReport {
    pub ok: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn check(layout: &Layout, verbose: bool) -> Result<CheckReport> {
    let manifest = Manifest::load(layout.manifest())?;
    let lock = Lock::load(layout.lock())?.with_context(|| {
        format!(
            "{} is missing; run `agentpm install`",
            layout.lock().display()
        )
    })?;
    let mut report = CheckReport::default();
    if let Some(path) = crate::transaction::pending_journal(layout) {
        report.errors.push(format!(
            "interrupted operation pending ({}); run `agentpm install` to recover",
            path.display()
        ));
    }
    if let Some(warning) = layout.target_warning(&manifest.target) {
        report.warnings.push(warning);
    }
    if layout.is_global() {
        for (label, dep) in &manifest.dependencies {
            if dep.mcp {
                report.errors.push(format!(
                    "'{label}': global mode has no MCP target; set mcp = false"
                ));
            }
        }
    }
    let target = layout.base().join(&manifest.target);
    let mut recorded: BTreeSet<String> = BTreeSet::new();
    let mut known_skills: BTreeSet<String> = manifest.local.iter().cloned().collect();

    for (label, dep) in &manifest.dependencies {
        let Some(locked) = lock.dependency(label) else {
            report
                .errors
                .push(format!("'{label}' is in the manifest but not the lockfile"));
            continue;
        };
        if locked.git_ref != dep.git_ref {
            report.errors.push(format!(
                "'{label}': manifest ref '{}' != lock ref '{}'",
                dep.git_ref, locked.git_ref
            ));
        }
        if locked.path != dep.path {
            report
                .errors
                .push(format!("'{label}': path differs from the lockfile"));
        }
        let expected: BTreeSet<String> =
            dep.skills.clone().unwrap_or_default().into_iter().collect();
        let actual: BTreeSet<String> = locked.skills.iter().cloned().collect();
        if !expected.is_empty() && expected != actual {
            report
                .errors
                .push(format!("'{label}': skill subset differs from the lockfile"));
        }
        known_skills.extend(locked.skills.iter().cloned());
        for file in &locked.deployed {
            recorded.insert(file.path.clone());
            let path = layout.base().join(&file.path);
            if !path.is_file() {
                report
                    .errors
                    .push(format!("{} is recorded but missing", file.path));
                continue;
            }
            let current = file_sha256(&path)?;
            if current != file.sha256 {
                report
                    .errors
                    .push(format!("{} differs from the lockfile hash", file.path));
            }
        }
    }

    for locked in &lock.dependencies {
        if !manifest.dependencies.contains_key(&locked.label) {
            report.errors.push(format!(
                "'{}' is in the lockfile but not the manifest",
                locked.label
            ));
        }
    }

    for name in &manifest.local {
        if !target.join(name).is_dir() {
            report.warnings.push(format!(
                "local skill '{name}' is missing at {}",
                target.join(name).display()
            ));
        }
    }

    let managed_top: BTreeSet<String> = lock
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
    if let Ok(entries) = std::fs::read_dir(&target) {
        for entry in entries.flatten() {
            if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(".agentpm-") {
                continue;
            }
            if !managed_top.contains(&name) && !manifest.local.contains(&name) {
                report.warnings.push(format!(
                    "undeclared directory under {}: {name}",
                    manifest.target
                ));
            }
        }
    }

    // Orphans inside managed skill directories.
    for locked in &lock.dependencies {
        for skill in &locked.skills {
            let dir = target.join(skill);
            if !dir.is_dir() {
                continue;
            }
            for entry in walkdir::WalkDir::new(&dir) {
                let entry = entry?;
                if !entry.file_type().is_file() {
                    continue;
                }
                let rel = crate::util::relative_path(layout.base(), entry.path())?;
                if !recorded.contains(&rel) {
                    report
                        .errors
                        .push(format!("unrecorded file inside a managed skill: {rel}"));
                }
            }
        }
    }

    // Frontmatter.
    let mut skill_dirs: BTreeMap<String, std::path::PathBuf> = BTreeMap::new();
    for locked in &lock.dependencies {
        for skill in &locked.skills {
            skill_dirs.insert(skill.clone(), target.join(skill));
        }
    }
    for name in &manifest.local {
        skill_dirs.insert(name.clone(), target.join(name));
    }
    for (dir_name, dir) in &skill_dirs {
        let skill_md = dir.join("SKILL.md");
        if !skill_md.is_file() {
            continue;
        }
        let name = frontmatter_name(&skill_md);
        let description = frontmatter_description(&skill_md);
        match name {
            None => report
                .errors
                .push(format!("{dir_name}: SKILL.md has no frontmatter name")),
            Some(value) => {
                if value.contains('/') || value.contains('\\') {
                    report.errors.push(format!(
                        "{dir_name}: frontmatter name contains a path separator: {value}"
                    ));
                }
                if &value != dir_name {
                    report.warnings.push(format!(
                        "{dir_name}: frontmatter name '{value}' differs from the directory name"
                    ));
                }
            }
        }
        if description.is_none() {
            report.errors.push(format!(
                "{dir_name}: SKILL.md has no frontmatter description"
            ));
        }
    }

    // Dangling machine-readable references.
    let skill_ref = Regex::new(r"skill://([A-Za-z0-9._-]+)").expect("valid regex");
    let slash_ref = Regex::new(r"/skill:([A-Za-z0-9._-]+)").expect("valid regex");
    let call_ref = Regex::new(r"Skill\(([A-Za-z0-9._-]+)\)").expect("valid regex");
    for dir in skill_dirs.values() {
        for entry in walkdir::WalkDir::new(dir) {
            let entry = entry?;
            if !entry.file_type().is_file() {
                continue;
            }
            if entry.path().extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let text = std::fs::read_to_string(entry.path())?;
            for (pattern, kind) in [
                (&skill_ref, "skill://"),
                (&slash_ref, "/skill:"),
                (&call_ref, "Skill()"),
            ] {
                for capture in pattern.captures_iter(&text) {
                    let name = &capture[1];
                    if !known_skills.contains(name) {
                        report.errors.push(format!(
                            "{}: {kind}{name} names no installed or local skill",
                            entry.path().display()
                        ));
                    }
                }
            }
        }
    }

    // MCP ownership.
    for (name, entry) in &lock.mcp {
        let path = layout.base().join(&entry.file);
        let document = mcp::load_document(&path)?;
        let server = document
            .get("mcpServers")
            .and_then(|v| v.as_object())
            .and_then(|servers| servers.get(name));
        match server {
            None => report.errors.push(format!(
                "MCP server '{name}' is recorded but missing from {}",
                entry.file
            )),
            Some(server) => {
                if mcp::definition_hash(server) != entry.hash {
                    report.warnings.push(format!(
                        "MCP server '{name}' was edited after install; agentpm will not prune it"
                    ));
                }
                if !entry.approved {
                    report.errors.push(format!(
                        "MCP server '{name}' is not approved; run `agentpm approve {name}`"
                    ));
                }
            }
        }
    }

    if verbose {
        // Bare-name references are deliberately warning-only: upstream packs
        // target other clients and name peers loosely.
        let known: Vec<&String> = known_skills.iter().collect();
        for dir in skill_dirs.values() {
            for entry in walkdir::WalkDir::new(dir) {
                let entry = entry?;
                if !entry.file_type().is_file() {
                    continue;
                }
                if entry.path().extension().and_then(|e| e.to_str()) != Some("md") {
                    continue;
                }
                let text = std::fs::read_to_string(entry.path())?;
                for name in &known {
                    if name.len() > 3 && text.contains(name.as_str()) {
                        report.warnings.push(format!(
                            "{}: mentions '{name}' without a skill:// or /skill: reference",
                            entry.path().display()
                        ));
                    }
                }
            }
        }
    }

    report.ok = report.errors.is_empty();
    Ok(report)
}
