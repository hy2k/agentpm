use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Fixture {
    _root: tempfile::TempDir,
    project: PathBuf,
    cache: PathBuf,
    home: PathBuf,
    xdg_config: PathBuf,
    xdg_state: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let cache = root.path().join("cache");
        let home = root.path().join("home");
        let xdg_config = root.path().join("xdg-config");
        let xdg_state = root.path().join("xdg-state");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        Self {
            _root: root,
            project,
            cache,
            home,
            xdg_config,
            xdg_state,
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_agentpm"))
            .args(args)
            .current_dir(&self.project)
            .env("AGENTPM_CACHE_DIR", &self.cache)
            .output()
            .expect("running agentpm")
    }

    /// Run with a throwaway HOME and XDG base directories so `agentpm global`
    /// never touches the developer's own store.
    fn run_global(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_agentpm"))
            .args(args)
            .current_dir(&self.project)
            .env("AGENTPM_CACHE_DIR", &self.cache)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", &self.xdg_config)
            .env("XDG_STATE_HOME", &self.xdg_state)
            .output()
            .expect("running agentpm")
    }

    fn write(&self, rel: &str, body: &str) {
        let path = self.project.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .expect("running git");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// A source repository with one skill (`alpha`) and an MCP declaration.
fn source_repo(root: &Path) -> PathBuf {
    let repo = root.join("source");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(repo.join("alpha")).unwrap();
    std::fs::write(
        repo.join("alpha/SKILL.md"),
        "---\nname: alpha\ndescription: Alpha skill\n---\n\nBody.\n",
    )
    .unwrap();
    std::fs::write(repo.join("alpha/README.md"), "repo readme\n").unwrap();
    std::fs::write(repo.join("alpha/SECURITY.md"), "security policy\n").unwrap();
    std::fs::write(repo.join("alpha/screenshot.png"), "image\n").unwrap();
    std::fs::write(repo.join("alpha/notes.md"), "skill notes\n").unwrap();
    std::fs::create_dir_all(repo.join("alpha/agents")).unwrap();
    std::fs::write(
        repo.join("alpha/agents/openai.yaml"),
        "interface:\n  display_name: Alpha\n",
    )
    .unwrap();
    std::fs::create_dir_all(repo.join("alpha/.github")).unwrap();
    std::fs::write(
        repo.join("alpha/.github/copilot-instructions.md"),
        "repo metadata\n",
    )
    .unwrap();
    std::fs::write(
        repo.join(".mcp.json"),
        "{\n  \"mcpServers\": {\n    \"demo\": {\n      \"command\": \"demo-server\"\n    }\n  }\n}\n",
    )
    .unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "initial"]);
    git(&repo, &["tag", "v1.0.0"]);
    repo
}

fn manifest(git_url: &str, mcp: bool) -> String {
    manifest_ref(git_url, "v1.0.0", mcp)
}

fn manifest_ref(git_url: &str, reference: &str, mcp: bool) -> String {
    format!(
        "version = 1\n\n[dependencies.source]\ngit = \"{}\"\nref = \"{}\"\nmcp = {}\n",
        git_url, reference, mcp
    )
}

fn manifest_with_filters(git_url: &str, filters: &str) -> String {
    format!(
        "version = 1\n\n[dependencies.source]\ngit = \"{}\"\nref = \"v1.0.0\"\nmcp = false\n{}",
        git_url, filters
    )
}

#[test]
fn install_check_tamper_and_prune() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    fixture.write(
        "agentpm.toml",
        &manifest(&repo.display().to_string(), false),
    );

    let output = fixture.run(&["install"]);
    assert!(
        output.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fixture
        .project
        .join(".agents/skills/alpha/SKILL.md")
        .is_file());
    assert!(fixture
        .project
        .join(".agents/skills/alpha/notes.md")
        .is_file());
    assert!(fixture
        .project
        .join(".agents/skills/alpha/agents/openai.yaml")
        .is_file());
    assert!(fixture
        .project
        .join(".agents/skills/alpha/README.md")
        .is_file());
    assert!(fixture
        .project
        .join(".agents/skills/alpha/SECURITY.md")
        .is_file());
    assert!(fixture
        .project
        .join(".agents/skills/alpha/screenshot.png")
        .is_file());
    assert!(!fixture
        .project
        .join(".agents/skills/alpha/.github")
        .exists());
    assert!(fixture.project.join("agentpm.lock").is_file());

    let output = fixture.run(&["check"]);
    assert!(
        output.status.success(),
        "check failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    std::fs::write(
        fixture.project.join(".agents/skills/alpha/SKILL.md"),
        "tampered\n",
    )
    .unwrap();
    let output = fixture.run(&["check"]);
    assert!(!output.status.success(), "tamper was not detected");

    // A hand-edited managed file needs --force before it is replaced.
    let output = fixture.run(&["install"]);
    assert!(!output.status.success());
    let output = fixture.run(&["install", "--force"]);
    assert!(output.status.success());
    fixture.write("agentpm.toml", "version = 1\n");
    let output = fixture.run(&["install"]);
    assert!(
        output.status.success(),
        "prune install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!fixture.project.join(".agents/skills/alpha").exists());
}

