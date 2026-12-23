#![recursion_limit = "256"]

//! `AxiomCLI`'s early, intentionally change-friendly implementation.

pub mod account_store;
pub mod acp;
pub mod agent;
pub mod app;
pub mod audit;
pub mod auth;
pub mod billing;
pub mod composer;
pub mod config;
pub mod desktop_mcp;
pub mod error;
pub mod factory_reset;
pub mod feedback;
pub mod image_tool;
pub(crate) mod local_storage;
pub mod mcp;
#[cfg(target_os = "macos")]
mod native_secrets;
pub mod paths;
pub mod planning;
pub mod policy;
pub mod pricing_tool;
mod process_env;
pub mod provider;
pub mod proxy;
pub mod session;
pub mod session_title;
pub mod slash;
pub mod steering;
pub mod storage_backup;
mod storage_progress;
pub mod tools;
pub mod tui;
pub mod updates;
pub(crate) mod video_frames;
pub mod video_tool;
pub mod web;
pub mod workspace;
pub mod workspace_instructions;

mod tool_display;

pub use error::{AxiomError, Result};
