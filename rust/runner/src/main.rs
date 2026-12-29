//! CLI entry point for `smortbox-runner`.

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use smortbox_runner::{AppState, RunnerConfig, router, spawn_automation_scheduler};
use tokio::net::TcpListener;
use tokio::sync::watch;

#[derive(Debug, Parser)]
#[command(
    name = "smortbox-runner",
    version,
    about = "Multi-harness AI coding agent runtime and Live Teleport server"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Start the `smortbox-runner` HTTP + SSE server.
    Serve {
        /// Host address to bind.
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        /// TCP port to listen on.
        #[arg(long, default_value_t = 8095)]
        port: u16,
        /// Path to the durable `SQLite` database file.
        #[arg(long, default_value = "./smortbox-runner.sqlite")]
        db: PathBuf,
        /// Default workspace path for new threads.
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
        /// Directory used for isolated `git worktree` checkouts.
        #[arg(long)]
        worktrees_dir: Option<PathBuf>,
        /// Path to the host-only PKCS#8 Ed25519 commit signing key.
        #[arg(long)]
        signing_key: Option<PathBuf>,
        /// Base directory holding transient sandbox BYOS auth files wiped on sleep.
        #[arg(long)]
        sandbox_auth_dir: Option<PathBuf>,
        /// Simulate non-mock external harnesses deterministically without spawning live CLIs.
        #[arg(long, default_value_t = false)]
        simulate_harnesses: bool,
        /// Base URL of a live `smortbox` microVM server (falls back to `SMORTBOX_URL`).
        #[arg(long)]
        smortbox_url: Option<String>,
        /// API key for the live `smortbox` server (falls back to `SMORTBOX_API_KEY`).
        #[arg(long)]
        smortbox_api_key: Option<String>,
        /// Base URL of a `blood-browser` pool (falls back to `SMORTBOX_BLOOD_BROWSER_URL`).
        #[arg(long)]
        blood_browser_url: Option<String>,
        /// Bearer token for the `blood-browser` pool (falls back to `SMORTBOX_BLOOD_BROWSER_TOKEN`).
        #[arg(long)]
        blood_browser_token: Option<String>,
        /// Optional bearer token gating runner HTTP routes and `/metrics` (falls back to `RUNNER_TOKEN` / `SMORTBOX_RUNNER_TOKEN`).
        #[arg(long)]
        runner_token: Option<String>,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Commands::Serve {
            host,
            port,
            db,
            workspace,
            worktrees_dir,
            signing_key,
            sandbox_auth_dir,
            simulate_harnesses,
            smortbox_url,
            smortbox_api_key,
            blood_browser_url,
            blood_browser_token,
            runner_token,
        } => {
            if let Err(err) = run_serve(
                &host,
                port,
                db,
                workspace,
                worktrees_dir,
                signing_key,
                sandbox_auth_dir,
                simulate_harnesses,
                smortbox_url,
                smortbox_api_key,
                blood_browser_url,
                blood_browser_token,
                runner_token,
            )
            .await
            {
                eprintln!("smortbox-runner error: {err}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_serve(
    host: &str,
    port: u16,
    db: PathBuf,
    workspace: PathBuf,
    worktrees_dir: Option<PathBuf>,
    signing_key: Option<PathBuf>,
    sandbox_auth_dir: Option<PathBuf>,
    simulate_harnesses: bool,
    smortbox_url: Option<String>,
    smortbox_api_key: Option<String>,
    blood_browser_url: Option<String>,
    blood_browser_token: Option<String>,
    runner_token: Option<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut config = RunnerConfig::new(db, workspace);
    if let Some(dir) = worktrees_dir {
        config.worktrees_dir = dir;
    }
    if let Some(key) = signing_key {
        config.signing_key_path = Some(key);
    }
    if let Some(auth_dir) = sandbox_auth_dir {
        config.sandbox_auth_dir = auth_dir;
    }
    config.simulate_external_harnesses = simulate_harnesses;
    config.smortbox_url = smortbox_url
        .or_else(|| std::env::var("SMORTBOX_URL").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    config.smortbox_api_key = smortbox_api_key
        .or_else(|| std::env::var("SMORTBOX_API_KEY").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    config.blood_browser_url = blood_browser_url
        .or_else(|| std::env::var("SMORTBOX_BLOOD_BROWSER_URL").ok())
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty());
    config.blood_browser_token = blood_browser_token
        .or_else(|| std::env::var("SMORTBOX_BLOOD_BROWSER_TOKEN").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    config.runner_token = runner_token
        .or_else(|| std::env::var("RUNNER_TOKEN").ok())
        .or_else(|| std::env::var("SMORTBOX_RUNNER_TOKEN").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let state = AppState::from_config(&config)?;
    let addr: SocketAddr = format!("{host}:{port}").parse()?;
    let listener = TcpListener::bind(addr).await?;
    let local_addr = listener.local_addr()?;

    eprintln!(
        "smortbox-runner v{} listening on http://{local_addr}",
        env!("CARGO_PKG_VERSION")
    );
    eprintln!("  db: {}", config.db_path.display());
    eprintln!("  workspace: {}", config.default_workspace.display());
    if let Some(url) = &config.smortbox_url {
        eprintln!("  smortbox: {url}");
    }
    if let Some(url) = &config.blood_browser_url {
        eprintln!("  blood-browser: {url}");
    }
    if config.runner_token.is_some() {
        eprintln!("  auth: runner token enabled");
    }
    eprintln!("  ssh-ed25519 fingerprint: {}", state.signer().fingerprint());

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let scheduler_handle = spawn_automation_scheduler(state.clone(), shutdown_rx);
    let app = router(state);

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            let _ = shutdown_tx.send(true);
        })
        .await?;

    let _ = scheduler_handle.await;
    Ok(())
}
