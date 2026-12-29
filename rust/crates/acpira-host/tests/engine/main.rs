//! Engine tests, one module per former TS suite (test/<name>.test.ts), built into a single test binary

#![allow(clippy::cloned_ref_to_slice_refs, reason = "`[x.clone()]` reads better than `slice::from_ref(&x)` on the expected side of an assertion")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::string_slice, reason = "test code")]

mod support;

mod accounts;
mod acp_session;
mod agent_process;
mod bridge;
mod builtin_agent;
mod compaction;
mod decision;
#[cfg(target_os = "macos")]
mod computer;
mod failures;
mod golden;
mod harness;
mod inventory;
mod local_accounts;
mod machine_engine;
mod normalize;
mod plans;
mod perf_ab;
// Plugin runtimes are Node scripts driven over Unix process groups; every case in these two is Unix-only
#[cfg(unix)]
mod plugin_hooks;
#[cfg(unix)]
mod plugins;
mod preview;
mod questions;
mod registry;
mod relay;
mod remote_claude;
mod remote_codex;
mod remote_connections;
mod remote_peer;
mod remote_feed;
mod remote_peer_lists;
mod remote_side_chat;
mod remote_takeover;
mod remote_workspace;
mod remote_helper;
mod remote_models;
mod remote_store;
mod session_library;
mod session_manager;
mod store;
mod subagents;
