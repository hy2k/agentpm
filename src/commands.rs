use anyhow::{bail, Context, Result};
use std::path::Path;

use crate::check::{check, CheckReport};
use crate::git::{canonical_repo_url, is_full_sha, GitCache};
use crate::install::{install, InstallOptions};
use crate::lockfile::Lock;
use crate::manifest::{Dependency, Manifest};
use crate::mcp;

pub fn cmd_install(
    root: &Path,
    dry_run: bool,
    frozen: bool,
    offline: bool,
    force: bool,
) -> Result<()> {
    let report = install(
        root,
        &InstallOptions {
            dry_run,
            frozen,
            offline,
            force,
            adopt: false,
        },
    )?;
    if !dry_run {
        println!(
            "installed {} dependencies, {} skills, {} managed files",
            report.dependencies, report.skills, report.deployed
        );
    }
    Ok(())
}

pub fn cmd_check(root: &Path, verbose: bool, json: bool) -> Result<CheckReport> {
    let report = check(root, verbose)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        for warning in &report.warnings {
            println!("warning: {warning}");
        }
        for error in &report.errors {
            println!("error: {error}");
        }
        if report.ok {
            println!("ok");
        }
    }
    Ok(report)
}

pub fn cmd_list(root: &Path, json: bool) -> Result<()> {
    let manifest = Manifest::load(root)?;
    let lock = Lock::load(root)?;
    if json {
        let value = serde_json::json!({
            "target": manifest.target,
            "local": manifest.local,
            "dependencies": manifest.dependencies.iter().map(|(label, dep)| {
                let locked = lock.as_ref().and_then(|l| l.dependency(label));
                serde_json::json!({
                    "label": label,
                    "git": dep.git,
                    "ref": dep.git_ref,
                    "commit": locked.map(|l| l.commit.clone()),
                    "skills": locked.map(|l| l.skills.clone()).unwrap_or_default(),
                    "mcp": dep.mcp,
                })
            }).collect::<Vec<_>>(),
            "mcp": lock.as_ref().map(|l| l.mcp.keys().cloned().collect::<Vec<_>>()).unwrap_or_default(),
        });
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }
    println!("target: {}", manifest.target);
    if !manifest.local.is_empty() {
        println!("local: {}", manifest.local.join(", "));
    }
    for (label, dep) in &manifest.dependencies {
        let locked = lock.as_ref().and_then(|l| l.dependency(label));
        println!(
            "\n{label}\n  git: {}\n  ref: {}{}\n  mcp: {}",
            dep.git,
            dep.git_ref,
            locked
                .map(|l| format!("\n  commit: {}", l.commit))
                .unwrap_or_default(),
            if dep.mcp { "enabled" } else { "disabled" }
        );
        if let Some(locked) = locked {
            if !locked.skills.is_empty() {
                println!("  skills: {}", locked.skills.join(", "));
            }
        }
    }
    if let Some(lock) = &lock {
        if !lock.mcp.is_empty() {
            println!("\nMCP servers:");
            for (name, entry) in &lock.mcp {
                println!(
                    "  {name} ({}) — {}",
                    entry.dependency,
                    if entry.approved {
                        "approved"
                    } else {
                        "pending approval"
                    }
                );
            }
        }
    }
    Ok(())
}

pub fn cmd_why(root: &Path, target: &str) -> Result<()> {
    let manifest = Manifest::load(root)?;
    let lock = Lock::load(root)?;
    if let Some(lock) = &lock {
        if let Some(entry) = lock.mcp.get(target) {
            println!(
                "MCP server '{target}' comes from '{}' ({})",
                entry.dependency, entry.file
            );
            return Ok(());
        }
        for dep in &lock.dependencies {
            if dep.deployed.iter().any(|f| f.path == target)
                || dep
                    .deployed
                    .iter()
                    .any(|f| f.path.starts_with(&format!("{target}/")))
            {
                println!("{target} belongs to '{}' ({})", dep.label, dep.git_ref);
                return Ok(());
            }
        }
    }
    for name in &manifest.local {
        let prefix = format!("{}/{name}", manifest.target);
        if target == prefix || target.starts_with(&format!("{prefix}/")) {
            println!("{target} is repo-local ('{name}')");
            return Ok(());
        }
    }
    println!("{target} is not recorded by agentpm");
    Ok(())
}

