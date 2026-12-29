//! CLI entry point for the `smortbox-cloud` multi-tenant control plane.

#![forbid(unsafe_code)]

use std::env;
use std::error::Error;
use std::net::IpAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use smortbox_cloud::api::{self, CloudState};
use smortbox_cloud::crypto::MasterKey;
use smortbox_cloud::store::Store;
use tokio::net::TcpListener;

/// Multi-tenant control plane for Smortbox Cloud.
#[derive(Parser)]
#[command(name = "smortbox-cloud", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start the HTTP control plane and hosted MCP server.
    Serve {
        /// Port to bind the HTTP listener on.
        #[arg(long, default_value_t = 8090)]
        port: u16,
        /// IP address to bind the HTTP listener on.
        #[arg(long, default_value = "127.0.0.1")]
        host: IpAddr,
        /// Path to the `SQLite` database file.
        #[arg(long, default_value = "smortbox-cloud.db")]
        db: PathBuf,
        /// 64-char hex `AES-256-GCM` master encryption key (or `SMORTBOX_CLOUD_MASTER_KEY`).
        #[arg(long)]
        master_key_hex: Option<String>,
        /// Internal shared token accepted from fleet `smortbox-node` hosts (or `SMORTBOX_CLOUD_NODE_TOKEN`).
        #[arg(long)]
        node_token: Option<String>,
        /// Stripe webhook signing secret (`whsec_...`) for `POST /v1/billing/webhook/stripe` (or `SMORTBOX_STRIPE_WEBHOOK_SECRET`).
        #[arg(long)]
        stripe_webhook_secret: Option<String>,
        /// Shared `blood-browser` worker pool URL for `/v1/browser/*` (or `SMORTBOX_BLOOD_BROWSER_URL`).
        #[arg(long)]
        blood_browser_url: Option<String>,
        /// Bearer token sent to the shared `blood-browser` worker pool (or `SMORTBOX_BLOOD_BROWSER_TOKEN`).
        #[arg(long)]
        blood_browser_token: Option<String>,
        /// Override per-organization rate limit in requests per minute (or `SMORTBOX_CLOUD_RATE_LIMIT_RPM`).
        #[arg(long)]
        rate_limit_rpm: Option<u32>,
        /// Heartbeat age threshold in seconds before a node is marked degraded and skipped by the scheduler; 0 disables expiry (default 90; or `SMORTBOX_CLOUD_NODE_STALE_SECS`).
        #[arg(long)]
        node_stale_secs: Option<i64>,
    },
}

struct ServeConfig {
    host: IpAddr,
    port: u16,
    db: PathBuf,
    master_key_hex: Option<String>,
    node_token: Option<String>,
    stripe_webhook_secret: Option<String>,
    blood_browser_url: Option<String>,
    blood_browser_token: Option<String>,
    rate_limit_rpm: Option<u32>,
    node_stale_secs: Option<i64>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("smortbox-cloud: failed to build tokio runtime: {err}");
            return ExitCode::FAILURE;
        }
    };

    let result = match cli.command {
        Command::Serve {
            port,
            host,
            db,
            master_key_hex,
            node_token,
            stripe_webhook_secret,
            blood_browser_url,
            blood_browser_token,
            rate_limit_rpm,
            node_stale_secs,
        } => runtime.block_on(serve(ServeConfig {
            host,
            port,
            db,
            master_key_hex,
            node_token,
            stripe_webhook_secret,
            blood_browser_url,
            blood_browser_token,
            rate_limit_rpm,
            node_stale_secs,
        })),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("smortbox-cloud: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn serve(cfg: ServeConfig) -> Result<(), Box<dyn Error>> {
    let key_hex = cfg
        .master_key_hex
        .or_else(|| env::var("SMORTBOX_CLOUD_MASTER_KEY").ok());
    let master_key = match key_hex {
        Some(hex) if !hex.trim().is_empty() => MasterKey::from_hex(&hex)?,
        _ => {
            eprintln!(
                "smortbox-cloud: SMORTBOX_CLOUD_MASTER_KEY not set; generated an ephemeral master key for this run"
            );
            MasterKey::generate()?
        }
    };

    let store = Store::open(&cfg.db, master_key)?;
    let mut state = CloudState::new(store);
    if let Some(token) = cfg
        .node_token
        .or_else(|| env::var("SMORTBOX_CLOUD_NODE_TOKEN").ok())
    {
        state = state.with_node_token(token);
    }
    if let Some(secret) = cfg
        .stripe_webhook_secret
        .or_else(|| env::var("SMORTBOX_STRIPE_WEBHOOK_SECRET").ok())
    {
        state = state.with_stripe_webhook_secret(secret);
    }
    if let Some(url) = cfg
        .blood_browser_url
        .or_else(|| env::var("SMORTBOX_BLOOD_BROWSER_URL").ok())
    {
        let token = cfg
            .blood_browser_token
            .or_else(|| env::var("SMORTBOX_BLOOD_BROWSER_TOKEN").ok())
            .filter(|t| !t.trim().is_empty());
        if !url.trim().is_empty() {
            state = state.with_blood_browser(url, token);
        }
    }
    let rate_limit_rpm = match cfg.rate_limit_rpm {
        Some(rpm) => Some(rpm),
        None => match env::var("SMORTBOX_CLOUD_RATE_LIMIT_RPM") {
            Ok(raw) if !raw.trim().is_empty() => Some(raw.trim().parse::<u32>().map_err(|err| {
                format!("invalid SMORTBOX_CLOUD_RATE_LIMIT_RPM value '{raw}': {err}")
            })?),
            _ => None,
        },
    };
    if rate_limit_rpm.is_some() {
        state = state.with_rate_limit_rpm(rate_limit_rpm);
    }
    let node_stale_secs = match cfg.node_stale_secs {
        Some(secs) => Some(secs),
        None => match env::var("SMORTBOX_CLOUD_NODE_STALE_SECS") {
            Ok(raw) if !raw.trim().is_empty() => Some(raw.trim().parse::<i64>().map_err(|err| {
                format!("invalid SMORTBOX_CLOUD_NODE_STALE_SECS value '{raw}': {err}")
            })?),
            _ => None,
        },
    };
    if let Some(secs) = node_stale_secs {
        if secs < 0 {
            return Err("node_stale_secs must be >= 0 (use 0 to disable expiry)".into());
        }
        state = state.with_node_stale_secs(secs);
    }

    let listener = TcpListener::bind((cfg.host, cfg.port)).await?;
    eprintln!(
        "smortbox-cloud: listening on http://{}:{} (db: {})",
        cfg.host,
        cfg.port,
        cfg.db.display()
    );

    let app = api::router(state);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigint = signal(SignalKind::interrupt()).ok();
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            () = async {
                if let Some(ref mut s) = sigint {
                    let _ = s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
            () = async {
                if let Some(ref mut s) = sigterm {
                    let _ = s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
