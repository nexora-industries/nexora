//! Standalone agent runtime for protocol v1. This crate depends on the
//! protocol types only; it deliberately knows nothing about sqlx, Docker,
//! HTTP servers or platform business tables.

pub mod client;
pub mod git;
pub mod logging;
pub mod mcp;
pub mod runtime;
pub mod schema_validate;
pub mod tasks;
pub mod tools;
