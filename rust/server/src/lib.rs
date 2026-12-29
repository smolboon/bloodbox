//! The smortbox server: an HTTP API that records sandboxes and runs their microVMs.

pub mod api;
pub mod archive;
pub(crate) mod cdp;
mod clean_up;
pub mod cli;
pub mod config;
pub mod crypto;
pub mod docker;
pub mod fake;
pub mod firecracker;
pub mod fleet;
mod http;
pub mod live;
pub(crate) mod metrics;
pub mod orchestrator;
pub mod outbound;
pub mod preview;
pub mod public_url;
pub mod sandboxes;
mod saving;
pub mod shell;
pub mod store;
mod terminal;
pub mod top;
pub mod web;
pub mod webhooks;
