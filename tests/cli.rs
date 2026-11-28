use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Fixture {
    _root: tempfile::TempDir,
    project: PathBuf,
    cache: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let cache = root.path().join("cache");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        Self {
            _root: root,
            project,
            cache,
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
    format!(
        "version = 1\n\n[dependencies.source]\ngit = \"{}\"\nref = \"v1.0.0\"\nmcp = {}\n",
        git_url, mcp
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
