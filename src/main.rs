use anyhow::{bail, Result};
use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

use agentpm::commands::{self, AddOptions};
use agentpm::layout::Layout;
use agentpm::migrate::{migrate, MigrateOptions};
use agentpm::transaction;

#[derive(Parser)]
#[command(
    name = "agentpm",
    version,
    about = "Simple package manager for agent skills and MCP server definitions",
    long_about = None
)]
struct Cli {
    /// Project directory (defaults to the current directory). Not valid with `global`.
    #[arg(long, global = true)]
    dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct InstallArgs {
    /// Validate and plan, but write nothing.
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
}

#[derive(Args)]
struct CheckArgs {
    /// Include bare-name reference warnings.
    #[arg(long)]
    verbose: bool,
    /// Print the report as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct ListArgs {
    /// Print the output as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct AddArgs {
    /// Git URL or owner/repo shorthand.
    url: String,
    /// Branch, tag, or full commit. Defaults to the remote default branch commit.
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
    /// Do not install MCP servers declared by the package. Global mode requires
    /// this only when the package declares MCP servers.
    #[arg(long)]
    no_mcp: bool,
    /// Replace existing unrecorded skill directories and MCP entries.
    #[arg(long)]
    force: bool,
    /// Validate and plan, but write nothing.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args)]
struct RemoveArgs {
    label: String,
}

#[derive(Args)]
struct UpdateArgs {
    label: Option<String>,
}

#[derive(Args)]
struct WhyArgs {
    target: String,
}

#[derive(Args)]
struct MigrateArgs {
    /// Validate and plan, but write nothing.
    #[arg(long)]
    dry_run: bool,
    /// Keep apm.yml, apm.lock.yaml, .apm/, .apm-local/ and apm_modules/ in place.
    #[arg(long)]
    keep_apm: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Resolve dependencies, deploy skills, merge MCP servers, write the lockfile.
    Install(InstallArgs),
    /// Verify the tree against the manifest and lockfile.
    Check(CheckArgs),
    /// List dependencies, skills, local directories and MCP servers.
    List(ListArgs),
    /// Add a dependency, then install.
    Add(AddArgs),
    /// Remove a dependency, then install (pruning its recorded files).
    Remove(RemoveArgs),
    /// Refresh branch, tag, and version refs; reinstall.
    Update(UpdateArgs),
    /// Report newer version tags and moved refs without changing anything.
    Outdated,
    /// Explain which dependency owns a path or MCP server.
    Why(WhyArgs),
    /// Import an APM manifest and lockfile.
    Migrate(MigrateArgs),
    /// Approve a recorded MCP server (enables it).
    Approve { server: String },
    /// Revoke a recorded MCP server (disables it).
    Revoke { server: String },
    /// Manage the user-global skill store: XDG config and state files.
    /// The manifest's `target` resolves below $HOME (default $HOME/.agents/skills).
    Global {
        #[command(subcommand)]
        command: GlobalCommand,
    },
}

#[derive(Subcommand)]
enum GlobalCommand {
    /// Create the global directories a sandbox needs before it starts.
    Init,
    /// Resolve dependencies, deploy skills, write the lockfile.
    Install(InstallArgs),
    /// Verify the deployed tree against the manifest and lockfile.
    Check(CheckArgs),
    /// List dependencies, skills, local directories and resolved paths.
    List(ListArgs),
    /// Add a dependency, then install.
    Add(AddArgs),
    /// Remove a dependency, then install (pruning its recorded files).
    Remove(RemoveArgs),
    /// Refresh branch, tag, and version refs; reinstall.
    Update(UpdateArgs),
    /// Report newer version tags and moved refs without changing anything.
    Outdated,
    /// Explain which dependency owns a deployed path.
    Why(WhyArgs),
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error:#}");
        std::process::exit(2);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let dir_given = cli.dir.is_some();
    let dir = cli.dir.unwrap_or_else(|| PathBuf::from("."));
    let root = dir.canonicalize().unwrap_or(dir);
    let project = Layout::project(&root);
    match cli.command {
        Command::Install(args) => commands::cmd_install(
            &project,
            args.dry_run,
            args.frozen,
            args.offline,
            args.force,
        ),
        Command::Check(args) => check_and_exit(&project, args),
        Command::List(args) => commands::cmd_list(&project, args.json),
        Command::Add(args) => add(&project, args),
        Command::Remove(args) => commands::cmd_remove(&project, &args.label),
        Command::Update(args) => commands::cmd_update(&project, args.label.as_deref()),
        Command::Outdated => commands::cmd_outdated(&project),
        Command::Why(args) => commands::cmd_why(&project, &args.target),
        Command::Migrate(args) => {
            let _lock = transaction::lock(&project)?;
            transaction::recover(&project)?;
            migrate(
                project.base(),
                &MigrateOptions {
                    dry_run: args.dry_run,
                    keep_apm: args.keep_apm,
                },
            )
        }
        Command::Approve { server } => commands::cmd_approve(&project, &server, true),
        Command::Revoke { server } => commands::cmd_approve(&project, &server, false),
        Command::Global { command } => {
            if dir_given {
                bail!(
                    "`--dir` applies to project commands only; `agentpm global` uses the XDG layout"
                );
            }
            run_global(&Layout::global()?, command)
        }
    }
}

fn run_global(layout: &Layout, command: GlobalCommand) -> Result<()> {
    match command {
        GlobalCommand::Init => commands::cmd_init(layout),
        GlobalCommand::Install(args) => {
            commands::cmd_install(layout, args.dry_run, args.frozen, args.offline, args.force)
        }
        GlobalCommand::Check(args) => check_and_exit(layout, args),
        GlobalCommand::List(args) => commands::cmd_list(layout, args.json),
        GlobalCommand::Add(args) => add(layout, args),
        GlobalCommand::Remove(args) => commands::cmd_remove(layout, &args.label),
        GlobalCommand::Update(args) => commands::cmd_update(layout, args.label.as_deref()),
        GlobalCommand::Outdated => commands::cmd_outdated(layout),
        GlobalCommand::Why(args) => commands::cmd_why(layout, &args.target),
    }
}

fn check_and_exit(layout: &Layout, args: CheckArgs) -> Result<()> {
    let report = commands::cmd_check(layout, args.verbose, args.json)?;
    if !report.ok {
        std::process::exit(1);
    }
    Ok(())
}

fn add(layout: &Layout, args: AddArgs) -> Result<()> {
    commands::cmd_add(
        layout,
        &args.url,
        AddOptions {
            reference: args.git_ref,
            path: args.path,
            skills: args.skills,
            include: args.include,
            exclude: args.exclude,
            no_mcp: args.no_mcp,
            force: args.force,
            dry_run: args.dry_run,
        },
    )
}
