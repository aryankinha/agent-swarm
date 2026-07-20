use std::{fs::OpenOptions, io::Write, net::SocketAddr, path::PathBuf, str::FromStr, sync::Arc};

use agentswarm::{
    AppConfig, MemoryStore, Orchestrator, ProjectSandbox, Task, WorkerContract, WorkerKind, api,
    error::{AgentSwarmError, Result},
};
use clap::{Args, Parser, Subcommand};
use serde::Serialize;

#[derive(Debug, Parser)]
#[command(name = "agentswarm", version, about)]
struct Cli {
    /// Selected project root. Every mutable runtime path remains below this directory.
    #[arg(long, global = true, default_value = ".")]
    project: PathBuf,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Create the project-owned memory vault and SQLite index.
    Init {
        #[arg(long)]
        goal: String,
    },
    /// Check Git, sandbox, memory, and upstream adapter readiness.
    Doctor {
        #[arg(long)]
        json: bool,
    },
    /// Ask the deterministic Brain to create a bounded roadmap.
    Plan {
        #[arg(long)]
        goal: String,
    },
    /// Manage explicit worker tasks.
    Task {
        #[command(subcommand)]
        command: TaskCommand,
    },
    /// Dispatch the current READY set once, then verify and integrate serially.
    RunOnce,
    /// Repeat bounded state cycles until completion, failure, or no progress.
    RunLoop,
    /// Start the loopback-only API used by the macOS app.
    Serve {
        #[arg(long, default_value = "127.0.0.1:18790")]
        bind: SocketAddr,
    },
    /// Search project-owned Markdown memory through SQLite FTS5.
    Memory {
        query: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

#[derive(Debug, Subcommand)]
enum TaskCommand {
    Add(AddTaskArgs),
    List {
        #[arg(long)]
        json: bool,
    },
    Ready {
        id: String,
    },
    Retry {
        id: String,
    },
    Verification {
        id: String,
    },
}

#[derive(Debug, Args)]
struct AddTaskArgs {
    #[arg(long)]
    title: String,
    #[arg(long)]
    worker: String,
    #[arg(long)]
    goal: String,
    #[arg(long = "allow", required = true)]
    allowed_files: Vec<String>,
    #[arg(long = "forbid")]
    forbidden_files: Vec<String>,
    #[arg(long, default_value_t = 1_800)]
    time_budget_seconds: u64,
    #[arg(long, default_value_t = 24_000)]
    token_budget: u64,
    #[arg(long)]
    expected_output: String,
    #[arg(long = "validation")]
    validation_rules: Vec<String>,
    #[arg(long, default_value_t = 0)]
    priority: i32,
}

#[derive(Debug, Serialize)]
struct DoctorReport {
    ok: bool,
    project_root: String,
    checks: Vec<DoctorCheck>,
}

#[derive(Debug, Serialize)]
struct DoctorCheck {
    name: &'static str,
    ok: bool,
    detail: String,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "agentswarm=info".into()),
        )
        .with_target(false)
        .init();

