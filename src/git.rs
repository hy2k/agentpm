use anyhow::{bail, Context, Result};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::hash::bytes_sha256;
use crate::util::cache_dir;

pub struct GitCache {
    root: PathBuf,
    /// URLs already fetched or cloned by this instance, so a command that
    /// resolves several refs for one dependency performs one network fetch.
    fetched: RefCell<HashSet<String>>,
}

impl GitCache {
    pub fn new() -> Result<Self> {
        let root = cache_dir()?;
        std::fs::create_dir_all(root.join("repos"))
            .with_context(|| format!("creating {}", root.join("repos").display()))?;
        std::fs::create_dir_all(root.join("checkouts"))
            .with_context(|| format!("creating {}", root.join("checkouts").display()))?;
        Ok(Self {
            root,
            fetched: RefCell::new(HashSet::new()),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn repo_dir(&self, url: &str) -> PathBuf {
        let key = bytes_sha256(url.as_bytes())
            .trim_start_matches("sha256:")
            .chars()
            .take(24)
            .collect::<String>();
        self.root.join("repos").join(key)
    }

    fn ensure_repo(&self, url: &str, offline: bool) -> Result<PathBuf> {
        let dir = self.repo_dir(url);
        let key = url.to_string();
        if dir.join("HEAD").is_file() {
            let already_fetched = self.fetched.borrow().contains(&key);
            if !offline && !already_fetched {
                let git_dir = dir.display().to_string();
                run_git(
                    None,
                    &[
                        "--git-dir",
                        git_dir.as_str(),
                        "fetch",
                        "--tags",
                        "--force",
                        "--prune",
                        "origin",
                        "+refs/heads/*:refs/heads/*",
                    ],
                )
                .with_context(|| format!("fetching {url}"))?;
                self.fetched.borrow_mut().insert(key);
            }
            return Ok(dir);
        }
        if offline {
            bail!("offline and no cached repository for {url}");
        }
        let parent = dir.parent().expect("repo dir has parent");
        let tmp = parent.join(format!("clone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let tmp_str = tmp.display().to_string();
        run_git(None, &["clone", "--bare", "--quiet", url, tmp_str.as_str()])
            .with_context(|| format!("cloning {url}"))?;
        std::fs::rename(&tmp, &dir).with_context(|| format!("installing cache for {url}"))?;
        self.fetched.borrow_mut().insert(key);
        Ok(dir)
    }

    pub fn resolve(&self, url: &str, reference: &str, offline: bool) -> Result<String> {
        let repo = self.ensure_repo(url, offline)?;
        let git_dir = repo.display().to_string();
        let expr = format!("{reference}^{{commit}}");
        let out = run_git(
            None,
            &[
                "--git-dir",
                git_dir.as_str(),
                "rev-parse",
                "--verify",
                expr.as_str(),
            ],
        )
        .with_context(|| format!("resolving '{reference}' in {url}"))?;
        let commit = out.trim().to_string();
        if !is_full_sha(&commit) {
            bail!("git resolved '{reference}' to '{commit}', not a full commit");
        }
        Ok(commit.to_lowercase())
    }

    pub fn checkout(&self, url: &str, commit: &str, offline: bool) -> Result<PathBuf> {
        let repo = self.ensure_repo(url, offline)?;
        let dest = self.root.join("checkouts").join(commit);
        if dest.is_dir() {
            return Ok(dest);
        }
        let tmp = self.root.join("checkouts").join(format!(
            "checkout-{}-{}",
            std::process::id(),
            &commit[..8]
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let repo_str = repo.display().to_string();
        let tmp_str = tmp.display().to_string();
        run_git(
            None,
            &[
                "clone",
                "--quiet",
                "--shared",
                "--no-checkout",
                repo_str.as_str(),
                tmp_str.as_str(),
            ],
        )
        .with_context(|| format!("preparing checkout for {commit}"))?;
        run_git(Some(&tmp), &["checkout", "--quiet", "--detach", commit])
            .with_context(|| format!("checking out {commit}"))?;
        std::fs::rename(&tmp, &dest)
            .with_context(|| format!("installing checkout for {commit}"))?;
        Ok(dest)
    }

    pub fn default_branch_commit(&self, url: &str) -> Result<String> {
        let out = run_git(None, &["ls-remote", "--symref", url, "HEAD"])
            .with_context(|| format!("reading HEAD of {url}"))?;
        let mut branch = None;
        let mut sha = None;
        for line in out.lines() {
            if let Some(rest) = line.strip_prefix("ref: ") {
                if let Some((target, _)) = rest.split_once('\t') {
                    branch = target
                        .strip_prefix("refs/heads/")
                        .map(|name| name.to_string());
                }
            } else if let Some((candidate, head)) = line.split_once('\t') {
                if head.trim() == "HEAD" && is_full_sha(candidate) {
                    sha = Some(candidate.to_lowercase());
                }
            }
        }
        if let Some(name) = branch {
            return self.resolve(url, &name, false);
        }
        sha.with_context(|| format!("cannot resolve default branch of {url}"))
    }

    /// Tags in the cached repository, newest first by version-ish ordering.
    pub fn tags(&self, url: &str, offline: bool) -> Result<Vec<String>> {
        let repo = self.ensure_repo(url, offline)?;
        let git_dir = repo.display().to_string();
        let out = run_git(None, &["--git-dir", git_dir.as_str(), "tag", "--list"])?;
        let mut tags: Vec<String> = out
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        tags.sort_by(|a, b| version_cmp(a, b));
        Ok(tags)
    }

    /// Release tags in version order, oldest first. Prerelease and alias tags
    /// such as `stable` are excluded.
    pub fn release_tags(&self, url: &str, offline: bool) -> Result<Vec<String>> {
        let mut tags = self.tags(url, offline)?;
        tags.retain(|tag| is_release_tag(tag));
        Ok(tags)
    }

    /// Classify a ref by its Git namespace. A tag wins when a branch and a tag
    /// share the name, matching `git rev-parse`'s lookup order.
    pub fn ref_kind(&self, url: &str, reference: &str, offline: bool) -> Result<RefKind> {
        let repo = self.ensure_repo(url, offline)?;
        let git_dir = repo.display().to_string();
        if git_ref_exists(&git_dir, &format!("refs/tags/{reference}"))? {
            return Ok(RefKind::Tag);
        }
        if git_ref_exists(&git_dir, &format!("refs/heads/{reference}"))? {
            return Ok(RefKind::Branch);
        }
        Ok(RefKind::Manual)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    Branch,
    Tag,
    /// A full SHA, a short SHA, or a ref that exists in neither namespace.
    Manual,
}

/// Strict release tags: `v?X.Y.Z` with no prerelease or build suffix. Other
/// tags are moving aliases, not versioned releases.
pub fn is_release_tag(value: &str) -> bool {
    let value = value.strip_prefix('v').unwrap_or(value);
    let mut parts = value.split('.');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(major), Some(minor), Some(patch), None) => [major, minor, patch]
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit())),
        _ => false,
    }
}

fn git_ref_exists(git_dir: &str, reference: &str) -> Result<bool> {
    let status = Command::new("git")
        .args([
            "--git-dir",
            git_dir,
            "show-ref",
            "--verify",
            "--quiet",
            reference,
        ])
        .status()
        .context("running git show-ref")?;
    Ok(status.success())
}

pub fn is_full_sha(value: &str) -> bool {
    value.len() == 40 && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let split = |s: &str| -> Vec<String> {
        s.trim_start_matches('v')
            .split(|c: char| !c.is_ascii_digit())
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string())
            .collect()
    };
    let (aa, bb) = (split(a), split(b));
    for (x, y) in aa.iter().zip(bb.iter()) {
        let nx: u64 = x.parse().unwrap_or(0);
        let ny: u64 = y.parse().unwrap_or(0);
        match nx.cmp(&ny) {
            std::cmp::Ordering::Equal => {}
            other => return other,
        }
    }
    aa.len().cmp(&bb.len()).then_with(|| a.cmp(b))
}

fn run_git(cwd: Option<&Path>, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new("git");
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.args(args);
    let output = cmd.output().context("running git")?;
    if !output.status.success() {
        bail!(
            "git failed: {}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Expand `owner/repo` to a github.com URL. URLs, SSH remotes, and local paths
/// pass through unchanged.
pub fn expand_repo_url(url: &str) -> String {
    let value = url.trim().trim_end_matches('/');
    let has_scheme = value.contains("://");
    if value.is_empty()
        || has_scheme
        || value.starts_with("git@")
        || value.starts_with('/')
        || value.starts_with("./")
        || value.starts_with("../")
        || value.starts_with('~')
    {
        return value.to_string();
    }
    let mut parts = value.split('/');
    let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else {
        return value.to_string();
    };
    if owner.is_empty() || repo.is_empty() || owner.contains(':') {
        return value.to_string();
    }
    if repo.ends_with(".git") {
        format!("https://github.com/{owner}/{repo}")
    } else {
        format!("https://github.com/{owner}/{repo}.git")
    }
}

/// `owner/repo` for github.com, otherwise `host/owner/repo`.
pub fn canonical_repo_url(url: &str) -> String {
    let mut value = url.trim().to_string();
    if let Some(rest) = value.strip_prefix("git@") {
        value = rest.replacen(':', "/", 1);
    }
    for prefix in ["https://", "http://", "ssh://", "git://"] {
        if let Some(rest) = value.strip_prefix(prefix) {
            value = rest.to_string();
            break;
        }
    }
    if let Some((_, rest)) = value.split_once('@') {
        value = rest.to_string();
    }
    if let Some(rest) = value.strip_suffix(".git") {
        value = rest.to_string();
    }
    let value = normalize_dot_segments(value.trim_end_matches('/'));
    if let Some(rest) = value.strip_prefix("github.com/") {
        return rest.to_string();
    }
    value
}

/// Resolve `.` and `..` segments lexically so equivalent local paths map
/// to one canonical string.
fn normalize_dot_segments(value: &str) -> String {
    let absolute = value.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in value.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if matches!(parts.last(), Some(last) if *last != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push(part);
                }
            }
            part => parts.push(part),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

/// Stable manifest label for a repository URL: the canonical
/// `owner/repo` (or `host/owner/repo`) slug, lowercased, with runs of
/// non-alphanumerics collapsed to `-`. Owner-qualified labels keep two
/// repositories with the same name from colliding in one manifest.
pub fn dependency_label(url: &str) -> String {
    let canonical = canonical_repo_url(url);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_owner_qualified() {
        assert_eq!(dependency_label("hy2k/skills"), "hy2k-skills");
        assert_eq!(
            dependency_label("https://github.com/hy2k/skills.git"),
            "hy2k-skills"
        );
        assert_eq!(
            dependency_label("git@github.com:Jane-Street/agent_skills.git"),
            "jane-street-agent_skills"
        );
        assert_ne!(
            dependency_label("https://github.com/a/skills"),
            dependency_label("https://github.com/b/skills")
        );
        assert_eq!(dependency_label(""), "dependency");
    }

    #[test]
    fn canonicalises_common_urls() {
        assert_eq!(
            canonical_repo_url("https://github.com/hy2k/agentpm.git"),
            "hy2k/agentpm"
        );
        assert_eq!(
            canonical_repo_url("git@github.com:hy2k/agentpm.git"),
            "hy2k/agentpm"
        );
        assert_eq!(
            canonical_repo_url("https://gitlab.com/a/b"),
            "gitlab.com/a/b"
        );
        assert_eq!(
            canonical_repo_url("/srv/packs/./one/../two/repo"),
            "/srv/packs/two/repo"
        );
    }

    #[test]
    fn recognises_release_tags() {
        for tag in ["v1.2.3", "1.2.3", "v0.0.1"] {
            assert!(is_release_tag(tag), "{tag}");
        }
        for tag in ["stable", "nightly", "lts", "v1.2", "v1.2.3-rc1", "v.1.2.3"] {
            assert!(!is_release_tag(tag), "{tag}");
        }
    }

    #[test]
    fn expands_github_shorthand() {
        assert_eq!(
            expand_repo_url("janestreet/agent_skills"),
            "https://github.com/janestreet/agent_skills.git"
        );
        assert_eq!(
            expand_repo_url("janestreet/agent_skills.git"),
            "https://github.com/janestreet/agent_skills.git"
        );
        for unchanged in [
            "https://github.com/a/b",
            "git@github.com:a/b.git",
            "gitlab.com/a/b",
            "/tmp/a/b",
            "./a/b",
            "../a/b",
            "source",
        ] {
            assert_eq!(expand_repo_url(unchanged), unchanged);
        }
    }

    #[test]
    fn version_order() {
        assert_eq!(
            version_cmp("v1.10.0", "v1.9.0"),
            std::cmp::Ordering::Greater
        );
        assert_eq!(version_cmp("v0.2", "v0.10"), std::cmp::Ordering::Less);
    }
}
