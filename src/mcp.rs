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

fn is_numeric_field(name: &str) -> bool {
    matches!(name, "limit" | "offset")
}

fn schema(props: &[(&str, &str)], required: &[&str]) -> Arc<Map<String, Value>> {
    let mut properties = Map::new();
    for (name, desc) in props {
        let kind = if is_numeric_field(name) {
            json!(["string", "integer"])
        } else {
            json!("string")
        };
        properties.insert(name.to_string(), json!({"type": kind, "description": desc}));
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
        name: "notes.programs",
        description: "Check fixed helper names on the selected PC without running them or returning paths. No arguments. Check rg for list, search_rg, links and wiki.sources. This does not test vault access, running apps, plugins or credentials. A found file does not guarantee successful execution.",
        props: &[],
        required: &[],
        read_only: true,
    },
    ToolDef {
        name: "notes.guide",
        description: "Read an official Obsidian skill guide. Before writing, use topic=markdown for the official skill plus separate JOONS recording_policy. No topic: index. Allowed topics: index, markdown, bases, canvas, cli, headless, defuddle, knap, vaults. topic=vaults lists registered vault names on this host. An unknown topic returns INVALID_ARGUMENT with that list.",
        props: &[("topic", "Guide topic (optional)")],
        required: &[],
        read_only: true,
    },
    ToolDef {
        name: "notes.vaults",
        description: "List registered filesystem vault names on this PC. No paths or access checks. Reuse executed_on as target_pc and a listed name as vault for notes.read or notes.search_rg. Continue with next_offset as offset. offset must be an unsigned decimal string or integer from 0 to total. Desktop and plugin vaults are separate. wiki.write needs an explicit absolute wiki vault.",
        props: &[(
            "offset",
            "Optional unsigned decimal string or integer from next_offset; 0 to total",
        )],
        required: &[],
        read_only: true,
    },
    ToolDef {
        name: "notes.search_omnisearch",
        description: "Optional host plugin search. Requires a running Obsidian app and Omnisearch HTTP API on the selected PC; otherwise NOT_CONFIGURED. The plugin determines the vault. query must be nonempty. Optional limit is 1-500 and defaults to 100. Results include truncated, total and returned. stdout is also capped at 200000 characters. Use notes.search_rg for an explicit vault or folder, or without plugins.",
        props: &[
            ("query", "Nonempty search query"),
            (
                "limit",
                "Optional result cap as decimal string or integer 1-500; default 100",
            ),
        ],
        required: &["query"],
        read_only: true,
    },
    ToolDef {
        name: "notes.search_cli",
        description: "Use the Obsidian CLI only in an interactive session with the app confirmed already running, the CLI on PATH, and a configured app vault on that PC. Missing CLI is EXECUTABLE_NOT_FOUND. The CLI can open the app. A stalled CLI returns TIMEOUT after 45s. Use a relative path or omit it. For unattended work use notes.search_rg on an approved folder. format must be text (default) or json. limit must be a decimal string or integer 1-500 and defaults to 100. Invalid format or limit returns INVALID_ARGUMENT. stdout is capped at 200000 characters. For format=json, parse the JSON in stdout. Use notes.read for the note body.",
        props: &[
            ("query", "Nonempty search query"),
            (
                "vault",
                "Obsidian app vault name or ID. Omit only for the current app context. JOONS aliases are not resolved.",
            ),
            ("path", "Folder path inside vault (optional)"),
            (
                "limit",
                "Maximum results as decimal string or integer 1-500; default 100",
            ),
            (
                "format",
                "Use text (default) or json. The wrapper returns stdout as a string.",
            ),
        ],
        required: &["query"],
        read_only: true,
    },
    ToolDef {
        name: "notes.search_rest",
        description: "Optional host plugin search. Requires a running loopback Local REST API plugin and JOONS_OBSIDIAN_REST_KEY on the selected PC; a missing key or unreachable plugin returns NOT_CONFIGURED. The plugin determines the vault. query must be nonempty. Optional limit is 1-500 and defaults to 100. Results include truncated, total and returned. stdout is also capped at 200000 characters. Use notes.search_rg for an explicit vault or folder, or without plugins.",
        props: &[
            ("query", "Nonempty search query"),
            (
                "limit",
                "Optional result cap as decimal string or integer 1-500; default 100",
            ),
        ],
        required: &["query"],
        read_only: true,
    },
    ToolDef {
        name: "notes.search_rg",
        description: "Fallback single-line ripgrep search: {\"vault\":\"/data/notes\",\"pattern\":\"date\"}. Use a registered name from notes.vaults on the same PC or the exact absolute root of a registered or default vault. If vault is omitted, this host uses JOONS_OBSIDIAN_DEFAULT_VAULT when set; a gateway may also inject a host default, which can be a parent workspace rather than one registered vault. The result vault field is the folder actually searched. matches lists distinct files on this page. Each page holds at most 32768 bytes of raw ripgrep output. If encoding_lossy=true, reopen with notes.read and check the encoding before editing. Exit 1 means no matches in the searched scope. Reuse executed_on as target_pc, vault and matches[].relative_path as path for notes.read/write, or matches[].absolute_path for files.read/write. Only .md notes are searched. Supply a nonempty relative folder or omit it to search across the vault. Use files.search for other approved text files. Continue only with this tool's returned next_offset on the same host, vault and inputs. Never guess offsets or reuse wiki.sources cursors.",
        props: &[
            ("pattern", "Search pattern"),
            (
                "folder",
                "Existing subfolder relative to the vault; omit to search all",
            ),
            ("offset", "Optional next_offset from the previous page"),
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
        description: "Read {\"vault\":\"/data/notes\",\"path\":\"work/a.md\"}. Check truncated and encoding_lossy independently. If encoding_lossy is true, verify the original encoding before editing. Full reads include raw-byte sha256 and version_token. For a truncated preview use files.read with mode=info and an absolute path. Use a registered name or the exact absolute root of a registered or default vault and a relative path. Keep executed_on as target_pc. On Linux use a relative path such as vscode/README.md and check separators before creating a missing note. For a wikilink, resolve the file first and omit the display alias and heading or block reference. For VAULT_NOT_FOUND call notes.vaults on the same PC; PARENT_DIRECTORY_NOT_FOUND or FILE_NOT_FOUND: check spelling and list before creating. On PERMISSION_DENIED stop and request access.",
        props: &[
            ("vault", "Vault folder path"),
            (
                "path",
                "Relative note path inside vault only (do not append #heading anchors)",
            ),
        ],
        required: &["vault", "path"],
        read_only: true,
    },
    ToolDef {
        name: "notes.write",
        description: "Approved write: {\"vault\":\"/data/notes\",\"path\":\"work/a.md\",\"mode\":\"create\",\"content\":\"# Example\"}. Use a registered name or the exact absolute root of a registered or default vault; no traversal. create makes missing parents, never the vault. FILE_ALREADY_EXISTS: read first. append needs an existing note. Use expected_version from the last full read, verified create or guarded append. On VERSION_MISMATCH or WRITE_OUTCOME_UNKNOWN recheck the note before retrying. First read notes.guide topic=markdown, vault settings, template and related notes. New managed MD: YAML title/date/tags/aliases, H1, dated sources and verified links. No second header. Reopen via notes.read on the same host and check content, properties, evidence and links.",
        props: &[
            ("vault", "Vault folder path"),
            ("path", "Note path inside vault"),
            ("content", "Markdown content"),
            (
                "mode",
                "create: new file and missing parents; append: existing file only",
            ),
            (
                "expected_version",
                "Optional for append only. Use the latest sha256: version_token for this PC, vault and path. A mismatch writes nothing.",
            ),
        ],
        required: &["vault", "path", "content", "mode"],
        read_only: false,
    },
    ToolDef {
        name: "notes.list",
        description: "List Markdown notes under a vault folder. Results are unsorted. Use wiki.sources for original sources in path order. Verify the relevant date in the note before calling it the latest. Omit path only for the vault root. If vault is omitted, this host uses JOONS_OBSIDIAN_DEFAULT_VAULT when set; a gateway may inject a parent workspace default. The result includes the vault actually listed. stdout is capped at 200000 characters; check truncated. Display paths may be absolute. For notes.read use a path relative to the same vault, such as notes.search_rg matches[].relative_path. For UNTRUSTED_MOUNT use an authorized original vault path, not a junction.",
        props: &[
            ("vault", "Vault folder path"),
            ("path", "Folder inside vault (optional)"),
        ],
        required: &["vault"],
        read_only: true,
    },
    ToolDef {
        name: "notes.links",
        description: "Collect wikilink targets and report broken ones with no matching note. After local lookup, a registered vault prefix can identify a Markdown note on the same host. Ordinary Markdown links are outside this check. If vault is omitted, this host uses JOONS_OBSIDIAN_DEFAULT_VAULT when set; a gateway may inject a parent workspace default. Returns broken_count, at most 500 broken_targets per page (default 200), truncated and next_offset. Continue with next_offset as offset.",
        props: &[
            ("vault", "Vault folder path"),
            (
                "limit",
                "Optional broken-target page size as decimal string or integer 1-500; default 200",
            ),
            ("offset", "Optional next_offset from the previous page"),
        ],
        required: &["vault"],
        read_only: true,
    },
    ToolDef {
        name: "wiki.sources",
        description: "List source notes with frontmatter titles in path order. The title preview supports simple single-line text. Block titles and inline comments can yield null. Read the note to verify. Use an empty path only for the vault root. If vault is omitted, this host uses JOONS_OBSIDIAN_DEFAULT_VAULT when set; a gateway may inject a parent workspace default. The result vault is the folder actually listed. Pages hold at most 500 sources; check truncated and total. Pass this tool's next_offset unchanged as offset on the same host and vault until null. Never use notes.search_rg offsets. Restart if the file list changes. offset must be an unsigned decimal string or integer from 0 to total; offset equal to total returns an empty page, and a larger offset returns INVALID_ARGUMENT with the allowed range.",
        props: &[
            ("vault", "Vault folder path"),
            ("path", "Folder inside vault"),
            (
                "offset",
                "Nonnegative decimal string or integer from next_offset; 0 to total; omit for the first page",
            ),
        ],
        required: &["vault", "path"],
        read_only: true,
    },
    ToolDef {
        name: "wiki.write",
        description: "Explicit absolute wiki vault required. Never pass a repository alias. Check absolute_path in the receipt. Manual digest only on user request and approval. Read notes.guide topic=markdown and original sources, not summaries. Supply YAML title/date/tags/aliases/source/updated, H1 and verified links. Reopen via notes.read and check evidence, numbers and links. Never run on ordinary saves.",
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
        description: "Only on separate approval: create a review copy (<name>.standard.md), never replace the original. Read notes.guide topic=markdown and check for existing copies first. Reopen both; compare meaning, numbers, YAML, sources and full link targets before any approved promotion.",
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

// A local source default is opt-in. Keep the allowlist explicit so new tools,
// plugin contexts and wiki destinations never acquire a path by accident.
fn source_default(tool: &str) -> Option<String> {
    if !matches!(
        tool,
        "notes.read"
            | "notes.list"
            | "notes.search_rg"
            | "notes.links"
            | "notes.write"
            | "notes.standardize"
            | "wiki.sources"
    ) {
        return None;
    }
    std::env::var("JOONS_OBSIDIAN_DEFAULT_VAULT")
        .ok()
        .filter(|root| std::path::Path::new(root).is_absolute())
}

impl ObsidianServer {
    fn tools(&self) -> Vec<Tool> {
        TOOLS
            .iter()
            .map(|def| {
                let mut required = def.required.to_vec();
                if source_default(def.name).is_some() {
                    required.retain(|&key| key != "vault");
                }
                let mut tool = Tool::new(def.name, def.description, schema(def.props, &required));
                tool.annotations = Some(annotations(def.read_only));
                tool
            })
            .collect()
    }
}

// JSON integers are normalized to decimal strings so the schema's string
// and integer forms share one validation path.
fn normalize_numeric_fields(args: &mut Map<String, Value>) {
    for key in ["limit", "offset"] {
        let Some(Value::Number(number)) = args.get(key) else {
            continue;
        };
        let text = number
            .as_i64()
            .map(|value| value.to_string())
            .or_else(|| number.as_u64().map(|value| value.to_string()));
        if let Some(text) = text {
            args.insert(key.to_owned(), Value::String(text));
        }
    }
}

// Use the same properties and required fields as tools/list.
fn validate_arguments(
    name: &str,
    args: &Map<String, Value>,
) -> Result<&'static ToolDef, ErrorData> {
    let def = TOOLS
        .iter()
        .find(|t| t.name == name)
        .ok_or_else(|| ErrorData::invalid_params(format!("unknown tool '{name}'"), None))?;
    for (key, value) in args {
        if !def.props.iter().any(|(field, _)| *field == key) {
            return Err(ErrorData::invalid_params(
                format!("unsupported argument for {name}"),
                None,
            ));
        }
        let Some(text) = value.as_str() else {
            return Err(ErrorData::invalid_params(
                format!("expected a string for '{key}'"),
                None,
            ));
        };
        if matches!(key.as_str(), "pattern" | "query") && text.contains('\0') {
            return Err(ErrorData::invalid_params(
                format!("INVALID_ARGUMENTS: '{key}' cannot contain a NUL character"),
                Some(json!({"error_code": "INVALID_ARGUMENTS", "field": key})),
            ));
        }
    }
    let missing: Vec<&str> = def
        .required
        .iter()
        .copied()
        .filter(|key| !args.contains_key(*key))
        .collect();
    if !missing.is_empty() {
        let fields = missing
            .iter()
            .map(|key| format!("'{key}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let label = if missing.len() == 1 {
            "missing string argument"
        } else {
            "missing string arguments"
        };
        return Err(ErrorData::invalid_params(
            format!("INVALID_ARGUMENTS: {label}: {fields}"),
            Some(json!({
                "error_code": "INVALID_ARGUMENTS",
                "field": missing[0],
                "missing_fields": missing,
            })),
        ));
    }
    Ok(def)
}

fn prepare_arguments(
    name: &str,
    args: &mut Map<String, Value>,
) -> Result<&'static ToolDef, ErrorData> {
    if !args.contains_key("vault")
        && let Some(root) = source_default(name)
    {
        args.insert("vault".into(), Value::String(root));
    }
    normalize_numeric_fields(args);
    validate_arguments(name, args)
}

fn arg<'a>(args: &'a Map<String, Value>, name: &str) -> Result<&'a str, ErrorData> {
    args.get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| ErrorData::invalid_params(format!("missing string argument '{name}'"), None))
}

