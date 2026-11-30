#![forbid(unsafe_code)]

//! MCP server for What Is This?.
//!
//! Serves the read-only tools `wit_ask`, `wit_list_providers`,
//! `wit_list_models` and `wit_context_preview` over stdio. See
//! [`server::run`].

mod server;
mod tools;

pub use server::{AppContext, run};
