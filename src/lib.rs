//! KmerHosting MCP server: the KmerHosting API as Model Context Protocol tools, over stdio or
//! Streamable HTTP. A Rust port of the TypeScript `@kmerhosting/mcp` 0.4.0.

pub mod client;
pub mod http;
pub mod js;
pub mod operations;
pub mod protocol;
pub mod schemas;
pub mod stdio;
pub mod tools;
pub mod zod;