fn optional_string<'a>(
    args: &'a Map<String, Value>,
    name: &str,
) -> Result<Option<&'a str>, ErrorData> {
    args.contains_key(name).then(|| arg(args, name)).transpose()
}

fn invalid_argument(message: impl Into<String>, allowed: Value) -> ErrorData {
    ErrorData::invalid_params(
        message.into(),
        Some(json!({"error_code":"INVALID_ARGUMENT","allowed": allowed})),
    )
}

fn page_offset<T: std::str::FromStr>(value: &str, tool: &str) -> Result<T, ErrorData> {
    let invalid = || {
        invalid_argument(
            format!(
                "INVALID_ARGUMENT: {tool} offset must be an unsigned decimal string from next_offset"
            ),
            json!("unsigned decimal string"),
        )
    };
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    value.parse().map_err(|_| invalid())
}

fn valid_alias(name: &str) -> bool {
    !name.trim().is_empty()
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
        && !matches!(name, "." | "..")
}

fn registered_vaults() -> Result<BTreeMap<String, String>, ErrorData> {
    let invalid = || ErrorData::internal_error("Invalid JOONS_OBSIDIAN_VAULTS configuration", None);
    let raw = match std::env::var("JOONS_OBSIDIAN_VAULTS") {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => return Ok(BTreeMap::new()),
        Err(_) => return Err(invalid()),
    };
    let mut roots: BTreeMap<String, String> = serde_json::from_str(&raw).map_err(|_| invalid())?;
    // Include only names accepted by filesystem tools. Do not touch the vaults.
    roots.retain(|name, path| {
        valid_alias(name) && !path.contains('\0') && std::path::Path::new(path).is_absolute()
    });
    Ok(roots)
}

