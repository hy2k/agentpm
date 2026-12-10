use anyhow::{bail, Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::git::{canonical_repo_url, GitCache};
use crate::hash::tree_hash;
use crate::layout::Layout;
use crate::lockfile::{DeployedFile, Lock, LockedDependency};
use crate::manifest::{Dependency, Manifest};
use crate::mcp;
use crate::skills::{self, SkillSource};

#[derive(Debug, Default, Clone)]
pub struct InstallOptions {
    pub dry_run: bool,
    pub frozen: bool,
    pub offline: bool,
    pub force: bool,
    /// Adopt existing unrecorded directories (used by `migrate`).
    pub adopt: bool,
}

pub struct InstallReport {
    pub dependencies: usize,
    pub skills: usize,
    pub deployed: usize,
    pub warnings: Vec<String>,
}

pub fn install(layout: &Layout, options: &InstallOptions) -> Result<InstallReport> {
    let manifest = Manifest::load(layout.manifest())?;
    let old_lock = Lock::load(layout.lock())?;
    if options.frozen && old_lock.is_none() {
        bail!("--frozen requires {}", layout.lock().display());
    }
    if layout.is_global() {
        if let Some((label, _)) = manifest.dependencies.iter().find(|(_, dep)| dep.mcp) {
            bail!(
                "global mode has no MCP target: dependency '{label}' sets mcp = true; set mcp = false in the manifest or remove the dependency"
            );
        }
    }
    let mut warnings = Vec::new();
    if let Some(warning) = layout.target_warning(&manifest.target) {
        warnings.push(warning);
    }
    if !options.dry_run && !options.frozen {
        layout.ensure_global_dirs(&manifest.target)?;
    }
    let cache = GitCache::new()?;

    let mut resolved: Vec<(String, Dependency, String)> = Vec::new();
    for (label, dep) in &manifest.dependencies {
        let commit = if options.frozen {
            let locked = old_lock
                .as_ref()
                .and_then(|l| l.dependency(label))
                .with_context(|| format!("--frozen: '{label}' is missing from the lockfile"))?;
            let subset_drift =
                dep.skills.is_some() && locked.skills != normalise_subset(dep.skills.as_deref());
            if locked.git_ref != dep.git_ref || locked.path != dep.path || subset_drift {
                bail!(
                    "--frozen: manifest entry '{label}' differs from the lockfile; run `agentpm install` without --frozen"
                );
            }
            locked.commit.clone()
        } else {
            cache.resolve(&dep.git, &dep.git_ref, options.offline)?
        };
        resolved.push((label.clone(), dep.clone(), commit));
    }

    // Select skills before deploying anything, so collisions fail early.
    let mut selected: Vec<(String, Dependency, String, Vec<SkillSource>)> = Vec::new();
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for (label, dep, commit) in &resolved {
        let checkout = cache.checkout(&dep.git, commit, options.offline)?;
        let skills = skills::select_skills(
            label,
            &dep.git,
            &checkout,
            dep.path.as_deref(),
            dep.skills.as_deref(),
            dep.include.as_deref(),
            dep.exclude.as_deref(),
        )?;
        for skill in &skills {
            if let Some(other) = names.insert(skill.name.clone(), label.clone()) {
                bail!(
                    "skill '{}' is provided by both '{}' and '{}'",
                    skill.name,
                    other,
                    label
                );
            }
        }
        selected.push((label.clone(), dep.clone(), commit.clone(), skills));
    }

    let target = Path::new(&manifest.target);

    if options.frozen {
        verify_frozen(
            &manifest,
            old_lock.as_ref().expect("checked above"),
            &selected,
            &cache,
            options.offline,
        )?;
        let skills = selected.iter().map(|(_, _, _, s)| s.len()).sum();
        for warning in &warnings {
            eprintln!("warning: {warning}");
        }
        return Ok(InstallReport {
            dependencies: selected.len(),
            skills,
            deployed: old_lock
                .as_ref()
                .map(|l| l.deployed_paths().len())
                .unwrap_or(0),
            warnings,
        });
    }

    let mut all_skills = Vec::new();
    for (_, _, _, skills) in &selected {
        all_skills.extend(skills.iter().cloned());
    }

    let deploy = skills::deploy(
        layout.base(),
        target,
        &manifest.local,
        &all_skills,
        old_lock.as_ref(),
        options.force || options.adopt,
        options.dry_run,
    )?;
    warnings.extend(deploy.warnings);

    let mut mcp_deps: Vec<(String, Dependency, std::path::PathBuf)> = Vec::new();
    for (label, dep, commit) in &resolved {
        if dep.mcp {
            let checkout = cache.checkout(&dep.git, commit, options.offline)?;
            mcp_deps.push((label.clone(), dep.clone(), checkout));
        }
    }
    let mcp_sync = if layout.is_global() {
        mcp::McpSync {
            file: String::new(),
            locked: BTreeMap::new(),
            warnings: Vec::new(),
        }
    } else {
        mcp::sync(
            layout.base(),
            &mcp_deps,
            old_lock.as_ref(),
            options.force,
            options.dry_run,
        )?
    };
    warnings.extend(mcp_sync.warnings);

    let mut new_lock = Lock::empty();
    for (label, dep, commit) in &resolved {
        let checkout = cache.checkout(&dep.git, commit, options.offline)?;
        let skills = selected
            .iter()
            .find(|(l, _, _, _)| l == label)
            .map(|(_, _, _, s)| s.clone())
            .unwrap_or_default();
        let mut source_files = Vec::new();
        for skill in &skills {
            for entry in walkdir::WalkDir::new(&skill.dir).sort_by_file_name() {
                let entry = entry?;
                if entry.file_type().is_file() {
                    source_files.push(crate::util::relative_path(&checkout, entry.path())?);
                }
            }
        }
        let tree_hash = tree_hash(&checkout, &source_files)?;
        let deployed: Vec<DeployedFile> = deploy
            .deployed
            .iter()
            .filter(|file| {
                skills.iter().any(|skill| {
                    file.path
                        .starts_with(&format!("{}/{}/", manifest.target, skill.name))
                        || file.path == format!("{}/{}", manifest.target, skill.name)
                })
            })
            .cloned()
            .collect();
        new_lock.dependencies.push(LockedDependency {
            label: label.clone(),
            repo_url: canonical_repo_url(&dep.git),
            path: dep.path.clone(),
            git_ref: dep.git_ref.clone(),
            commit: commit.clone(),
            tree_hash,
            skills: skills.iter().map(|s| s.name.clone()).collect(),
            deployed,
        });
    }
    new_lock.mcp = mcp_sync.locked;
    new_lock.normalise();

    if !options.dry_run {
        let keep: BTreeSet<String> = new_lock.deployed_paths().into_iter().collect();
        if let Some(old) = &old_lock {
            warnings.extend(skills::prune(layout.base(), target, old, &keep, false)?);
        }
        new_lock.save(layout.lock())?;
    } else {
        println!(
            "would install {} dependencies, {} skills, {} MCP servers",
            new_lock.dependencies.len(),
            all_skills.len(),
            new_lock.mcp.len()
        );
    }

    for warning in &warnings {
        eprintln!("warning: {warning}");
    }

    Ok(InstallReport {
        dependencies: new_lock.dependencies.len(),
        skills: all_skills.len(),
        deployed: new_lock.deployed_paths().len(),
        warnings,
    })
}

fn verify_frozen(
    manifest: &Manifest,
    lock: &Lock,
    selected: &[(String, Dependency, String, Vec<SkillSource>)],
    cache: &GitCache,
    offline: bool,
) -> Result<()> {
    for (label, dep, commit, skills) in selected {
        let locked = lock
            .dependency(label)
            .with_context(|| format!("--frozen: '{label}' missing from lockfile"))?;
        if &locked.commit != commit {
            bail!("--frozen: commit for '{label}' differs from the lockfile");
        }
        let mut expected: BTreeMap<String, String> = BTreeMap::new();
        for skill in skills {
            for (relative, sha256) in skills::source_files(skill)? {
                expected.insert(
                    format!("{}/{}/{}", manifest.target, skill.name, relative),
                    sha256,
                );
            }
        }
        let actual: BTreeMap<String, String> = locked
            .deployed
            .iter()
            .map(|file| (file.path.clone(), file.sha256.clone()))
            .collect();
        if expected != actual {
            bail!(
                "--frozen: '{label}' deployment differs from the lockfile; run `agentpm install`"
            );
        }

        let checkout = cache.checkout(&dep.git, commit, offline)?;
        let declared: BTreeMap<String, String> = if dep.mcp {
            mcp::package_servers(&checkout, dep.path.as_deref())?
                .into_iter()
                .map(|(name, server)| (name, mcp::definition_hash(&server)))
                .collect()
        } else {
            BTreeMap::new()
        };
        let locked_servers: BTreeMap<String, String> = lock
            .mcp
            .iter()
            .filter(|(_, entry)| &entry.dependency == label)
            .map(|(name, entry)| (name.clone(), entry.hash.clone()))
            .collect();
        if declared != locked_servers {
            bail!(
                "--frozen: MCP servers for '{label}' differ from the lockfile; run `agentpm install`"
            );
        }
    }
    for dep in &lock.dependencies {
        if !manifest.dependencies.contains_key(&dep.label) {
            bail!(
                "--frozen: '{}' is in the lockfile but not the manifest; run `agentpm install`",
                dep.label
            );
        }
    }
    Ok(())
}

fn normalise_subset(subset: Option<&[String]>) -> Vec<String> {
    let mut values: Vec<String> = subset.unwrap_or(&[]).to_vec();
    values.sort();
    values
}
