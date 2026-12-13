//! The remote control plane.
//!
//! **Owns:** the routing table, the argument specs, the secret redaction
//! rules, and the event policy. (The command gateway impl is
//! `gateway::RemoteCommandGateway`, core-owned since E6/D8.)
//!
//! **Must never contain:** transport and audio. The gateway decides *whether*
//! a command may run and *with which arguments*; it does not move bytes and
//! it does not touch the microphone.
//!
//! Workspace rule: `AGENTS.md` §7.1, `control/`.

pub mod gateway;
pub mod guard;
pub mod routing;

pub use self::{
    guard::{is_command_permitted, is_desktop_command_permitted, ControlOrigin},
    gateway::RemoteCommandGateway,
    routing::{classify_command, get_routing_table, CommandClass},
};