    if let Err(error) = run(Cli::parse()).await {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    let project = cli
        .project
        .canonicalize()
        .map_err(|_| AgentSwarmError::InvalidProjectRoot(cli.project.clone()))?;
    match cli.command {
        Command::Init { goal } => {
            let store = MemoryStore::open(&project)?;
            store.initialize_project(&goal)?;
            let config_path = store.sandbox().resolve("agentswarm.toml")?;
            match std::fs::symlink_metadata(&config_path) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    return Err(AgentSwarmError::SandboxEscape(config_path));
                }
                Ok(metadata) if !metadata.is_file() => {
                    return Err(AgentSwarmError::Configuration(format!(
                        "agentswarm.toml is not a regular file: {}",
                        config_path.display()
                    )));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    let mut file = OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&config_path)?;
                    file.write_all(include_bytes!("../agentswarm.example.toml"))?;
                    file.sync_all()?;
                }
                Err(error) => return Err(error.into()),
            }
            println!("Initialized {}", store.ai_root().display());
        }
        Command::Doctor { json } => {
            let orchestrator = Arc::new(Orchestrator::production(&project)?);
            let config = AppConfig::load(&project)?;
            let mut checks = Vec::new();
            checks.push(DoctorCheck {
                name: "project memory",
                ok: orchestrator.store().database_path().is_file(),
                detail: orchestrator.store().database_path().display().to_string(),
            });
            match orchestrator.preflight().await {
                Ok(commit) => checks.push(DoctorCheck {
                    name: "git worktrees",
                    ok: true,
                    detail: format!("base commit {commit}"),
                }),
                Err(error) => checks.push(DoctorCheck {
                    name: "git worktrees",
                    ok: false,
                    detail: error.to_string(),
                }),
            }
            checks.push(tool_check(
                "MCO",
                orchestrator.store().sandbox(),
                &config.integrations.mco_command,
            ));
            checks.push(tool_check(
                "Agent Orchestrator",
                orchestrator.store().sandbox(),
                &config.integrations.ao_command,
            ));
            checks.push(DoctorCheck {
                name: "macOS process sandbox",
                ok: !config.project.strict_sandbox
                    || PathBuf::from("/usr/bin/sandbox-exec").is_file(),
                detail: if config.project.strict_sandbox {
                    "strict worker wrapping requested".into()
                } else {
                    "disabled by project configuration".into()
                },
            });
            let report = DoctorReport {
                ok: checks.iter().all(|check| check.ok),
                project_root: project.display().to_string(),
                checks,
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                for check in &report.checks {
                    println!(
                        "{} {:<24} {}",
                        if check.ok { "PASS" } else { "FAIL" },
                        check.name,
                        check.detail
                    );
                }
            }
            if !report.ok {
                return Err(AgentSwarmError::Configuration(
                    "one or more doctor checks failed".into(),
                ));
            }
        }
        Command::Plan { goal } => {
            let orchestrator = Orchestrator::production(&project)?;
            let roadmap = orchestrator.create_roadmap(&goal)?;
            println!("{}", serde_json::to_string_pretty(&roadmap)?);
        }
        Command::Task { command } => {
            let orchestrator = Orchestrator::production(&project)?;
            match command {
                TaskCommand::Add(arguments) => {
                    let task = Task::new(
                        arguments.title,
                        WorkerKind::from_str(&arguments.worker)?,
                        arguments.priority,
                        WorkerContract {
                            goal: arguments.goal,
                            allowed_files: arguments.allowed_files,
                            forbidden_files: arguments.forbidden_files,
                            time_budget_seconds: arguments.time_budget_seconds,
                            token_budget: arguments.token_budget,
                            expected_output: arguments.expected_output,
                            validation_rules: arguments.validation_rules,
                        },
                    )?;
                    orchestrator.add_task(&task)?;
                    println!("{}", serde_json::to_string_pretty(&task)?);
                }
                TaskCommand::List { json } => {
                    let tasks = orchestrator.store().list_tasks()?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&tasks)?);
                    } else {
                        for task in tasks {
                            println!(
                                "{:<8} {:<14} {:<38} {}",
                                task.status, task.worker, task.id, task.title
                            );
                        }
                    }
                }
                TaskCommand::Ready { id } | TaskCommand::Retry { id } => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&orchestrator.mark_ready(&id)?)?
                    );
                }
                TaskCommand::Verification { id } => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(
                            &orchestrator.store().latest_verification(&id)?
                        )?
                    );
                }
            }
        }
        Command::RunOnce => {
            let orchestrator = Arc::new(Orchestrator::production(&project)?);
            orchestrator.preflight().await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&orchestrator.run_once().await?)?
            );
        }
        Command::RunLoop => {
            let orchestrator = Arc::new(Orchestrator::production(&project)?);
            orchestrator.preflight().await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&orchestrator.run_loop().await?)?
            );
        }
        Command::Serve { bind } => {
            let orchestrator = Arc::new(Orchestrator::production(&project)?);
            orchestrator.recover_after_restart().await?;
            api::serve(orchestrator, bind).await?;
        }
        Command::Memory { query, limit } => {
            let store = MemoryStore::open(&project)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&store.search_memory(&query, limit.clamp(1, 100))?)?
            );
        }
    }
    Ok(())
}

fn tool_check(name: &'static str, sandbox: &ProjectSandbox, command: &str) -> DoctorCheck {
    let configured = PathBuf::from(command);
    let resolved = if configured.is_absolute() {
        sandbox
            .relative(&configured)
            .and_then(|relative| sandbox.resolve(relative))
    } else {
        sandbox.resolve(&configured)
    };
    match resolved {
        Ok(path) => DoctorCheck {
            name,
            ok: path.is_file(),
            detail: path.display().to_string(),
        },
        Err(error) => DoctorCheck {
            name,
            ok: false,
            detail: error.to_string(),
        },
    }
}
