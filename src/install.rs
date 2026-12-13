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

/// Resolved work for one install: the pinned commits, the selected skills,
/// their checkouts, and the dependencies that declare MCP servers. Building a
/// plan performs every read and validation `install` needs before it writes.
pub(crate) struct Plan {
    pub resolved: Vec<(String, Dependency, String)>,
    pub selected: Vec<(String, Dependency, String, Vec<SkillSource>)>,
    pub checkouts: BTreeMap<String, std::path::PathBuf>,
    pub mcp_deps: Vec<(String, Dependency, std::path::PathBuf)>,
    /// Non-fatal findings about the manifest, reported by the command that
    /// ends up applying the plan.
    pub warnings: Vec<String>,
}

pub fn install(layout: &Layout, options: &InstallOptions) -> Result<InstallReport> {
    let manifest = Manifest::load(layout.manifest())?;
    let old_lock = Lock::load(layout.lock())?;
    if options.frozen && old_lock.is_none() {
        bail!("--frozen requires {}", layout.lock().display());
    }
    let cache = GitCache::new()?;
    let planned = plan(layout, &manifest, old_lock.as_ref(), &cache, options)?;
    if options.frozen {
        verify_frozen(
            &manifest,
            old_lock.as_ref().expect("checked above"),
            &planned,
        )?;
        let mut warnings = Vec::new();
        if let Some(warning) = layout.target_warning(&manifest.target) {
            warnings.push(warning);
        }
        for warning in &warnings {
            eprintln!("warning: {warning}");
        }
        return Ok(InstallReport {
            dependencies: planned.selected.len(),
            skills: planned.selected.iter().map(|(_, _, _, s)| s.len()).sum(),
            deployed: old_lock
                .as_ref()
                .map(|l| l.deployed_paths().len())
                .unwrap_or(0),
            warnings,
        });
    }
    if options.dry_run {
        return apply(layout, &manifest, old_lock.as_ref(), &planned, options);
    }
    validate_destinations(
        layout,
        &manifest,
        &planned.selected,
        old_lock.as_ref(),
        options.force || options.adopt,
    )?;
    let moved = managed_hashes(&manifest.target, &planned, old_lock.as_ref())?;
    let (mcp_file, _) = mcp::resolve_file(layout.base());
    let files = [layout.lock().to_path_buf(), mcp_file];
    let transaction = crate::transaction::Transaction::begin(
        layout,
        &manifest.target,
        &moved,
        &files,
        layout.manifest(),
        None,
    )?;
    match apply(layout, &manifest, old_lock.as_ref(), &planned, options) {
        Ok(report) => {
            transaction.commit()?;
            Ok(report)
        }
        Err(error) => {
            transaction.rollback()?;
            Err(error.context("install failed; the previous state was restored"))
        }
    }
}

/// Every managed skill directory that this install may replace, mapped to the
/// hashes of the content the install would write (planned skills) or the hashes
/// recorded in the lock (skills being dropped).
fn managed_hashes(
    target: &str,
    planned: &Plan,
    old_lock: Option<&Lock>,
) -> Result<Vec<(String, BTreeMap<String, String>)>> {
    let mut names: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (_, _, _, skills) in &planned.selected {
        for skill in skills {
            let hashes: BTreeMap<String, String> =
                skills::source_files(skill)?.into_iter().collect();
            names.insert(skill.name.clone(), hashes);
        }
    }
    if let Some(lock) = old_lock {
        for dep in &lock.dependencies {
            for name in &dep.skills {
                names.entry(name.clone()).or_insert_with(|| {
                    let prefix = format!("{target}/{name}/");
                    dep.deployed
                        .iter()
                        .filter(|file| file.path.starts_with(&prefix))
                        .map(|file| (file.path[prefix.len()..].to_string(), file.sha256.clone()))
                        .collect()
                });
            }
        }
    }
    Ok(names.into_iter().collect())
}

