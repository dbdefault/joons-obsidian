use std::collections::BTreeMap;
use std::sync::Arc;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ErrorData, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ServerHandler, ServiceExt, transport::stdio};
use serde_json::{Map, Value, json};

use crate::guide;
use crate::tools::{self, ObsidianError};
use crate::{MODULE, REVISION};

fn schema(props: &[(&str, &str)], required: &[&str]) -> Arc<Map<String, Value>> {
    let mut properties = Map::new();
    for (name, desc) in props {
        properties.insert(
            name.to_string(),
            json!({"type": "string", "description": desc}),
        );
    }
    let value = json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    });
    Arc::new(value.as_object().unwrap().clone())
}

fn probe_response(tool: &str) -> Option<Value> {
    // Isolated contract probe: never touch live programs or files.
    if std::env::var("JOONS_CONTRACT_PROBE").as_deref() == Ok("1") {
        Some(json!({"ok": true, "probe": true, "tool": tool,
            "note": "isolated contract probe; no live program executed"}))
    } else {
        None
    }
}

fn annotations(read_only: bool) -> ToolAnnotations {
    ToolAnnotations::new()
        .read_only(read_only)
        .destructive(!read_only)
        .idempotent(read_only)
        .open_world(false)
}

struct ToolDef {
    name: &'static str,
    description: &'static str,
    props: &'static [(&'static str, &'static str)],
    required: &'static [&'static str],
    read_only: bool,
}

const TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "notes.guide",
        description: "Read an official Obsidian skill guide. No topic: index of 7 skills. Topics: markdown, bases, canvas, cli, headless, defuddle, knap.",
        props: &[("topic", "Guide topic (optional)")],
        required: &[],
        read_only: true,
    },
    ToolDef {
        name: "notes.search_omnisearch",
        description: "Optional: requires a running Obsidian app and Omnisearch HTTP API. Use notes.search_rg without plugins.",
        props: &[("query", "Search query")],
        required: &["query"],
        read_only: true,
    },
    ToolDef {
        name: "notes.search_cli",
        description: "Optional: requires the running app and Obsidian CLI on PATH. Otherwise use notes.search_rg.",
        props: &[
            ("query", "Search query"),
            ("vault", "Vault name (optional)"),
        ],
        required: &["query"],
        read_only: true,
    },
    ToolDef {
        name: "notes.search_rest",
        description: "Optional: requires a running loopback Local REST API plugin and JOONS_OBSIDIAN_REST_KEY. Otherwise use notes.search_rg.",
        props: &[("query", "Search query")],
        required: &["query"],
        read_only: true,
    },
    ToolDef {
        name: "notes.search_rg",
        description: "Fallback vault search with ripgrep when the Obsidian app is not running; result says it is the fallback.",
        props: &[
            ("pattern", "Search pattern"),
            ("vault", "Vault folder path"),
            (
                "links",
                "Set to follow for trusted stable trees. Outside targets require JOONS_OBSIDIAN_LINK_ROOTS on the host.",
            ),
        ],
        required: &["pattern", "vault"],
        read_only: true,
    },
    ToolDef {
        name: "notes.read",
        description: "Read one note from a vault folder.",
        props: &[
            ("vault", "Vault folder path"),
            ("path", "Note path inside vault"),
        ],
        required: &["vault", "path"],
        read_only: true,
    },
    ToolDef {
        name: "notes.write",
        description: "Create or append a note. No overwrite, no delete. Detail: notes.guide topic=markdown.",
        props: &[
            ("vault", "Vault folder path"),
            ("path", "Note path inside vault"),
            ("content", "Markdown content"),
            ("mode", "create or append"),
        ],
        required: &["vault", "path", "content", "mode"],
        read_only: false,
    },
    ToolDef {
        name: "notes.list",
        description: "List Markdown notes under a vault folder. For UNTRUSTED_MOUNT use an authorized original vault path, not a junction.",
        props: &[
            ("vault", "Vault folder path"),
            ("path", "Folder inside vault (optional)"),
        ],
        required: &["vault"],
        read_only: true,
    },
    ToolDef {
        name: "notes.links",
        description: "Collect wikilink targets and report broken ones with no matching note.",
        props: &[("vault", "Vault folder path")],
        required: &["vault"],
        read_only: true,
    },
    ToolDef {
        name: "wiki.sources",
        description: "List source notes for wiki digest under a folder, with frontmatter titles.",
        props: &[
            ("vault", "Vault folder path"),
            ("path", "Folder inside vault"),
        ],
        required: &["vault", "path"],
        read_only: true,
    },
    ToolDef {
        name: "wiki.write",
        description: "Create one wiki page with Obsidian-standard frontmatter. Requires user approval.",
        props: &[
            ("vault", "Vault folder path"),
            ("path", "Wiki page path inside vault"),
            ("content", "Markdown content"),
        ],
        required: &["vault", "path", "content"],
        read_only: false,
    },
    ToolDef {
        name: "notes.standardize",
        description: "Write a standardized copy (<name>.standard.md) with Obsidian frontmatter and wikilinks; original preserved. Requires user approval.",
        props: &[
            ("vault", "Vault folder path"),
            ("path", "Note path inside vault"),
        ],
        required: &["vault", "path"],
        read_only: false,
    },
];