#[test]
fn frozen_install_reproduces_lock_and_fails_on_manifest_drift() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    fixture.write(
        "agentpm.toml",
        &manifest(&repo.display().to_string(), false),
    );
    let output = fixture.run(&["install"]);
    assert!(
        output.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = fixture.run(&["install", "--frozen"]);
    assert!(
        output.status.success(),
        "--frozen failed on a clean lock: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // Filters that change the deployed file set are drift, too.
    let base = std::fs::read_to_string(fixture.project.join("agentpm.toml")).unwrap();
    fixture.write("agentpm.toml", &format!("{base}include = [\"SKILL.md\"]\n"));
    let output = fixture.run(&["install", "--frozen"]);
    assert!(
        !output.status.success(),
        "--frozen ignored changed include filters"
    );
    fixture.write("agentpm.toml", &base);

    let manifest = std::fs::read_to_string(fixture.project.join("agentpm.toml")).unwrap();
    fixture.write(
        "agentpm.toml",
        &manifest.replace("dependencies.source", "dependencies.upstream"),
    );
    let output = fixture.run(&["install", "--frozen"]);
    assert!(
        !output.status.success(),
        "--frozen ignored a relabelled manifest"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("--frozen"));

    let output = fixture.run(&["install"]);
    assert!(
        output.status.success(),
        "sync install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = fixture.run(&["check"]);
    assert!(output.status.success());

    // A lockfile entry with no manifest entry is drift too.
    fixture.write("agentpm.toml", "version = 1\n");
    let output = fixture.run(&["install", "--frozen"]);
    assert!(
        !output.status.success(),
        "--frozen ignored a lock-only dependency"
    );
}

#[test]
fn add_skips_identical_pins_and_updates_changed_ones() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    let url = repo.display().to_string();
    let manifest_path = fixture.project.join("agentpm.toml");

    let output = fixture.run(&["add", &url, "--ref", "v1.0.0", "--no-mcp"]);
    assert!(
        output.status.success(),
        "add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("added '"));
    let first = std::fs::read_to_string(&manifest_path).unwrap();
    assert_eq!(first.matches("[dependencies.").count(), 1);

    // The same pin is a no-op.
    let output = fixture.run(&["add", &url, "--ref", "v1.0.0", "--no-mcp"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("already exists; skipping"));
    assert_eq!(std::fs::read_to_string(&manifest_path).unwrap(), first);

    // A different skill subset updates the existing entry instead of skipping.
    let output = fixture.run(&[
        "add", &url, "--ref", "v1.0.0", "--skills", "alpha", "--no-mcp",
    ]);
    assert!(
        output.status.success(),
        "subset add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("updated '"));
    let updated = std::fs::read_to_string(&manifest_path).unwrap();
    assert_eq!(updated.matches("[dependencies.").count(), 1);
    assert!(updated.contains("skills = [\"alpha\"]"), "{updated}");
    let lock = agentpm::lockfile::Lock::load(&fixture.project.join("agentpm.lock"))
        .unwrap()
        .unwrap();
    assert!(lock.dependencies.iter().any(|dep| dep.skills == ["alpha"]));

    // Omitting --ref keeps the pinned ref; the pin did not change.
    let output = fixture.run(&["add", &url, "--skills", "alpha", "--no-mcp"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("already exists; skipping"));
    assert!(std::fs::read_to_string(&manifest_path)
        .unwrap()
        .contains("ref = \"v1.0.0\""));

    // An explicit new ref updates the entry.
    let head = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    let output = fixture.run(&["add", &url, "--ref", &head, "--skills", "alpha", "--no-mcp"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("updated '"));
    assert!(std::fs::read_to_string(&manifest_path)
        .unwrap()
        .contains(&format!("ref = \"{head}\"")));

    // A second path from the same repository gets its own suffixed label.
    std::fs::create_dir_all(repo.join("zeta")).unwrap();
    std::fs::write(
        repo.join("zeta/SKILL.md"),
        "---\nname: zeta\ndescription: Zeta skill\n---\n\nBody.\n",
    )
    .unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "add zeta"]);
    let head = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    let output = fixture.run(&["add", &url, "--ref", &head, "--path", "zeta", "--no-mcp"]);
    assert!(
        output.status.success(),
        "second path add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("added '"));
    let manifest = agentpm::manifest::Manifest::load(&manifest_path).expect("reload manifest");
    assert_eq!(manifest.dependencies.len(), 2);
    assert!(
        manifest
            .dependencies
            .keys()
            .any(|label| label.ends_with("-2")),
        "{:?}",
        manifest.dependencies.keys()
    );

    // A colliding skill name fails before the manifest is touched.
    std::fs::create_dir_all(repo.join("omega")).unwrap();
    std::fs::write(
        repo.join("omega/SKILL.md"),
        "---\nname: alpha\ndescription: Name clash\n---\n\nBody.\n",
    )
    .unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "clashing skill"]);
    let head = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    let before = std::fs::read_to_string(&manifest_path).unwrap();
    let output = fixture.run(&["add", &url, "--ref", &head, "--path", "omega", "--no-mcp"]);
    assert!(
        !output.status.success(),
        "colliding skill was added: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("provided by both"));
    assert_eq!(std::fs::read_to_string(&manifest_path).unwrap(), before);

    let output = fixture.run(&["check"]);
    assert!(output.status.success());
}

#[test]
fn add_refuses_unrecorded_destination_before_writing() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    let url = repo.display().to_string();
    fixture.write(".agents/skills/alpha/SKILL.md", "local\n");

    let output = fixture.run(&["add", &url, "--ref", "v1.0.0", "--no-mcp"]);
    assert!(
        !output.status.success(),
        "add accepted an unrecorded destination"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("not recorded"));
    assert!(!fixture.project.join("agentpm.toml").exists());
    assert_eq!(
        std::fs::read_to_string(fixture.project.join(".agents/skills/alpha/SKILL.md")).unwrap(),
        "local\n"
    );

    let output = fixture.run(&["add", &url, "--ref", "v1.0.0", "--no-mcp", "--force"]);
    assert!(
        output.status.success(),
        "--force add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fixture.project.join("agentpm.toml").is_file());
    assert_ne!(
        std::fs::read_to_string(fixture.project.join(".agents/skills/alpha/SKILL.md")).unwrap(),
        "local\n"
    );
}

#[test]
fn install_refuses_while_another_process_holds_the_lock() {
    let fixture = Fixture::new();
    fixture.write("agentpm.toml", "version = 1\n");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    std::fs::write(
        fixture.project.join(".agentpm-operation.lock"),
        format!("{} {now}\n", std::process::id()),
    )
    .unwrap();

    let output = fixture.run(&["install"]);
    assert!(!output.status.success(), "install ignored a live lock");
    assert!(String::from_utf8_lossy(&output.stderr).contains("another agentpm operation"));
}

#[test]
fn install_replaces_a_stale_lock() {
    let fixture = Fixture::new();
    fixture.write("agentpm.toml", "version = 1\n");
    std::fs::write(fixture.project.join(".agentpm-operation.lock"), "0 0\n").unwrap();

    let output = fixture.run(&["install"]);
    assert!(
        output.status.success(),
        "install did not replace a stale lock: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!fixture.project.join(".agentpm-operation.lock").exists());
}

#[test]
fn check_reports_a_pending_journal() {
    let fixture = Fixture::new();
    fixture.write("agentpm.toml", "version = 1\n");
    assert!(fixture.run(&["install"]).status.success());
    fixture.write(".agentpm-journal-999.json", "{}");

    let output = fixture.run(&["check"]);
    assert!(
        !output.status.success(),
        "check passed with a pending journal"
    );
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("interrupted operation pending"), "{text}");
}

#[test]
fn install_rolls_back_new_skills_when_lock_write_fails() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    fixture.write(
        "agentpm.toml",
        &manifest(&repo.display().to_string(), false),
    );
    std::fs::create_dir_all(fixture.project.join("agentpm.lock")).unwrap();

    let output = fixture.run(&["install"]);
    assert!(
        !output.status.success(),
        "lock write failure was not reported"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("restored"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!fixture.project.join(".agents/skills/alpha").exists());
}

#[test]
fn install_warns_about_interrupted_add_backup() {
    let fixture = Fixture::new();
    fixture.write("agentpm.toml", "version = 1\n");
    std::fs::create_dir_all(fixture.project.join(".agentpm-backup-999")).unwrap();

    let output = fixture.run(&["install"]);
    assert!(
        output.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("interrupted add"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn add_dry_run_writes_nothing() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    let url = repo.display().to_string();

    let output = fixture.run(&["add", &url, "--ref", "v1.0.0", "--no-mcp", "--dry-run"]);
    assert!(
        output.status.success(),
        "dry-run failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("would add '"));
    assert!(!fixture.project.join("agentpm.toml").exists());
    assert!(!fixture.project.join("agentpm.lock").exists());
    assert!(!fixture.project.join(".agents/skills/alpha").exists());
}

#[test]
fn add_removes_new_skills_when_lock_write_fails() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    let url = repo.display().to_string();
    // A directory where the lockfile belongs makes the final write fail after
    // deploy has already created the skill directory.
    std::fs::create_dir_all(fixture.project.join("agentpm.lock")).unwrap();

    let output = fixture.run(&["add", &url, "--ref", "v1.0.0", "--no-mcp"]);
    assert!(
        !output.status.success(),
        "lock write failure was not reported"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("restored"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!fixture.project.join("agentpm.toml").exists());
    assert!(!fixture.project.join(".agents/skills/alpha").exists());
}

#[test]
fn add_restores_files_when_apply_fails() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    let url = repo.display().to_string();
    // A file where the target directory belongs makes deploy fail after the
    // manifest write.
    fixture.write(".agents/skills", "blocked\n");

    let output = fixture.run(&["add", &url, "--ref", "v1.0.0", "--no-mcp"]);
    assert!(!output.status.success(), "apply failure was not reported");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("restored"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!fixture.project.join("agentpm.toml").exists());
    assert!(!fixture.project.join("agentpm.lock").exists());
    assert_eq!(
        std::fs::read_to_string(fixture.project.join(".agents/skills")).unwrap(),
        "blocked\n"
    );
}

#[test]
fn add_rejects_mcp_collisions_before_writing() {
    let fixture = Fixture::new();
    let first = source_repo(fixture._root.path());

    let second = fixture._root.path().join("second");
    std::fs::create_dir_all(second.join("beta")).unwrap();
    git(&second, &["init", "-q", "-b", "main"]);
    std::fs::write(
        second.join("beta/SKILL.md"),
        "---\nname: beta\ndescription: Beta skill\n---\n\nBody.\n",
    )
    .unwrap();
    std::fs::write(
        second.join(".mcp.json"),
        "{\n  \"mcpServers\": {\n    \"demo\": {\n      \"command\": \"other-demo\"\n    }\n  }\n}\n",
    )
    .unwrap();
    git(&second, &["add", "."]);
    git(&second, &["commit", "-q", "-m", "second"]);

    let output = fixture.run(&["add", &first.display().to_string(), "--ref", "v1.0.0"]);
    assert!(
        output.status.success(),
        "first add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let manifest_path = fixture.project.join("agentpm.toml");
    let before = std::fs::read_to_string(&manifest_path).unwrap();
    let head = git(&second, &["rev-parse", "HEAD"]).trim().to_string();

    let output = fixture.run(&["add", &second.display().to_string(), "--ref", &head]);
    assert!(!output.status.success(), "MCP collision was accepted");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("declared by both"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(std::fs::read_to_string(&manifest_path).unwrap(), before);
}

#[test]
fn add_preflights_every_dependency_ref() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    let url = repo.display().to_string();
    fixture.write(
        "agentpm.toml",
        &format!(
            "version = 1\n\n[dependencies.broken]\ngit = \"{url}\"\nref = \"no-such-ref\"\nmcp = false\n"
        ),
    );
    let manifest_path = fixture.project.join("agentpm.toml");
    let before = std::fs::read_to_string(&manifest_path).unwrap();

    let output = fixture.run(&[
        "add", &url, "--path", "alpha", "--ref", "v1.0.0", "--no-mcp",
    ]);
    assert!(!output.status.success(), "add ignored the broken ref");
    assert!(String::from_utf8_lossy(&output.stderr).contains("no-such-ref"));
    assert_eq!(std::fs::read_to_string(&manifest_path).unwrap(), before);
}

#[test]
fn tag_wins_over_same_named_branch() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    git(&repo, &["tag", "stable"]);
    let tag_commit = git(&repo, &["rev-parse", "stable"]).trim().to_string();

    git(&repo, &["checkout", "-q", "-b", "stable"]);
    git(
        &repo,
        &["commit", "--allow-empty", "-q", "-m", "branch ahead"],
    );
    let branch_commit = git(&repo, &["rev-parse", "refs/heads/stable"])
        .trim()
        .to_string();
    git(&repo, &["checkout", "-q", "main"]);

    fixture.write(
        "agentpm.toml",
        &manifest_ref(&repo.display().to_string(), "stable", false),
    );
    assert!(fixture.run(&["install"]).status.success());
    let lock = agentpm::lockfile::Lock::load(&fixture.project.join("agentpm.lock"))
        .unwrap()
        .unwrap();
    assert_eq!(lock.dependency("source").unwrap().commit, tag_commit);

    let output = fixture.run(&["outdated"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("everything is up to date"));

    git(&repo, &["tag", "-f", "stable", &branch_commit]);
    let output = fixture.run(&["outdated"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains(&format!(
        "source@stable ({} -> {})",
        &tag_commit[..7],
        &branch_commit[..7]
    )));
}

#[test]
fn install_re_resolves_floating_refs() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    fixture.write(
        "agentpm.toml",
        &manifest_ref(&repo.display().to_string(), "main", false),
    );
    assert!(fixture.run(&["install"]).status.success());
    git(&repo, &["commit", "--allow-empty", "-q", "-m", "second"]);
    let after = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();

    assert!(fixture.run(&["install"]).status.success());
    let lock = agentpm::lockfile::Lock::load(&fixture.project.join("agentpm.lock"))
        .unwrap()
        .unwrap();
    assert_eq!(lock.dependency("source").unwrap().commit, after);
}

#[test]
fn update_reconciles_lock_ref_drift() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    git(&repo, &["tag", "stable"]);
    fixture.write(
        "agentpm.toml",
        &manifest_ref(&repo.display().to_string(), "main", false),
    );
    assert!(fixture.run(&["install"]).status.success());
    fixture.write(
        "agentpm.toml",
        &manifest_ref(&repo.display().to_string(), "stable", false),
    );

    let output = fixture.run(&["update"]);
    assert!(
        output.status.success(),
        "update failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("lock ref main -> stable"));
    let lock = agentpm::lockfile::Lock::load(&fixture.project.join("agentpm.lock"))
        .unwrap()
        .unwrap();
    assert_eq!(lock.dependency("source").unwrap().git_ref, "stable");
    assert!(fixture.run(&["check"]).status.success());
}

#[test]
fn unknown_non_sha_ref_is_manual() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    fixture.write(
        "agentpm.toml",
        &manifest_ref(&repo.display().to_string(), "nope", false),
    );

    let output = fixture.run(&["outdated"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("skipped source@nope"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("everything is up to date"));

    let manifest_before = std::fs::read_to_string(fixture.project.join("agentpm.toml")).unwrap();
    let output = fixture.run(&["update"]);
    assert!(output.status.success());
    assert_eq!(
        std::fs::read_to_string(fixture.project.join("agentpm.toml")).unwrap(),
        manifest_before
    );
}

#[test]
fn release_tag_force_move_refreshes_lock() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    fixture.write(
        "agentpm.toml",
        &manifest_ref(&repo.display().to_string(), "v1.0.0", false),
    );
    assert!(fixture.run(&["install"]).status.success());
    let before = git(&repo, &["rev-parse", "v1.0.0"]).trim().to_string();

    git(&repo, &["commit", "--allow-empty", "-q", "-m", "second"]);
    let after = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    git(&repo, &["tag", "-f", "v1.0.0"]);

    let output = fixture.run(&["outdated"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains(&format!(
        "source@v1.0.0 ({} -> {})",
        &before[..7],
        &after[..7]
    )));
    let output = fixture.run(&["update"]);
    assert!(output.status.success());
    let manifest = std::fs::read_to_string(fixture.project.join("agentpm.toml")).unwrap();
    assert!(manifest.contains("ref = \"v1.0.0\""));
    let lock = agentpm::lockfile::Lock::load(&fixture.project.join("agentpm.lock"))
        .unwrap()
        .unwrap();
    assert_eq!(lock.dependency("source").unwrap().commit, after);
}

#[test]
fn install_warns_when_a_ref_is_a_branch() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    fixture.write(
        "agentpm.toml",
        &manifest_ref(&repo.display().to_string(), "main", false),
    );
    let output = fixture.run(&["install"]);
    assert!(
        output.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("tracks branch 'main'"),
        "no branch warning: {stderr}"
    );
}

#[test]
fn install_does_not_warn_for_a_tag_or_a_commit() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    let url = repo.display().to_string();
    fixture.write("agentpm.toml", &manifest_ref(&url, "v1.0.0", false));
    let output = fixture.run(&["install"]);
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("tracks branch"),
        "unexpected branch warning for a tag: {stderr}"
    );

    let sha = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    fixture.write("agentpm.toml", &manifest_ref(&url, &sha, false));
    let output = fixture.run(&["install"]);
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("tracks branch"),
        "unexpected branch warning for a commit: {stderr}"
    );
}

#[test]
fn update_tracks_branch_tip() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    fixture.write(
        "agentpm.toml",
        &manifest_ref(&repo.display().to_string(), "main", false),
    );
    assert!(fixture.run(&["install"]).status.success());
    let before = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();

    git(&repo, &["commit", "--allow-empty", "-q", "-m", "second"]);
    let after = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    let expected = format!("source@main ({} -> {})", &before[..7], &after[..7]);
    let manifest_before = std::fs::read_to_string(fixture.project.join("agentpm.toml")).unwrap();
    let lock_before = std::fs::read_to_string(fixture.project.join("agentpm.lock")).unwrap();

    let output = fixture.run(&["outdated"]);
    assert!(output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stdout).contains(&expected),
        "outdated did not report the branch move: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(
        std::fs::read_to_string(fixture.project.join("agentpm.toml")).unwrap(),
        manifest_before
    );
    assert_eq!(
        std::fs::read_to_string(fixture.project.join("agentpm.lock")).unwrap(),
        lock_before
    );

    let output = fixture.run(&["update"]);
    assert!(
        output.status.success(),
        "update failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(fixture.project.join("agentpm.toml")).unwrap(),
        manifest_before
    );
    let lock = agentpm::lockfile::Lock::load(&fixture.project.join("agentpm.lock"))
        .unwrap()
        .unwrap();
    assert_eq!(lock.dependency("source").unwrap().commit, after);
}

#[test]
fn update_tracks_moving_tag() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    git(&repo, &["tag", "stable"]);
    fixture.write(
        "agentpm.toml",
        &manifest_ref(&repo.display().to_string(), "stable", false),
    );
    assert!(fixture.run(&["install"]).status.success());
    let before = git(&repo, &["rev-parse", "stable"]).trim().to_string();

    git(&repo, &["commit", "--allow-empty", "-q", "-m", "second"]);
    git(&repo, &["tag", "-f", "stable"]);
    let after = git(&repo, &["rev-parse", "stable"]).trim().to_string();
    let expected = format!("source@stable ({} -> {})", &before[..7], &after[..7]);

    let output = fixture.run(&["outdated"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains(&expected));
    let output = fixture.run(&["update"]);
    assert!(
        output.status.success(),
        "update failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let manifest = std::fs::read_to_string(fixture.project.join("agentpm.toml")).unwrap();
    assert!(manifest.contains("ref = \"stable\""));
    let lock = agentpm::lockfile::Lock::load(&fixture.project.join("agentpm.lock"))
        .unwrap()
        .unwrap();
    assert_eq!(lock.dependency("source").unwrap().commit, after);
}

#[test]
fn update_moves_release_tag_ref() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    fixture.write(
        "agentpm.toml",
        &manifest_ref(&repo.display().to_string(), "v1.0.0", false),
    );
    assert!(fixture.run(&["install"]).status.success());

    git(&repo, &["commit", "--allow-empty", "-q", "-m", "second"]);
    git(&repo, &["tag", "v1.0.1"]);
    let after = git(&repo, &["rev-parse", "v1.0.1"]).trim().to_string();

    let output = fixture.run(&["outdated"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("source@v1.0.0 -> v1.0.1"));

    let output = fixture.run(&["update"]);
    assert!(
        output.status.success(),
        "update failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let manifest = std::fs::read_to_string(fixture.project.join("agentpm.toml")).unwrap();
    assert!(manifest.contains("ref = \"v1.0.1\""));
    let lock = agentpm::lockfile::Lock::load(&fixture.project.join("agentpm.lock"))
        .unwrap()
        .unwrap();
    assert_eq!(lock.dependency("source").unwrap().commit, after);
}

#[test]
fn manual_sha_pins_are_skipped() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    let sha = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    fixture.write(
        "agentpm.toml",
        &manifest_ref(&repo.display().to_string(), &sha, false),
    );
    assert!(fixture.run(&["install"]).status.success());
    git(&repo, &["commit", "--allow-empty", "-q", "-m", "second"]);

    let output = fixture.run(&["outdated"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not a branch or tag"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("everything is up to date"));

    let manifest_before = std::fs::read_to_string(fixture.project.join("agentpm.toml")).unwrap();
    let output = fixture.run(&["update"]);
    assert!(output.status.success());
    assert_eq!(
        std::fs::read_to_string(fixture.project.join("agentpm.toml")).unwrap(),
        manifest_before
    );
}

#[test]
fn include_is_authoritative_and_keeps_skill_md() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    fixture.write(
        "agentpm.toml",
        &manifest_with_filters(&repo.display().to_string(), "include = [\"agents/**\"]\n"),
    );

    let output = fixture.run(&["install"]);
    assert!(
        output.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fixture
        .project
        .join(".agents/skills/alpha/SKILL.md")
        .is_file());
    assert!(fixture
        .project
        .join(".agents/skills/alpha/agents/openai.yaml")
        .is_file());
    assert!(!fixture
        .project
        .join(".agents/skills/alpha/notes.md")
        .exists());
    assert!(!fixture
        .project
        .join(".agents/skills/alpha/README.md")
        .exists());
}

#[test]
fn exclude_removes_named_files_but_keeps_the_rest() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    fixture.write(
        "agentpm.toml",
        &manifest_with_filters(
            &repo.display().to_string(),
            "exclude = [\"notes.md\", \"README.md\", \"SECURITY.md\", \"*.png\"]\n",
        ),
    );

    let output = fixture.run(&["install"]);
    assert!(
        output.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    for name in ["notes.md", "README.md", "SECURITY.md", "screenshot.png"] {
        assert!(
            !fixture
                .project
                .join(".agents/skills/alpha")
                .join(name)
                .exists(),
            "{name} should be excluded"
        );
    }
    assert!(fixture
        .project
        .join(".agents/skills/alpha/agents/openai.yaml")
        .is_file());
}

#[test]
fn mcp_requires_approval_and_local_wins() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    fixture.write("agentpm.toml", &manifest(&repo.display().to_string(), true));

    let output = fixture.run(&["install"]);
    assert!(output.status.success());
    let mcp = std::fs::read_to_string(fixture.project.join(".mcp.json")).unwrap();
    assert!(mcp.contains("\"enabled\": false"));

    let output = fixture.run(&["check"]);
    assert!(!output.status.success(), "unapproved server passed check");

    let output = fixture.run(&["approve", "demo"]);
    assert!(
        output.status.success(),
        "approve failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = fixture.run(&["check"]);
    assert!(output.status.success());

    let output = fixture.run(&["install", "--frozen"]);
    assert!(
        output.status.success(),
        "--frozen failed on an approved MCP lock: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let manifest = std::fs::read_to_string(fixture.project.join("agentpm.toml")).unwrap();
    fixture.write(
        "agentpm.toml",
        &manifest.replace("mcp = true", "mcp = false"),
    );
    let output = fixture.run(&["install", "--frozen"]);
    assert!(!output.status.success(), "--frozen ignored mcp = false");
    fixture.write("agentpm.toml", &manifest);

    // A hand-written definition is kept, not replaced.
    std::fs::write(
        fixture.project.join(".mcp.json"),
        "{\n  \"mcpServers\": {\n    \"demo\": {\n      \"command\": \"local-demo\"\n    }\n  }\n}\n",
    )
    .unwrap();
    let output = fixture.run(&["install"]);
    assert!(output.status.success());
    let mcp = std::fs::read_to_string(fixture.project.join(".mcp.json")).unwrap();
    assert!(mcp.contains("local-demo"));
}

#[test]
fn refuses_unrecorded_directory_without_force() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    fixture.write(
        "agentpm.toml",
        &manifest(&repo.display().to_string(), false),
    );
    fixture.write(".agents/skills/alpha/SKILL.md", "local\n");

    let output = fixture.run(&["install"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--force"));

    let output = fixture.run(&["install", "--force"]);
    assert!(
        output.status.success(),
        "force install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn global_mode_uses_xdg_paths_and_store() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    let manifest_path = fixture.xdg_config.join("agentpm/agentpm.toml");
    std::fs::create_dir_all(manifest_path.parent().unwrap()).unwrap();
    std::fs::write(&manifest_path, manifest(&repo.display().to_string(), false)).unwrap();

    let output = fixture.run_global(&["global", "install"]);
    assert!(
        output.status.success(),
        "global install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fixture.home.join(".agents/skills/alpha/SKILL.md").is_file());
    let lock_path = fixture.xdg_state.join("agentpm/agentpm.lock");
    assert!(lock_path.is_file());
    let lock = agentpm::lockfile::Lock::load(&lock_path)
        .unwrap()
        .expect("global lock missing");
    assert!(lock.mcp.is_empty(), "global install wrote MCP entries");
    assert!(!fixture.home.join(".mcp.json").exists());
    assert!(!fixture.project.join("agentpm.toml").exists());
    assert!(!fixture.project.join("agentpm.lock").exists());
    assert!(!fixture.project.join(".agents").exists());

    let output = fixture.run_global(&["global", "check"]);
    assert!(
        output.status.success(),
        "global check failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let output = fixture.run_global(&["global", "list", "--json"]);
    assert!(output.status.success());
    let listed = String::from_utf8_lossy(&output.stdout);
    assert!(listed.contains("\"scope\": \"global\""));
    assert!(listed.contains("\"base\""));
    assert!(listed.contains(&fixture.home.display().to_string()));
    assert!(listed.contains("alpha"));
}

#[test]
fn global_operations_keep_the_operation_lock_out_of_home() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    let manifest_path = fixture.xdg_config.join("agentpm/agentpm.toml");
    std::fs::create_dir_all(manifest_path.parent().unwrap()).unwrap();
    std::fs::write(&manifest_path, manifest(&repo.display().to_string(), false)).unwrap();
    // A directory where the old lock path used to be defeats every attempt to
    // lock there, on any user and OS. A lock written to HOME now fails the
    // install; the state directory is the only place it can live.
    let blocked = fixture.home.join(".agentpm-operation.lock");
    std::fs::create_dir_all(&blocked).unwrap();

    let output = fixture.run_global(&["global", "install"]);
    assert!(
        output.status.success(),
        "global install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fixture.home.join(".agents/skills/alpha/SKILL.md").is_file());
    assert!(blocked.is_dir(), "install replaced the blocking directory");
    let strays: Vec<String> = std::fs::read_dir(&fixture.home)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.starts_with(".agentpm-journal-") || name.starts_with(".agentpm-backup-")
        })
        .collect();
    assert!(
        strays.is_empty(),
        "journals or backups left in HOME: {strays:?}"
    );
    assert!(fixture.xdg_state.join("agentpm/agentpm.lock").is_file());
}

#[test]
fn global_init_creates_dirs_without_manifest_and_is_idempotent() {
    let fixture = Fixture::new();

    let output = fixture.run_global(&["global", "init"]);
    assert!(
        output.status.success(),
        "global init failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fixture.xdg_config.join("agentpm").is_dir());
    assert!(fixture.xdg_state.join("agentpm").is_dir());
    assert!(fixture.home.join(".agents/skills").is_dir());
    assert!(!fixture.xdg_config.join("agentpm/agentpm.toml").exists());
    assert!(String::from_utf8_lossy(&output.stdout).contains("created"));

    let output = fixture.run_global(&["global", "init"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("exists"));
}

#[test]
fn global_init_uses_default_target_for_invalid_manifest() {
    let fixture = Fixture::new();
    let manifest_path = fixture.xdg_config.join("agentpm/agentpm.toml");
    std::fs::create_dir_all(manifest_path.parent().unwrap()).unwrap();
    std::fs::write(&manifest_path, "not = [valid").unwrap();

    let output = fixture.run_global(&["global", "init"]);
    assert!(
        output.status.success(),
        "global init failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("using default target"));
    assert!(fixture.home.join(".agents/skills").is_dir());
    assert_eq!(
        std::fs::read_to_string(&manifest_path).unwrap(),
        "not = [valid"
    );
}

#[test]
fn global_non_default_target_warns_on_install_and_check() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    let manifest_path = fixture.xdg_config.join("agentpm/agentpm.toml");
    std::fs::create_dir_all(manifest_path.parent().unwrap()).unwrap();
    std::fs::write(
        &manifest_path,
        format!(
            "version = 1\ntarget = \"custom-skills\"\n\n[dependencies.source]\ngit = \"{}\"\nref = \"v1.0.0\"\nmcp = false\n",
            repo.display()
        ),
    )
    .unwrap();

    let output = fixture.run_global(&["global", "install"]);
    assert!(
        output.status.success(),
        "global install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("differs from the default"));
    assert!(fixture.home.join("custom-skills/alpha/SKILL.md").is_file());

    let output = fixture.run_global(&["global", "check"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("differs from the default"));
}

#[test]
fn global_add_refuses_unrecorded_destination_before_writing() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    let url = repo.display().to_string();
    let skill = fixture.home.join(".agents/skills/alpha/SKILL.md");
    std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
    std::fs::write(&skill, "local\n").unwrap();
    let manifest = fixture.xdg_config.join("agentpm/agentpm.toml");

    let output = fixture.run_global(&["global", "add", &url, "--ref", "v1.0.0", "--no-mcp"]);
    assert!(
        !output.status.success(),
        "global add accepted an unrecorded destination"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("not recorded"));
    assert!(!manifest.exists());
    assert_eq!(std::fs::read_to_string(&skill).unwrap(), "local\n");

    let output = fixture.run_global(&[
        "global", "add", &url, "--ref", "v1.0.0", "--no-mcp", "--force",
    ]);
    assert!(
        output.status.success(),
        "global --force add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(manifest.exists());
    assert_ne!(std::fs::read_to_string(&skill).unwrap(), "local\n");
}

#[test]
fn global_add_auto_disables_mcp_for_skill_only_repo() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    git(&repo, &["rm", "-q", ".mcp.json"]);
    git(&repo, &["commit", "-q", "-m", "skills only"]);
    let url = repo.display().to_string();

    let output = fixture.run_global(&["global", "add", &url, "--skills", "alpha"]);
    assert!(
        output.status.success(),
        "global add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let manifest =
        std::fs::read_to_string(fixture.xdg_config.join("agentpm/agentpm.toml")).unwrap();
    assert!(manifest.contains("mcp = false"));
    assert!(fixture.home.join(".agents/skills/alpha/SKILL.md").is_file());
    assert!(fixture.xdg_state.join("agentpm/agentpm.lock").is_file());

    let output = fixture.run_global(&["global", "add", &url, "--skills", "alpha"]);
    assert!(
        output.status.success(),
        "repeated global add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("already exists; skipping"));
}

#[test]
fn global_add_rejects_package_mcp_without_no_mcp() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    let url = repo.display().to_string();

    let output = fixture.run_global(&["global", "add", &url, "--skills", "alpha"]);
    assert!(!output.status.success(), "global add of MCP package passed");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("declares MCP servers"), "{stderr}");
    assert!(stderr.contains("--no-mcp"), "{stderr}");
    assert!(!fixture.xdg_config.join("agentpm/agentpm.toml").exists());

    let output = fixture.run_global(&["global", "add", &url, "--skills", "alpha", "--no-mcp"]);
    assert!(
        output.status.success(),
        "global add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fixture.home.join(".agents/skills/alpha/SKILL.md").is_file());
}

#[test]
fn global_rejects_dir() {
    let fixture = Fixture::new();

    for args in [
        vec!["--dir", ".", "global", "list"],
        vec!["global", "list", "--dir", "."],
    ] {
        let output = fixture.run_global(&args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "--dir was accepted by global: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(String::from_utf8_lossy(&output.stderr).contains("project commands only"));
    }
}

#[test]
fn project_dir_flag_works_before_and_after_subcommand() {
    let fixture = Fixture::new();
    let other = fixture._root.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(
        other.join("agentpm.toml"),
        "version = 1\ntarget = \"other-skills\"\n",
    )
    .unwrap();
    let other = other.display().to_string();

    for args in [
        vec!["--dir", other.as_str(), "list"],
        vec!["list", "--dir", other.as_str()],
    ] {
        let output = fixture.run(&args);
        assert!(
            output.status.success(),
            "--dir run failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("target: other-skills"));
    }
}

#[test]
fn exit_codes_signal_check_failure_and_usage_errors() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    fixture.write(
        "agentpm.toml",
        &manifest(&repo.display().to_string(), false),
    );
    assert!(fixture.run(&["install"]).status.success());

    std::fs::write(
        fixture.project.join(".agents/skills/alpha/SKILL.md"),
        "tampered\n",
    )
    .unwrap();
    let output = fixture.run(&["check"]);
    assert_eq!(output.status.code(), Some(1), "tamper did not exit 1");

    let output = fixture.run(&["--unknown-flag"]);
    assert_eq!(output.status.code(), Some(2), "usage error did not exit 2");
}

#[test]
fn global_install_rejects_mcp_manifest_entry() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    let manifest_path = fixture.xdg_config.join("agentpm/agentpm.toml");
    std::fs::create_dir_all(manifest_path.parent().unwrap()).unwrap();
    std::fs::write(&manifest_path, manifest(&repo.display().to_string(), true)).unwrap();

    let output = fixture.run_global(&["global", "install"]);
    assert!(
        !output.status.success(),
        "mcp manifest passed global install"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("no MCP target"));
    assert!(!fixture.home.join(".agents/skills/alpha").exists());

    // A manifest that passes install but flips to mcp = true must fail check.
    std::fs::write(&manifest_path, manifest(&repo.display().to_string(), false)).unwrap();
    let output = fixture.run_global(&["global", "install"]);
    assert!(
        output.status.success(),
        "global install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::write(&manifest_path, manifest(&repo.display().to_string(), true)).unwrap();
    let output = fixture.run_global(&["global", "check"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "global check accepted mcp = true"
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("mcp = false"));
}

#[test]
fn migrate_imports_apm_project() {
    let fixture = Fixture::new();
    let repo = source_repo(fixture._root.path());
    fixture.write(
        "apm.yml",
        &format!(
            "name: test\nversion: 0.1.0\ntargets:\n  - agent-skills\ndependencies:\n  apm:\n    - git: \"{}\"\n      ref: v1.0.0\n",
            repo.display()
        ),
    );
    fixture.write(
        ".apm/skills/local/SKILL.md",
        "---\nname: local\ndescription: Local\n---\n",
    );
    fixture.write(
        ".agents/skills/local/SKILL.md",
        "---\nname: local\ndescription: Local\n---\n",
    );
    fixture.write(
        ".apm-local/installation",
        "52724e6ed632419db38ff62e5be18f40\n",
    );
    fixture.write(".apm-local/.gitignore", "*\n");

    let output = fixture.run(&["migrate"]);
    assert!(
        output.status.success(),
        "migrate failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fixture.project.join("agentpm.toml").is_file());
    assert!(!fixture.project.join("apm.yml").exists());
    assert!(!fixture.project.join(".apm").exists());
    assert!(!fixture.project.join(".apm-local").exists());
    let manifest = std::fs::read_to_string(fixture.project.join("agentpm.toml")).unwrap();
    assert!(manifest.contains("local"));
    assert!(fixture
        .project
        .join(".agents/skills/alpha/SKILL.md")
        .is_file());

    let output = fixture.run(&["approve", "demo"]);
    assert!(output.status.success());
    let output = fixture.run(&["check"]);
    assert!(
        output.status.success(),
        "check after migrate failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