pub(crate) fn registered_vault_names() -> Result<Vec<String>, ObsidianError> {
    registered_vaults()
        .map(|roots| roots.into_keys().collect())
        .map_err(|error| ObsidianError::Invalid(format!("INVALID_ARGUMENT: {}", error.message)))
}

fn cli_vault_root(
    vault: Option<&str>,
    roots: &BTreeMap<String, String>,
) -> Option<std::path::PathBuf> {
    let vault = vault.filter(|v| !v.is_empty())?;
    let requested = std::path::Path::new(vault);
    if requested.is_absolute() {
        return requested.is_dir().then(|| requested.to_path_buf());
    }
    let name = vault
        .strip_prefix("./")
        .or_else(|| vault.strip_prefix(".\\"))
        .unwrap_or(vault);
    let root = std::path::PathBuf::from(roots.get(name)?);
    root.is_dir().then_some(root)
}

fn source_vault(tool: &str, vault: &str) -> Result<String, ErrorData> {
    use std::path::Path;

    let requested = Path::new(vault);
    let root = if requested.is_absolute() {
        let inbox = if tool == "notes.write" {
            std::env::var("JOONS_OBSIDIAN_INBOX").ok()
        } else {
            None
        };
        registered_vaults()?
            .into_values()
            .chain(source_default(tool))
            .chain(inbox)
            .find(|root| Path::new(root) == requested)
    } else {
        let name = vault
            .strip_prefix("./")
            .or_else(|| vault.strip_prefix(".\\"))
            .unwrap_or(vault);
        if !valid_alias(name) {
            return Err(ErrorData::invalid_params(
                "INVALID_PATH: use a registered name or an approved absolute vault",
                Some(json!({"error_code":"INVALID_PATH"})),
            ));
        }
        registered_vaults()?.remove(name)
    };
    root.ok_or_else(|| {
        ErrorData::invalid_params(
            "VAULT_NOT_FOUND: no matching registration on this host. Call notes.vaults with the same target_pc or use an approved absolute vault.",
            Some(json!({"error_code":"VAULT_NOT_FOUND"})),
        )
    })
}

