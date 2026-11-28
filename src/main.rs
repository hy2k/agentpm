use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

use agentpm::commands;
use agentpm::migrate::{migrate, MigrateOptions};

#[derive(Parser)]
#[command(
    name = "agentpm",
    version,
    about = "Simple package manager for agent skills and MCP server definitions",
    long_about = None
)]
struct Cli {
    /// Project directory (defaults to the current directory).
    #[arg(long, global = true, default_value = ".")]
    dir: PathBuf,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Resolve dependencies, deploy skills, merge MCP servers, write the lockfile.
    Install {
        #[arg(long)]
        dry_run: bool,
        /// Reproduce the lockfile exactly; fail on any drift.
        #[arg(long)]
        frozen: bool,
        /// Use only cached repositories.
        #[arg(long)]
        offline: bool,
        /// Replace existing unrecorded skill directories and MCP entries.
        #[arg(long)]
        force: bool,
    },
    /// Verify the tree against the manifest and lockfile.
    Check {
        /// Include bare-name reference warnings.
        #[arg(long)]
        verbose: bool,
        #[arg(long)]
        json: bool,
    },
    /// List dependencies, skills, local directories and MCP servers.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Add a dependency, then install.
    Add {
        /// Git URL or owner/repo shorthand.
        url: String,
        /// Tag or full commit. Defaults to the remote default branch commit.
        #[arg(long = "ref")]
        git_ref: Option<String>,
        /// Subdirectory inside the repository.
        #[arg(long)]
        path: Option<String>,
        /// Comma-separated skill subset.
        #[arg(long, value_delimiter = ',')]
        skills: Option<Vec<String>>,
        /// Comma-separated strict allowlist of files to deploy.
        #[arg(long, value_delimiter = ',')]
        include: Option<Vec<String>>,
        /// Comma-separated extra files to omit.
        #[arg(long, value_delimiter = ',')]
        exclude: Option<Vec<String>>,
        /// Do not install MCP servers declared by the package.
        #[arg(long)]
        no_mcp: bool,
    },
    /// Remove a dependency, then install (pruning its recorded files).
    Remove { label: String },
    /// Move tag refs to the newest tag and reinstall.
    Update {
        label: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    /// Report newer tags without changing anything.
    Outdated,
    /// Explain which dependency owns a path or MCP server.
    Why { target: String },
    /// Import an APM manifest and lockfile.
    Migrate {
        #[arg(long)]
        dry_run: bool,
        /// Keep apm.yml, apm.lock.yaml, .apm/ and apm_modules/ in place.
        #[arg(long)]
        keep_apm: bool,
    },
    /// Approve a recorded MCP server (enables it).
    Approve { server: String },
    /// Revoke a recorded MCP server (disables it).
    Revoke { server: String },
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error:#}");
        std::process::exit(2);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let root = cli.dir.canonicalize().unwrap_or(cli.dir.clone());
    match cli.command {
        Command::Install {
            dry_run,
            frozen,
            offline,
            force,
        } => commands::cmd_install(&root, dry_run, frozen, offline, force),
        Command::Check { verbose, json } => {
            let report = commands::cmd_check(&root, verbose, json)?;
            if !report.ok {
                std::process::exit(1);
            }
            Ok(())
        }
        Command::List { json } => commands::cmd_list(&root, json),
        Command::Add {
            url,
            git_ref,
            path,
            skills,
            include,
            exclude,
            no_mcp,
        } => commands::cmd_add(
            &root,
            &url,
            commands::AddOptions {
                reference: git_ref,
                path,
                skills,
                include,
                exclude,
                no_mcp,
            },
        ),
        Command::Remove { label } => commands::cmd_remove(&root, &label),
        Command::Update { label, yes } => commands::cmd_update(&root, label.as_deref(), yes),
        Command::Outdated => commands::cmd_outdated(&root),
        Command::Why { target } => commands::cmd_why(&root, &target),
        Command::Migrate { dry_run, keep_apm } => {
            migrate(&root, &MigrateOptions { dry_run, keep_apm })
        }
        Command::Approve { server } => commands::cmd_approve(&root, &server, true),
        Command::Revoke { server } => commands::cmd_approve(&root, &server, false),
    }
}