#[derive(Default)]
pub struct AddOptions {
    pub reference: Option<String>,
    pub path: Option<String>,
    pub skills: Option<Vec<String>>,
    pub include: Option<Vec<String>>,
    pub exclude: Option<Vec<String>>,
    pub no_mcp: bool,
}

pub fn cmd_add(root: &Path, url: &str, options: AddOptions) -> Result<()> {
    let AddOptions {
        reference,
        path,
        skills,
        include,
        exclude,
        no_mcp,
    } = options;
    if !Manifest::exists(root) {
        Manifest {
            version: 1,
            target: ".agents/skills".to_string(),
            local: Vec::new(),
            dependencies: Default::default(),
        }
        .save(root)?;
    }
    let mut manifest = Manifest::load(root)?;
    let label = default_label(url);
    if manifest.dependencies.contains_key(&label) {
        bail!("dependency '{label}' already exists");
    }
    let cache = GitCache::new()?;
    let git_ref = match reference {
        Some(reference) => reference,
        None => cache.default_branch_commit(url)?,
    };
    let dep = Dependency {
        git: url.to_string(),
        path,
        git_ref,
        skills,
        include,
        exclude,
        mcp: !no_mcp,
    };
    manifest.dependencies.insert(label.clone(), dep.clone());
    manifest.validate()?;
    Manifest::edit_upsert(root, &label, &dep)?;
    println!("added '{label}'");
    install(
        root,
        &InstallOptions {
            adopt: false,
            ..InstallOptions::default()
        },
    )?;
    Ok(())
}

pub fn cmd_remove(root: &Path, label: &str) -> Result<()> {
    if !Manifest::edit_remove(root, label)? {
        bail!("dependency '{label}' not found");
    }
    println!("removed '{label}'");
    install(root, &InstallOptions::default())?;
    Ok(())
}

pub fn cmd_update(root: &Path, label: Option<&str>, yes: bool) -> Result<()> {
    let manifest = Manifest::load(root)?;
    let cache = GitCache::new()?;
    let labels: Vec<String> = match label {
        Some(label) => {
            if !manifest.dependencies.contains_key(label) {
                bail!("dependency '{label}' not found");
            }
            vec![label.to_string()]
        }
        None => manifest.dependencies.keys().cloned().collect(),
    };
    let mut changes = Vec::new();
    for label in labels {
        let dep = &manifest.dependencies[&label];
        if is_full_sha(&dep.git_ref) {
            continue;
        }
        let tags = cache.tags(&dep.git, false)?;
        let Some(newest) = tags.last() else {
            continue;
        };
        if newest != &dep.git_ref {
            changes.push((label, dep.git_ref.clone(), newest.clone()));
        }
    }
    if changes.is_empty() {
        println!("everything is up to date");
        return Ok(());
    }
    for (label, old, new) in &changes {
        println!("{label}: {old} -> {new}");
    }
    if !yes {
        println!("re-run with --yes to apply");
        return Ok(());
    }
    for (label, _, new) in &changes {
        Manifest::edit_set_ref(root, label, new)?;
    }
    install(root, &InstallOptions::default())?;
    Ok(())
}

pub fn cmd_outdated(root: &Path) -> Result<()> {
    let manifest = Manifest::load(root)?;
    let cache = GitCache::new()?;
    let mut any = false;
    for (label, dep) in &manifest.dependencies {
        if is_full_sha(&dep.git_ref) {
            continue;
        }
        let tags = cache.tags(&dep.git, false)?;
        if let Some(newest) = tags.last() {
            if newest != &dep.git_ref {
                any = true;
                println!("{label}: {} -> {newest}", dep.git_ref);
            }
        }
    }
    if !any {
        println!("everything is up to date");
    }
    Ok(())
}

pub fn cmd_approve(root: &Path, server: &str, approved: bool) -> Result<()> {
    let mut lock = Lock::load(root)?.context("no lockfile; run `agentpm install` first")?;
    mcp::set_approval(root, &mut lock, server, approved)?;
    lock.save(root)?;
    println!(
        "{} MCP server '{server}'",
        if approved { "approved" } else { "revoked" }
    );
    Ok(())
}

fn default_label(url: &str) -> String {
    let name = canonical_repo_url(url);
    let last = name.rsplit('/').next().unwrap_or("dependency");
    let mut label: String = last
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    while label.ends_with('-') {
        label.pop();
    }
    if label.is_empty() {
        "dependency".to_string()
    } else {
        label
    }
}