fn vault_page(roots: BTreeMap<String, String>, offset: usize) -> Result<Value, ErrorData> {
    const PAGE_SIZE: usize = 50;
    let total = roots.len();
    if offset > total {
        return Err(invalid_argument(
            format!(
                "INVALID_ARGUMENT: notes.vaults offset {offset} is past total {total}; allowed offsets are unsigned decimals from 0 to {total}"
            ),
            json!({"min":"0","max": total.to_string()}),
        ));
    }
    let names: Vec<_> = roots.into_keys().skip(offset).take(PAGE_SIZE).collect();
    let end = offset + names.len();
    Ok(json!({
        "names": names, "total": total, "offset": offset.to_string(),
        "truncated": end < total, "next_offset": (end < total).then(|| end.to_string()),
        "access_checked": false
    }))
}

fn map_err(e: ObsidianError) -> ErrorData {
    match e {
        ObsidianError::NotConfigured(m) => ErrorData::internal_error(
            format!("NOT_CONFIGURED: {m}"),
            Some(json!({"error_code":"NOT_CONFIGURED"})),
        ),
        ObsidianError::Invalid(m) => {
            let message = if m.starts_with("INVALID_ARGUMENT:")
                || m.starts_with("MATCH_TOO_LONG:")
                || m.starts_with("INVALID_PATH:")
            {
                m
            } else {
                format!("INVALID_ARGUMENT: {m}")
            };
            ErrorData::invalid_params(message, Some(json!({"error_code":"INVALID_ARGUMENT"})))
        }
        ObsidianError::VersionMismatch => ErrorData::invalid_params(
            e.to_string(),
            Some(json!({"error_code": "VERSION_MISMATCH"})),
        ),
        ObsidianError::MissingProgram(_) => ErrorData::internal_error(
            e.to_string(),
            Some(json!({"error_code":"EXECUTABLE_NOT_FOUND"})),
        ),
        ObsidianError::Io(m) => ErrorData::internal_error(
            if m.starts_with("IO_ERROR:") {
                m
            } else {
                format!("IO_ERROR: {m}")
            },
            Some(json!({"error_code":"IO_ERROR"})),
        ),
        ObsidianError::NoteIo { code, source } => {
            let data = Some(json!({"error_code": code}));
            let message = if code == "UNTRUSTED_MOUNT" {
                format!("{code}: {source}. Use an authorized original vault path, not a junction.")
            } else {
                format!("{code}: {source}")
            };
            if code.ends_with("NOT_FOUND") || matches!(code, "FILE_ALREADY_EXISTS" | "INVALID_PATH")
            {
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
        let mut args = request.arguments.unwrap_or_default();
        if request.name == "notes.read" && args.contains_key("mode") {
            return Err(ErrorData::invalid_params(
                "notes.read returns text only. Use files.read with mode=info and an absolute path for metadata.",
                None,
            ));
        }
        let def = prepare_arguments(request.name.as_ref(), &mut args)?;
        if def.read_only
            && let Some(probe) = probe_response(request.name.as_ref())
        {
            return Ok(CallToolResult::structured(probe).into());
        }
        if request.name == "notes.programs" {
            return Ok(CallToolResult::structured(crate::programs::report()).into());
        }
        if request.name == "notes.vaults" {
            let offset = page_offset(
                optional_string(&args, "offset")?.unwrap_or("0"),
                "notes.vaults",
            )?;
            let page = vault_page(registered_vaults()?, offset)?;
            return Ok(CallToolResult::structured(page).into());
        }
        if request.name == "wiki.write" && !std::path::Path::new(arg(&args, "vault")?).is_absolute()
        {
            return Err(ErrorData::invalid_params(
                "WIKI_ROOT_REQUIRED: pass the absolute dedicated wiki vault, not the source alias",
                Some(json!({"error_code":"WIKI_ROOT_REQUIRED"})),
            ));
        }
        if !matches!(request.name.as_ref(), "notes.search_cli" | "wiki.write")
            && let Some(Value::String(vault)) = args.get_mut("vault")
        {
            *vault = source_vault(request.name.as_ref(), vault)?;
        }
        let value = match request.name.as_ref() {
            "notes.guide" => match guide::guide(optional_string(&args, "topic")?) {
                Ok(value) => Ok(value),
                Err(ObsidianError::Invalid(message)) => {
                    return Err(invalid_argument(message, json!(crate::guide::TOPICS)));
                }
                Err(other) => Err(other),
            },
            "notes.search_omnisearch" => {
                let limit = tools::parse_limit(
                    optional_string(&args, "limit")?,
                    tools::DEFAULT_SEARCH_LIMIT,
                    tools::MAX_SEARCH_LIMIT,
                )
                .map_err(map_err)?;
                tools::search_omnisearch_limited(arg(&args, "query")?, limit).await
            }
            "notes.search_cli" => {
                let vault = optional_string(&args, "vault")?;
                let path = optional_string(&args, "path")?;
                let root = cli_vault_root(vault, &registered_vaults().unwrap_or_default());
                tools::search_cli(
                    arg(&args, "query")?,
                    vault,
                    path,
                    optional_string(&args, "limit")?,
                    optional_string(&args, "format")?,
                    root.as_deref(),
                )
                .await
            }
            "notes.search_rest" => {
                let limit = tools::parse_limit(
                    optional_string(&args, "limit")?,
                    tools::DEFAULT_SEARCH_LIMIT,
                    tools::MAX_SEARCH_LIMIT,
                )
                .map_err(map_err)?;
                tools::search_rest_limited(arg(&args, "query")?, limit).await
            }
            "notes.search_rg" => {
                let pattern = arg(&args, "pattern")?;
                let vault = arg(&args, "vault")?;
                let offset =
                    page_offset(optional_string(&args, "offset")?.unwrap_or("0"), "search")?;
                let folder = optional_string(&args, "folder")?;
                match optional_string(&args, "links")? {
                    None => tools::search_folder(pattern, vault, false, offset, folder).await,
                    Some("follow") => {
                        tools::search_folder(pattern, vault, true, offset, folder).await
                    }
                    Some(_) => {
                        return Err(ErrorData::invalid_params("expected links=follow", None));
                    }
                }
            }
            "notes.read" => tools::read(arg(&args, "vault")?, arg(&args, "path")?).await,
            "notes.write" => {
                tools::write_checked(
                    arg(&args, "vault")?,
                    arg(&args, "path")?,
                    arg(&args, "content")?,
                    arg(&args, "mode")?,
                    optional_string(&args, "expected_version")?,
                )
                .await
            }
            "notes.list" => {
                tools::list(arg(&args, "vault")?, optional_string(&args, "path")?).await
            }
            "notes.links" => {
                let offset = page_offset(
                    optional_string(&args, "offset")?.unwrap_or("0"),
                    "notes.links",
                )?;
                let limit = tools::parse_limit(
                    optional_string(&args, "limit")?,
                    tools::DEFAULT_LINKS_LIMIT,
                    tools::MAX_LINKS_LIMIT,
                )
                .map_err(map_err)?;
                tools::links_page_with_aliases(
                    arg(&args, "vault")?,
                    offset,
                    limit,
                    &registered_vaults()?,
                )
                .await
            }
            "wiki.sources" => {
                let vault = arg(&args, "vault")?;
                let path = arg(&args, "path")?;
                if let Some(raw) = optional_string(&args, "offset")? {
                    let offset = page_offset(raw, "wiki.sources")?;
                    tools::wiki_sources_page(vault, path, offset).await
                } else {
                    tools::wiki_sources(vault, path).await
                }
            }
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
        let result = tool_result(request.name.as_ref(), value);
        Ok(result.into())
    }
}

pub async fn serve_stdio() -> Result<(), Box<dyn std::error::Error>> {
    let server = ObsidianServer;
    server.serve(stdio()).await?.waiting().await?;
    Ok(())
}

#[test]
fn missing_search_program_is_distinct_from_an_invalid_path() {
    let missing = map_err(ObsidianError::MissingProgram("rg".into()));
    assert_eq!(
        missing.data.unwrap(),
        json!({"error_code":"EXECUTABLE_NOT_FOUND"})
    );
    assert_eq!(missing.code, rmcp::model::ErrorCode::INTERNAL_ERROR);
    let untrusted = map_err(ObsidianError::Invalid("INVALID_PATH: user text".into()));
    assert_eq!(untrusted.data.unwrap()["error_code"], "INVALID_ARGUMENT");
}

#[test]
fn absent_rest_key_is_not_an_input_error() {
    let error = map_err(ObsidianError::NotConfigured("missing key".into()));
    assert_eq!(error.data.unwrap()["error_code"], "NOT_CONFIGURED");
    assert_ne!(error.code, ErrorData::invalid_params("query", None).code);
}

fn tool_result(name: &str, value: Value) -> CallToolResult {
    let failed = match name {
        "notes.search_rg" => !matches!(value["exit_code"].as_i64(), Some(0 | 1)),
        "notes.search_cli" | "notes.list" => value["exit_code"].as_i64() != Some(0),
        _ => false,
    };
    if failed {
        CallToolResult::structured_error(value)
    } else {
        CallToolResult::structured(value)
    }
}

#[test]
fn catalog_distinguishes_interactive_search_and_unsorted_lists() {
    let tools = ObsidianServer.tools();
    for (name, hints) in [
        (
            "notes.search_cli",
            &["already running", "interactive", "notes.search_rg"][..],
        ),
        (
            "notes.search_cli",
            &["stdout", "format=json", "notes.read", "INVALID_ARGUMENT"][..],
        ),
        (
            "notes.read",
            &["executed_on", "Linux", "vscode/README.md"][..],
        ),
        (
            "notes.list",
            &["unsorted", "wiki.sources", "date", "truncated"][..],
        ),
        (
            "notes.links",
            &["broken_count", "truncated", "JOONS_OBSIDIAN_DEFAULT_VAULT"][..],
        ),
        (
            "notes.search_rest",
            &["NOT_CONFIGURED", "limit", "200000"][..],
        ),
        (
            "notes.search_omnisearch",
            &["NOT_CONFIGURED", "limit", "200000"][..],
        ),
        ("notes.search_rg", &["32768", "next_offset"][..]),
        ("notes.guide", &["Allowed topics", "INVALID_ARGUMENT"][..]),
        (
            "wiki.sources",
            &["INVALID_ARGUMENT", "500", "JOONS_OBSIDIAN_DEFAULT_VAULT"][..],
        ),
    ] {
        let t = tools.iter().find(|t| t.name == name).unwrap();
        for hint in hints {
            assert!(t.description.as_deref().unwrap().contains(hint), "{hint}");
        }
    }
}

#[test]
fn preserve_search_diagnostics_and_distinguish_empty_results() {
    for tool in ["notes.search_rg", "notes.search_cli", "notes.list"] {
        for code in [Some(0), Some(1), Some(2), None] {
            let value = json!({"exit_code":code,"stderr":"diagnostic"});
            let result = tool_result(tool, value.clone());
            let success = code == Some(0) || (tool == "notes.search_rg" && code == Some(1));
            assert_eq!(result.is_error, Some(!success));
            assert_eq!(result.structured_content, Some(value));
        }
    }
}

#[test]
fn numeric_limit_and_offset_arguments_accept_integers_and_strings() {
    for tool in [
        "notes.search_cli",
        "notes.search_omnisearch",
        "notes.search_rest",
        "notes.links",
    ] {
        let mut args = Map::from_iter([("limit".to_owned(), json!(5))]);
        match tool {
            "notes.links" => {
                args.insert("vault".into(), json!("fixture"));
            }
            _ => {
                args.insert("query".into(), json!("fixture"));
            }
        }
        normalize_numeric_fields(&mut args);
        assert!(validate_arguments(tool, &args).is_ok(), "{tool}");
        assert_eq!(args["limit"], json!("5"));
        let mut text = Map::from_iter([("limit".to_owned(), json!("5"))]);
        if tool == "notes.links" {
            text.insert("vault".into(), json!("fixture"));
        } else {
            text.insert("query".into(), json!("fixture"));
        }
        normalize_numeric_fields(&mut text);
        assert!(validate_arguments(tool, &text).is_ok(), "{tool}");
    }
    for tool in [
        "notes.vaults",
        "wiki.sources",
        "notes.search_rg",
        "notes.links",
    ] {
        let mut args = Map::from_iter([("offset".to_owned(), json!(0))]);
        match tool {
            "wiki.sources" => {
                args.insert("vault".into(), json!("fixture"));
                args.insert("path".into(), json!(""));
            }
            "notes.search_rg" => {
                args.insert("vault".into(), json!("fixture"));
                args.insert("pattern".into(), json!("fixture"));
            }
            "notes.links" => {
                args.insert("vault".into(), json!("fixture"));
            }
            _ => {}
        }
        normalize_numeric_fields(&mut args);
        assert!(validate_arguments(tool, &args).is_ok(), "{tool}");
        assert_eq!(args["offset"], json!("0"));
    }
    for def in TOOLS.iter().filter(|def| {
        def.props
            .iter()
            .any(|(key, _)| *key == "limit" || *key == "offset")
    }) {
        let schema = schema(def.props, def.required);
        for (key, _) in def.props {
            if *key == "limit" || *key == "offset" {
                assert_eq!(
                    schema["properties"][key]["type"],
                    json!(["string", "integer"]),
                    "{} {key}",
                    def.name
                );
            }
        }
    }
}

#[test]
fn wiki_write_missing_required_arguments_name_the_fields() {
    let cases = [
        (Map::new(), json!(["vault", "path", "content"])),
        (
            Map::from_iter([
                ("path".to_owned(), json!("page.md")),
                ("content".to_owned(), json!("# Page")),
            ]),
            json!(["vault"]),
        ),
        (
            Map::from_iter([
                ("vault".to_owned(), json!("wiki")),
                ("content".to_owned(), json!("# Page")),
            ]),
            json!(["path"]),
        ),
        (
            Map::from_iter([
                ("vault".to_owned(), json!("wiki")),
                ("path".to_owned(), json!("page.md")),
            ]),
            json!(["content"]),
        ),
    ];
    for (mut args, missing) in cases {
        let error = prepare_arguments("wiki.write", &mut args)
            .err()
            .expect("missing arguments must be rejected");
        assert_eq!(error.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        assert!(error.message.starts_with("INVALID_ARGUMENTS: "), "{error}");
        for field in missing.as_array().unwrap() {
            assert!(error.message.contains(field.as_str().unwrap()), "{error}");
        }
        let data = error.data.unwrap();
        assert_eq!(data["error_code"], "INVALID_ARGUMENTS");
        assert_eq!(data["field"], missing[0]);
        assert_eq!(data["missing_fields"], missing);
    }
}

#[test]
fn malformed_options_are_distinct_from_omission() {
    for key in ["topic", "vault", "path", "format", "limit", "links"] {
        assert_eq!(optional_string(&Map::new(), key).unwrap(), None);
        for value in [json!(false), json!(1), Value::Null] {
            assert!(optional_string(&Map::from_iter([(key.to_owned(), value)]), key).is_err());
        }
    }
}

#[test]
fn search_arguments_distinguish_nul_from_text_and_escapes() {
    for text in ["\0초", "한\0글", "끝\0"] {
        let args = Map::from_iter([("query".to_owned(), json!(text))]);
        assert!(validate_arguments("notes.search_cli", &args).is_err());
    }
    for text in [r"한\u0000글", r"\x00", "line\nbreak"] {
        let args = Map::from_iter([
            ("pattern".to_owned(), json!(text)),
            ("vault".to_owned(), json!("Docs")),
        ]);
        assert!(validate_arguments("notes.search_rg", &args).is_ok());
    }
}

#[test]
fn input_checks_follow_the_catalog_before_execution() {
    for def in TOOLS {
        let mut args: Map<String, Value> = def
            .props
            .iter()
            .map(|(key, _)| (key.to_string(), json!("fixture")))
            .collect();
        assert!(validate_arguments(def.name, &args).is_ok(), "{}", def.name);
        for &(key, _) in def.props {
            args.insert(key.into(), Value::Null);
            assert!(validate_arguments(def.name, &args).is_err());
            args.remove(key);
            assert_eq!(
                validate_arguments(def.name, &args).is_err(),
                def.required.contains(&key),
                "{} {key}",
                def.name
            );
            args.insert(key.into(), json!("fixture"));
        }
        args.insert("unexpected".into(), json!("fixture"));
        assert!(validate_arguments(def.name, &args).is_err());
    }
}

#[test]
fn vault_names_page_in_key_order_without_disclosing_paths() {
    let roots: BTreeMap<_, _> = (0..51)
        .rev()
        .map(|i| (format!("vault-{i:02}"), "private root".to_owned()))
        .collect();
    let first = vault_page(roots.clone(), 0).unwrap();
    assert_eq!(first["names"].as_array().unwrap().len(), 50);
    assert_eq!(first["names"][0], "vault-00");
    assert_eq!(first["names"][49], "vault-49");
    assert_eq!(first["next_offset"], "50");
    assert_eq!(first["truncated"], true);
    assert!(!first.to_string().contains("private root"));
    let last = vault_page(roots.clone(), 50).unwrap();
    assert_eq!(last["names"], json!(["vault-50"]));
    assert!(last["next_offset"].is_null());
    assert_eq!(last["truncated"], false);
    assert_eq!(vault_page(roots.clone(), 51).unwrap()["names"], json!([]));
    assert!(vault_page(roots, usize::MAX).is_err());
    assert_eq!(vault_page(BTreeMap::new(), 0).unwrap()["total"], 0);
}

#[test]
fn vault_names_must_round_trip_as_one_alias() {
    for name in ["", ".", "..", " ", "a/b", "a\\b", "C:", "a\nb", "a\0b"] {
        assert!(!valid_alias(name));
    }
    for name in ["a..b", "Mixed CASE", "기록", ".notes", "项目 2"] {
        assert!(valid_alias(name));
    }
}

#[test]
fn helper_guidance_survives_a_transport_that_drops_error_data() {
    let msg = map_err(ObsidianError::MissingProgram("rg".into())).message;
    assert!(msg.starts_with("EXECUTABLE_NOT_FOUND: "));
    assert!(msg.contains("notes.programs"));
    let tool = ObsidianServer
        .tools()
        .into_iter()
        .find(|t| t.name == "notes.programs")
        .unwrap();
    assert_eq!(tool.annotations.unwrap().read_only_hint, Some(true));
    assert_eq!(tool.input_schema["properties"], json!({}));
    assert!(validate_arguments("notes.programs", &Map::new()).is_ok());
    assert!(
        validate_arguments(
            "notes.programs",
            &Map::from_iter([("name".into(), json!("arbitrary"))])
        )
        .is_err()
    );
}

#[test]
fn cli_vault_root_resolves_only_existing_registered_directories() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let missing = root.join("absent");
    let roots = BTreeMap::from([
        ("Docs".to_owned(), root.to_string_lossy().into_owned()),
        ("Gone".to_owned(), missing.to_string_lossy().into_owned()),
    ]);
    assert_eq!(
        cli_vault_root(Some("Docs"), &roots),
        Some(root.to_path_buf())
    );
    assert_eq!(
        cli_vault_root(Some("./Docs"), &roots),
        Some(root.to_path_buf())
    );
    assert_eq!(cli_vault_root(Some("Gone"), &roots), None);
    assert_eq!(cli_vault_root(Some("Unknown"), &roots), None);
    assert_eq!(cli_vault_root(None, &roots), None);
    let absolute = root.to_string_lossy().into_owned();
    assert_eq!(
        cli_vault_root(Some(&absolute), &roots),
        Some(root.to_path_buf())
    );
    let absolute_missing = missing.to_string_lossy().into_owned();
    assert_eq!(cli_vault_root(Some(&absolute_missing), &roots), None);
}

#[test]
fn guide_topic_list_includes_vaults_in_the_catalog() {
    let tool = ObsidianServer
        .tools()
        .into_iter()
        .find(|t| t.name == "notes.guide")
        .unwrap();
    assert!(tool.description.as_deref().unwrap().contains(
        "Allowed topics: index, markdown, bases, canvas, cli, headless, defuddle, knap, vaults"
    ));
}
