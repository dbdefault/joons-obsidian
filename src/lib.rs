//! JOONS 3.0 - JOONS Obsidian 261220
//!
//! Obsidian vault module. Four pure connection paths are exposed
//! as separate tools and never merged: Omnisearch (HTTP), the
//! official Obsidian CLI, the Local REST API plugin (HTTP), and
//! the Obsidian MCP mode of Local REST API (documented in the
//! README; this module calls the same plugin over HTTP). ripgrep
//! is the explicit fallback when the Obsidian app is not running,
//! and its results say so. No resident index is built here, no
//! paid service is used, and vault sync is Syncthing (documented,
//! not installed by this module).
//!
//! Wiki digest follows the Obsidian standard way (wikilinks,
//! frontmatter, tags) and is implemented as Rust code in this
//! module. Markdown output follows the Obsidian pure standard.
//! Converting existing files is the separate notes.standardize
//! tool: original preserved, approval gate applies.

mod append_lock;
pub mod guide;
pub mod mcp;
pub mod programs;
pub mod tools;

pub const PRODUCT: &str = "JOONS 3.0";
pub const MODULE: &str = "JOONS Obsidian 261220";
pub const REVISION: &str = "261220";
pub const SCHEMA_VERSION: u32 = 1;
pub const BUILD_COMMIT: &str = env!("JOONS_BUILD_COMMIT");
