//! lan-coders: manage the coding-agent machines of a LAN from one small
//! gateway. See `STACK.md` and the latest `ROADMAP/` directory.

pub mod cli;
pub mod web;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
