//! lan-coders: manage the coding-agent machines of a LAN from one small
//! gateway. See `STACK.md` and the latest `ROADMAP/` directory.

pub mod access;
pub mod agents;
pub mod cli;
pub mod db;
pub mod detect;
pub mod keys;
pub mod machines;
pub mod net;
pub mod power;
pub mod probe;
pub mod remote;
pub mod ssh;
pub mod tmux;
pub mod web;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
