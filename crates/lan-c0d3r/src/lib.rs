//! lan-c0d3r: manage the coding-agent machines of a LAN from one small
//! gateway. See `STACK.md` and the latest `ROADMAP/` directory.

pub mod access;
pub mod agents;
pub mod auth;
pub mod ci;
pub mod cli;
pub mod db;
pub mod detect;
pub mod host_terminal;
pub mod keys;
pub mod lan;
pub mod machines;
pub mod net;
pub mod power;
pub mod probe;
pub mod release;
pub mod remote;
pub mod service;
pub mod ssh;
pub mod tls;
pub mod tmux;
pub mod totp;
pub mod tunnel;
pub mod web;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
mod windows;

mod windows_helper;
