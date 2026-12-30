use std::process::ExitCode;

use clap::{Parser, Subcommand};
use tracing_subscriber::{EnvFilter, prelude::*};

use joons_obsidian::guide;
use joons_obsidian::mcp::serve_stdio;
use joons_obsidian::tools;
use joons_obsidian::{MODULE, REVISION};

#[derive(Parser)]
#[command(name = "joons-obsidian", version = REVISION, about = MODULE)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Search with the Omnisearch plugin HTTP API.
    SearchOmnisearch { query: String },
    /// Search with the official Obsidian CLI.
    SearchCli {
        query: String,
        #[arg(long)]
        vault: Option<String>,
    },
    /// Search with the Local REST API plugin.
    SearchRest { query: String },
    /// Fallback search with ripgrep in a vault folder.
    SearchRg { pattern: String, vault: String },
    /// Read one note.
    Read { vault: String, path: String },
    /// List Markdown notes in a vault folder.
    List { vault: String },
    /// Report broken wikilink targets.
    Links { vault: String },
    /// Read an official Obsidian skill guide (no topic: index).
    Guide { topic: Option<String> },
    /// Check helper names without executing them or displaying paths.
    Programs,
    /// Run the MCP server over stdio.
    Serve,
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    // rmcp logs full request/response bodies, including errors at WARN.
    // A verbose environment setting must not re-enable those events.
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::filter::filter_fn(|meta| {
            meta.target().split("::").next() != Some("rmcp")
                && !meta
                    .module_path()
                    .is_some_and(|path| path.starts_with("rmcp::"))
        }))
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_target(false),
        )
        .try_init();
}

#[tokio::main]
async fn main() -> ExitCode {
    init_tracing();
    let cli = Cli::parse();
    let result = match cli.command {
        Command::SearchOmnisearch { query } => tools::search_omnisearch(&query).await,
        Command::SearchCli { query, vault } => {
            tools::search_cli(&query, vault.as_deref(), None, None, None, None).await
        }
        Command::SearchRest { query } => tools::search_rest(&query).await,
        Command::SearchRg { pattern, vault } => tools::search_rg(&pattern, &vault).await,
        Command::Read { vault, path } => tools::read(&vault, &path).await,
        Command::List { vault } => tools::list(&vault, None).await,
        Command::Links { vault } => tools::links(&vault).await,
        Command::Guide { topic } => guide::guide(topic.as_deref()),
        Command::Programs => Ok(joons_obsidian::programs::report()),
        Command::Serve => {
            return match serve_stdio().await {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("error: mcp server error: {e}");
                    ExitCode::FAILURE
                }
            };
        }
    };
    match result {
        Ok(value) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&value).unwrap_or_default()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