/// Resolve every dependency, select its skills, reject name and MCP
/// collisions, and keep the checkouts. No project file is written.
pub(crate) fn plan(
    layout: &Layout,
    manifest: &Manifest,
    old_lock: Option<&Lock>,
    cache: &GitCache,
    options: &InstallOptions,
) -> Result<Plan> {
    if layout.is_global() {
        if let Some((label, _)) = manifest.dependencies.iter().find(|(_, dep)| dep.mcp) {
            bail!(
                "global mode has no MCP target: dependency '{label}' sets mcp = true; set mcp = false in the manifest or remove the dependency"
            );
        }
    }
    let mut planned = Plan {
        resolved: Vec::new(),
        selected: Vec::new(),
        checkouts: BTreeMap::new(),
        mcp_deps: Vec::new(),
        warnings: Vec::new(),
    };
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for (label, dep) in &manifest.dependencies {
        let commit = if options.frozen {
            let locked = old_lock
                .and_then(|lock| lock.dependency(label))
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
            let kind = cache.ref_kind(&dep.git, &dep.git_ref, options.offline)?;
            if kind == crate::git::RefKind::Branch {
                planned.warnings.push(format!(
                    "dependency '{label}' tracks branch '{}'; pin a tag or commit before sharing the tree",
                    dep.git_ref
                ));
            }
            cache.resolve(&dep.git, &dep.git_ref, options.offline)?
        };
        let checkout = cache.checkout(&dep.git, &commit, options.offline)?;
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
        if dep.mcp {
            planned
                .mcp_deps
                .push((label.clone(), dep.clone(), checkout.clone()));
        }
        planned.checkouts.insert(label.clone(), checkout);
        planned
            .resolved
            .push((label.clone(), dep.clone(), commit.clone()));
        planned
            .selected
            .push((label.clone(), dep.clone(), commit, skills));
    }
    if !layout.is_global() {
        mcp::collect_incoming(&planned.mcp_deps)?;
    }
    Ok(planned)
}

/// Reject deploy collisions before any manifest write: a local directory or an
/// existing destination that the lockfile does not record cannot be replaced
/// without `--force`.
pub(crate) fn validate_destinations(
    layout: &Layout,
    manifest: &Manifest,
    selected: &[(String, Dependency, String, Vec<SkillSource>)],
    old_lock: Option<&Lock>,
    force: bool,
) -> Result<()> {
    if force {
        return Ok(());
    }
    let target = Path::new(&manifest.target);
    for (_, _, _, skills) in selected {
        for skill in skills {
            if manifest.local.iter().any(|local| local == &skill.name) {
                bail!(
                    "skill '{}' collides with a local directory; rename it upstream or drop it from the manifest",
                    skill.name
                );
            }
            let destination = layout.base().join(target).join(&skill.name);
            if destination.exists() {
                let recorded = old_lock
                    .map(|lock| skills::recorded_matches(layout.base(), target, lock, &skill.name))
                    .transpose()?
                    .unwrap_or(false);
                if !recorded {
                    bail!(
                        "{} already exists and is not recorded in the lockfile; remove it or pass --force",
                        destination.display()
                    );
                }
            }
        }
    }
    Ok(())
}

/// Deploy a plan, sync MCP servers, prune, and write the lockfile.
pub(crate) fn apply(
    layout: &Layout,
    manifest: &Manifest,
    old_lock: Option<&Lock>,
    planned: &Plan,
    options: &InstallOptions,
) -> Result<InstallReport> {
    let mut warnings = planned.warnings.clone();
    if let Some(warning) = layout.target_warning(&manifest.target) {
        warnings.push(warning);
    }
    if !options.dry_run {
        layout.ensure_global_dirs(&manifest.target)?;
    }
    let target = Path::new(&manifest.target);

    let mut all_skills = Vec::new();
    for (_, _, _, skills) in &planned.selected {
        all_skills.extend(skills.iter().cloned());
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
            &planned.mcp_deps,
            old_lock,
            options.force,
            options.dry_run,
        )?
    };
    warnings.extend(mcp_sync.warnings);

    let deploy = skills::deploy(
        layout.base(),
        target,
        &manifest.local,
        &all_skills,
        old_lock,
        options.force || options.adopt,
        options.dry_run,
    )?;
    warnings.extend(deploy.warnings);

    let mut new_lock = Lock::empty();
    for (label, dep, commit) in &planned.resolved {
        let checkout = planned
            .checkouts
            .get(label)
            .with_context(|| format!("no checkout recorded for '{label}'"))?;
        let skills = planned
            .selected
            .iter()
            .find(|(l, _, _, _)| l == label)
            .map(|(_, _, _, s)| s.clone())
            .unwrap_or_default();
        let mut source_files = Vec::new();
        for skill in &skills {
            for entry in walkdir::WalkDir::new(&skill.dir).sort_by_file_name() {
                let entry = entry?;
                if entry.file_type().is_file() {
                    source_files.push(crate::util::relative_path(checkout, entry.path())?);
                }
            }
        }
        let tree_hash = tree_hash(checkout, &source_files)?;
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
        if let Some(old) = old_lock {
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

fn verify_frozen(manifest: &Manifest, lock: &Lock, planned: &Plan) -> Result<()> {
    for (label, dep, commit, skills) in &planned.selected {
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

        let checkout = planned
            .checkouts
            .get(label)
            .with_context(|| format!("--frozen: no checkout recorded for '{label}'"))?;
        let declared: BTreeMap<String, String> = if dep.mcp {
            mcp::package_servers(checkout, dep.path.as_deref())?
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
