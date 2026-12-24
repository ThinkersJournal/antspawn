// SPDX-License-Identifier: MIT OR Apache-2.0
//! Adapters that feed AntSpawn jobs from an outside queue. Design notes sit beside the code in
//! `docs/`: `github` holds the types and policy (no network code), `github_client` the real client.

pub mod account_backend;
pub mod command;
pub mod config_file;
pub mod dispatch;
pub mod egress_policy;
pub mod failed_logs;
pub mod github;
pub mod github_client;
pub mod guest_secret;
pub mod handoff;
pub mod jit_host;
pub mod routing;
pub mod runner_cache;
pub mod runner_pin;
pub mod runner_stage;
pub mod status;
pub mod vm_backend;
pub mod vm_host_config;
pub mod watcher;