#[derive(Clone, Default)]
pub struct ObsidianServer;

impl ObsidianServer {
    fn tools(&self) -> Vec<Tool> {
        TOOLS
            .iter()
            .map(|def| {
                let mut tool = Tool::new(
                    def.name,
                    def.description,
                    schema(def.props, if def.read_only { &[] } else { def.required }),
                );
                tool.annotations = Some(annotations(def.read_only));
                tool
            })
            .collect()
    }
}

fn arg<'a>(args: &'a BTreeMap<String, Value>, name: &str) -> Result<&'a str, ErrorData> {
    args.get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| ErrorData::invalid_params(format!("missing string argument '{name}'"), None))
}

fn opt_arg<'a>(args: &'a BTreeMap<String, Value>, name: &str) -> Option<&'a str> {
    args.get(name).and_then(Value::as_str)
}

fn map_err(e: ObsidianError) -> ErrorData {
    match e {
        ObsidianError::Invalid(m) => ErrorData::invalid_params(m, None),
        ObsidianError::MissingProgram(p) => ErrorData::internal_error(
            format!("pure program '{p}' is not installed or not on PATH"),
            None,
        ),
        ObsidianError::Io(m) => ErrorData::internal_error(m, None),
        ObsidianError::NoteIo { code, source } => {
            let data = Some(json!({"error_code": code}));
            let message = if code == "UNTRUSTED_MOUNT" {
                format!("{code}: {source}. Use an authorized original vault path, not a junction.")
            } else {
                format!("{code}: {source}")
            };
            if code == "NOT_FOUND" {
                ErrorData::invalid_params(message, data)
            } else {
                ErrorData::internal_error(message, data)
            }
        }
    }
}

impl ServerHandler for ObsidianServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("joons-obsidian", REVISION).with_title(MODULE))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let args: BTreeMap<String, Value> =
            request.arguments.unwrap_or_default().into_iter().collect();
        if TOOLS
            .iter()
            .any(|d| d.name == request.name.as_ref() && d.read_only)
            && let Some(probe) = probe_response(request.name.as_ref())
        {
            return Ok(CallToolResult::structured(probe).into());
        }
        let value = match request.name.as_ref() {
            "notes.guide" => guide::guide(opt_arg(&args, "topic")),
            "notes.search_omnisearch" => tools::search_omnisearch(arg(&args, "query")?).await,
            "notes.search_cli" => {
                tools::search_cli(arg(&args, "query")?, opt_arg(&args, "vault")).await
            }
            "notes.search_rest" => tools::search_rest(arg(&args, "query")?).await,
            "notes.search_rg" => {
                let pattern = arg(&args, "pattern")?;
                let vault = arg(&args, "vault")?;
                match opt_arg(&args, "links") {
                    None => tools::search_rg(pattern, vault).await,
                    Some("follow") => tools::search_rg_with_links(pattern, vault, true).await,
                    Some(_) => {
                        return Err(ErrorData::invalid_params("expected links=follow", None));
                    }
                }
            }
            "notes.read" => tools::read(arg(&args, "vault")?, arg(&args, "path")?).await,
            "notes.write" => {
                tools::write(
                    arg(&args, "vault")?,
                    arg(&args, "path")?,
                    arg(&args, "content")?,
                    arg(&args, "mode")?,
                )
                .await
            }
            "notes.list" => tools::list(arg(&args, "vault")?, opt_arg(&args, "path")).await,
            "notes.links" => tools::links(arg(&args, "vault")?).await,
            "wiki.sources" => tools::wiki_sources(arg(&args, "vault")?, arg(&args, "path")?).await,
            "wiki.write" => {
                tools::wiki_write(
                    arg(&args, "vault")?,
                    arg(&args, "path")?,
                    arg(&args, "content")?,
                )
                .await
            }
            "notes.standardize" => {
                tools::standardize(arg(&args, "vault")?, arg(&args, "path")?).await
            }
            other => {
                return Err(ErrorData::invalid_params(
                    format!("unknown tool '{other}'"),
                    None,
                ));
            }
        }
        .map_err(map_err)?;
        Ok(CallToolResult::structured(value).into())
    }
}

pub async fn serve_stdio() -> Result<(), Box<dyn std::error::Error>> {
    let server = ObsidianServer;
    server.serve(stdio()).await?.waiting().await?;
    Ok(())
}
