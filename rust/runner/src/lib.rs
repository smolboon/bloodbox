//! `smortbox-runner`: Multi-harness AI coding agent runtime, Command Guard,
//! server-side Ed25519 SSH commit signing, durable `SQLite` event journal,
//! Zerg multi-agent swarms, and Live Teleport (`Local <-> Cloud`) engine.

#![forbid(unsafe_code)]

pub mod api;
pub mod git;
pub mod guard;
pub mod harness;
pub mod sandbox_client;
pub mod signing;
pub mod store;
pub mod teleport;
pub mod workspace;

pub use api::{AppState, RunnerConfig, ThreadEvent, router, spawn_automation_scheduler};
pub use sandbox_client::{
    BrowserOpResult, ExecResult, SandboxClient, SandboxClientError, SandboxFileEntry, SandboxInfo,
    SandboxSnapshotInfo,
};
