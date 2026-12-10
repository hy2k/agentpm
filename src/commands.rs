use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::path::Path;

use crate::check::{check, CheckReport};
use crate::git::{
    canonical_repo_url, dependency_label, expand_repo_url, is_full_sha, is_release_tag, GitCache,
    RefKind,
};
use crate::install::{install, InstallOptions};
use crate::layout::Layout;
use crate::lockfile::Lock;
use crate::manifest::{Dependency, Manifest, DEFAULT_TARGET};
use crate::mcp;

pub fn cmd_install(
    layout: &Layout,
    dry_run: bool,
    frozen: bool,
    offline: bool,
    force: bool,
) -> Result<()> {
    warn_stale_backups(layout);
    let report = install(
        layout,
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

pub fn cmd_check(layout: &Layout, verbose: bool, json: bool) -> Result<CheckReport> {
    let report = check(layout, verbose)?;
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

pub fn cmd_list(layout: &Layout, json: bool) -> Result<()> {
    let manifest = Manifest::load(layout.manifest())?;
    let lock = Lock::load(layout.lock())?;
    if json {
        let value = serde_json::json!({
            "scope": if layout.is_global() { "global" } else { "project" },
            "manifest": layout.manifest(),
            "lock": layout.lock(),
            "base": layout.base(),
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
    if layout.is_global() {
        println!("scope: global");
        println!("manifest: {}", layout.manifest().display());
        println!("lock: {}", layout.lock().display());
        println!("base: {}", layout.base().display());
    }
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

pub fn cmd_why(layout: &Layout, target: &str) -> Result<()> {
    let manifest = Manifest::load(layout.manifest())?;
    let lock = Lock::load(layout.lock())?;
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
    pub force: bool,
    pub dry_run: bool,
}

pub fn cmd_init(layout: &Layout) -> Result<()> {
    if !layout.is_global() {
        bail!("`init` is only available in global mode");
    }
    let target = match Manifest::load(layout.manifest()) {
        Ok(manifest) => manifest.target,
        Err(error) if Manifest::exists(layout.manifest()) => {
            eprintln!("warning: {error:#}; using default target");
            DEFAULT_TARGET.to_string()
        }
        Err(_) => DEFAULT_TARGET.to_string(),
    };
    for dir in layout.global_dirs(&target) {
        let existed = dir.is_dir();
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        println!(
            "{} {}",
            if existed { "exists" } else { "created" },
            dir.display()
        );
    }
    Ok(())
}

pub fn cmd_add(layout: &Layout, url: &str, options: AddOptions) -> Result<()> {
    warn_stale_backups(layout);
    let AddOptions {
        reference,
        path,
        skills,
        include,
        exclude,
        no_mcp,
        force,
        dry_run,
    } = options;
    let url = expand_repo_url(url);
    let existing = if Manifest::exists(layout.manifest()) {
        Some(Manifest::load(layout.manifest())?)
    } else {
        None
    };
    let target = existing
        .as_ref()
        .map(|manifest| manifest.target.clone())
        .unwrap_or_else(|| DEFAULT_TARGET.to_string());
    layout.ensure_global_dirs(&target)?;
    let was_missing = existing.is_none();
    let mut manifest = existing.unwrap_or_else(|| Manifest {
        version: 1,
        target: DEFAULT_TARGET.to_string(),
        local: Vec::new(),
        dependencies: Default::default(),
    });
    let canonical = canonical_repo_url(&url);
    let pinned = manifest
        .dependencies
        .iter()
        .find(|(_, existing)| {
            canonical_repo_url(&existing.git) == canonical && existing.path == path
        })
        .map(|(label, existing)| (label.clone(), existing.clone()));
    let cache = GitCache::new()?;
    let git_ref = match (reference, &pinned) {
        (Some(reference), _) => reference,
        (None, Some((_, existing))) => existing.git_ref.clone(),
        (None, None) => cache.default_branch_commit(&url)?,
    };
    let mcp = if layout.is_global() {
        if !no_mcp {
            let commit = cache.resolve(&url, &git_ref, false)?;
            let checkout = cache.checkout(&url, &commit, false)?;
            let servers = mcp::package_servers(&checkout, path.as_deref())?;
            if !servers.is_empty() {
                bail!(
                    "repository declares MCP servers ({}); pass --no-mcp to ignore them in global mode",
                    servers.keys().cloned().collect::<Vec<_>>().join(", ")
                );
            }
        }
        false
    } else {
        !no_mcp
    };
    let dep = Dependency {
        git: url,
        path,
        git_ref,
        skills,
        include,
        exclude,
        mcp,
    };
    let (label, update) = match pinned {
        Some((label, existing)) if same_pin(&existing, &dep) => {
            println!("dependency '{label}' already exists; skipping");
            return Ok(());
        }
        Some((label, _)) => (label, true),
        None => {
            let base = dependency_label(&dep.git);
            let mut label = base.clone();
            let mut suffix = 2;
            while manifest.dependencies.contains_key(&label) {
                label = format!("{base}-{suffix}");
                suffix += 1;
            }
            (label, false)
        }
    };
    let options = InstallOptions {
        force,
        adopt: false,
        ..InstallOptions::default()
    };
    let mut candidate = manifest.clone();
    candidate.dependencies.insert(label.clone(), dep.clone());
    candidate.validate()?;
    let old_lock = Lock::load(layout.lock())?;
    let planned = crate::install::plan(layout, &candidate, old_lock.as_ref(), &cache, &options)?;
    crate::install::validate_destinations(
        layout,
        &candidate,
        &planned.selected,
        old_lock.as_ref(),
        force,
    )?;
    if dry_run {
        println!("would {} '{label}'", if update { "update" } else { "add" });
        return Ok(());
    }
    let manifest_bytes = std::fs::read(layout.manifest()).ok();
    let lock_bytes = std::fs::read(layout.lock()).ok();
    let (mcp_file, _) = mcp::resolve_file(layout.base());
    let mcp_bytes = std::fs::read(&mcp_file).ok();
    let target = layout.base().join(&manifest.target);
    let backup = layout
        .base()
        .join(format!(".agentpm-backup-{}", std::process::id()));
    let mut moved: Vec<String> = Vec::new();
    for (_, _, _, skills) in &planned.selected {
        for skill in skills {
            let destination = target.join(&skill.name);
            if destination.exists() {
                std::fs::create_dir_all(&backup)?;
                std::fs::rename(&destination, backup.join(&skill.name))?;
                moved.push(skill.name.clone());
            }
        }
    }
    manifest.dependencies.insert(label.clone(), dep.clone());
    let result = (|| -> Result<()> {
        manifest.validate()?;
        if was_missing {
            manifest.save(layout.manifest())?;
        } else {
            Manifest::edit_upsert(layout.manifest(), &label, &dep)?;
        }
        crate::install::apply(layout, &manifest, old_lock.as_ref(), &planned, &options)?;
        Ok(())
    })();
    if let Err(error) = result {
        restore(layout.manifest(), manifest_bytes)?;
        restore(layout.lock(), lock_bytes)?;
        restore(&mcp_file, mcp_bytes)?;
        let mut unrestored = false;
        for (_, _, _, skills) in &planned.selected {
            for skill in skills {
                let destination = target.join(&skill.name);
                let saved = backup.join(&skill.name);
                if saved.exists() {
                    if destination.exists() {
                        if !destination_matches(&destination, skill)? {
                            unrestored = true;
                            continue;
                        }
                        std::fs::remove_dir_all(&destination)?;
                    }
                    std::fs::rename(&saved, &destination)?;
                } else if destination.is_dir() && destination_matches(&destination, skill)? {
                    std::fs::remove_dir_all(&destination)?;
                }
            }
        }
        if backup.is_dir() && !unrestored {
            std::fs::remove_dir_all(&backup)?;
        }
        let message = if unrestored {
            format!(
                "add failed; a destination changed during rollback, backup kept at {}",
                backup.display()
            )
        } else {
            "add failed; the previous state was restored".to_string()
        };
        return Err(error.context(message));
    }
    if backup.is_dir() {
        std::fs::remove_dir_all(&backup)?;
    }
    println!("{} '{label}'", if update { "updated" } else { "added" });
    Ok(())
}

fn warn_stale_backups(layout: &Layout) {
    let Ok(entries) = std::fs::read_dir(layout.base()) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(".agentpm-backup-")
        {
            eprintln!(
                "warning: interrupted add left a backup at {}; restore or remove it",
                entry.path().display()
            );
        }
    }
}

/// True when the directory's files match exactly what deploying the skill would
/// write, so rollback removes only content this add created.
fn destination_matches(destination: &Path, skill: &crate::skills::SkillSource) -> Result<bool> {
    let expected: BTreeMap<String, String> =
        crate::skills::source_files(skill)?.into_iter().collect();
    let mut actual: BTreeMap<String, String> = BTreeMap::new();
    for entry in walkdir::WalkDir::new(destination).sort_by_file_name() {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(destination)
            .with_context(|| format!("relativising {}", entry.path().display()))?
            .to_string_lossy()
            .replace('\\', "/");
        actual.insert(relative, crate::hash::file_sha256(entry.path())?);
    }
    Ok(expected == actual)
}

fn restore(path: &Path, bytes: Option<Vec<u8>>) -> Result<()> {
    match bytes {
        Some(bytes) => crate::util::atomic_write(path, &bytes),
        None => match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() => Ok(()),
            Ok(_) => std::fs::remove_file(path).map_err(Into::into),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        },
    }
}

/// True when two entries pin the same source with the same ref, skill subset,
/// file filters, and MCP toggle. The caller compares the repository and path.
fn same_pin(a: &Dependency, b: &Dependency) -> bool {
    let sorted = |values: &Option<Vec<String>>| {
        values.as_ref().map(|values| {
            let mut values = values.clone();
            values.sort();
            values
        })
    };
    a.git_ref == b.git_ref
        && sorted(&a.skills) == sorted(&b.skills)
        && sorted(&a.include) == sorted(&b.include)
        && sorted(&a.exclude) == sorted(&b.exclude)
        && a.mcp == b.mcp
}

pub fn cmd_remove(layout: &Layout, label: &str) -> Result<()> {
    if !Manifest::edit_remove(layout.manifest(), label)? {
        bail!("dependency '{label}' not found");
    }
    println!("removed '{label}'");
    install(layout, &InstallOptions::default())?;
    Ok(())
}

pub fn cmd_update(layout: &Layout, label: Option<&str>) -> Result<()> {
    let manifest = Manifest::load(layout.manifest())?;
    let old_lock = Lock::load(layout.lock())?;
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
    let mut reports = Vec::new();
    let mut edits = Vec::new();
    let mut refresh = false;
    let mut skipped = Vec::new();
    for label in labels {
        let dep = &manifest.dependencies[&label];
        if is_full_sha(&dep.git_ref) {
            skipped.push(format!("{label}@{}", dep.git_ref));
            continue;
        }
        match cache.ref_kind(&dep.git, &dep.git_ref, false)? {
            RefKind::Manual => skipped.push(format!("{label}@{}", dep.git_ref)),
            RefKind::Tag if is_release_tag(&dep.git_ref) => {
                let tags = cache.release_tags(&dep.git, false)?;
                if let Some(newest) = tags.last() {
                    if newest != &dep.git_ref {
                        reports.push(format!("{label}@{} -> {newest}", dep.git_ref));
                        edits.push((label.clone(), newest.clone()));
                        continue;
                    }
                }
                let target = cache.resolve(&dep.git, &dep.git_ref, false)?;
                if let Some(report) = drift_report(old_lock.as_ref(), &label, &dep.git_ref, &target)
                {
                    reports.push(report);
                    refresh = true;
                }
            }
            RefKind::Tag | RefKind::Branch => {
                let target = cache.resolve(&dep.git, &dep.git_ref, false)?;
                if let Some(report) = drift_report(old_lock.as_ref(), &label, &dep.git_ref, &target)
                {
                    reports.push(report);
                    refresh = true;
                }
            }
        }
    }
    for item in skipped {
        eprintln!("skipped {item}: not a branch or tag");
    }
    if reports.is_empty() {
        println!("everything is up to date");
        return Ok(());
    }
    for report in &reports {
        println!("{report}");
    }
    for (label, new_ref) in &edits {
        Manifest::edit_set_ref(layout.manifest(), label, new_ref)?;
    }
    if !edits.is_empty() || refresh {
        install(layout, &InstallOptions::default())?;
    }
    Ok(())
}

pub fn cmd_outdated(layout: &Layout) -> Result<()> {
    let manifest = Manifest::load(layout.manifest())?;
    let old_lock = Lock::load(layout.lock())?;
    let cache = GitCache::new()?;
    let mut any = false;
    for (label, dep) in &manifest.dependencies {
        if is_full_sha(&dep.git_ref) {
            eprintln!("skipped {label}@{}: not a branch or tag", dep.git_ref);
            continue;
        }
        match cache.ref_kind(&dep.git, &dep.git_ref, false)? {
            RefKind::Manual => eprintln!("skipped {label}@{}: not a branch or tag", dep.git_ref),
            RefKind::Tag if is_release_tag(&dep.git_ref) => {
                let tags = cache.release_tags(&dep.git, false)?;
                if let Some(newest) = tags.last() {
                    if newest != &dep.git_ref {
                        any = true;
                        println!("{label}@{} -> {newest}", dep.git_ref);
                        continue;
                    }
                }
                let target = cache.resolve(&dep.git, &dep.git_ref, false)?;
                if let Some(report) = drift_report(old_lock.as_ref(), label, &dep.git_ref, &target)
                {
                    any = true;
                    println!("{report}");
                }
            }
            RefKind::Tag | RefKind::Branch => {
                let target = cache.resolve(&dep.git, &dep.git_ref, false)?;
                if let Some(report) = drift_report(old_lock.as_ref(), label, &dep.git_ref, &target)
                {
                    any = true;
                    println!("{report}");
                }
            }
        }
    }
    if !any {
        println!("everything is up to date");
    }
    Ok(())
}

fn drift_report(lock: Option<&Lock>, label: &str, reference: &str, target: &str) -> Option<String> {
    let locked = lock.and_then(|lock| lock.dependency(label));
    let old = locked.map(|dep| dep.commit.clone());
    let ref_changed = locked.is_some_and(|dep| dep.git_ref != reference);
    if old.as_deref() == Some(target) && !ref_changed {
        return None;
    }
    if old.as_deref() == Some(target) {
        return Some(format!(
            "{label}: lock ref {} -> {reference}",
            locked.expect("checked above").git_ref
        ));
    }
    Some(commit_report(label, reference, old.as_deref(), target))
}

fn commit_report(label: &str, reference: &str, old: Option<&str>, new: &str) -> String {
    format!(
        "{label}@{reference} ({} -> {})",
        old.map(short_sha).unwrap_or("none"),
        short_sha(new)
    )
}

fn short_sha(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

pub fn cmd_approve(layout: &Layout, server: &str, approved: bool) -> Result<()> {
    let mut lock =
        Lock::load(layout.lock())?.context("no lockfile; run `agentpm install` first")?;
    mcp::set_approval(layout.base(), &mut lock, server, approved)?;
    lock.save(layout.lock())?;
    println!(
        "{} MCP server '{server}'",
        if approved { "approved" } else { "revoked" }
    );
    Ok(())
}
