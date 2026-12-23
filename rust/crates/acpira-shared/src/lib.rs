//! Contracts and pure logic shared by the Acpira host and webview. Each module mirrors the packages/shared file of the
//! same name; the TypeScript side stays the source for the webview, this crate is what the Rust host speaks

// Wire enums mirror TS unions variant for variant; boxing large variants would only reshape the serde layer
#![allow(clippy::large_enum_variant, reason = "wire enums mirror the TypeScript unions")]

pub mod agent_order;
pub mod appearance;
pub mod attachments;
pub mod composer_controls;
pub mod context;
pub mod decision;
pub mod devices;
pub mod export_transcript;
pub mod host_tools;
pub mod i18n;
pub mod inventory;
pub mod media;
#[cfg(feature = "local-ipc")]
pub mod local_ipc;
pub mod model_catalog;
pub mod model_shapes;
pub mod model_sources;
pub mod models;
pub mod num;
pub mod proxy;
pub mod re;
pub mod release;
pub mod plan_execution;
pub mod plugins;
pub mod protocol;
pub mod providers;
pub mod remote;
pub mod session_links;
pub mod session_patch;
pub mod session_window;
pub mod sessions_patch;
pub mod settings;
pub mod shared_config;
pub mod sidecar;
pub mod slash_commands;
pub mod storage;
pub mod subagent_patch;
pub mod subagents;
pub mod time;
pub mod version;
pub mod todo_tools;
pub mod transcript;
pub mod turn_errors;
pub mod turn_settings;
pub mod usage;
#[cfg(windows)]
pub mod win_pipe;
