use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub const MAX_READ_BYTES: u64 = 1_048_576;
pub const MAX_OUTPUT_CHARS: usize = 200_000;
const RUN_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, thiserror::Error)]
pub enum ObsidianError {
    #[error("{0}")]
    Invalid(String),
    #[error("pure program '{0}' is not installed or not on PATH")]
    MissingProgram(String),
    #[error("{0}")]
    Io(String),
}

pub type Result<T> = std::result::Result<T, ObsidianError>;

#[derive(Debug, Serialize)]
pub struct ProgramOutput {
    pub program: String,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

fn truncate(mut s: String) -> (String, bool) {
    if s.chars().count() > MAX_OUTPUT_CHARS {
        s = s.chars().take(MAX_OUTPUT_CHARS).collect();
        (s, true)
    } else {
        (s, false)
    }
}

/// Run a pure external program with explicit argv (no shell) and
/// return stdout/stderr/exit code unchanged.
pub async fn run_program(program: &str, args: &[String]) -> Result<ProgramOutput> {
    run_program_stdin(program, args, None).await
}

/// Same as run_program, with optional stdin. Used to pass the
/// Local REST API key to curl via config on stdin, never argv.
pub async fn run_program_stdin(
    program: &str,
    args: &[String],
    stdin_data: Option<&str>,
) -> Result<ProgramOutput> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(if stdin_data.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ObsidianError::MissingProgram(program.to_string())
        } else {
            ObsidianError::Io(format!("failed to run {program}: {e}"))
        }
    })?;
    if let Some(data) = stdin_data
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = stdin.write_all(data.as_bytes()).await;
        let _ = stdin.shutdown().await;
    }
    let output = tokio::time::timeout(RUN_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| ObsidianError::Io(format!("{program} timed out after 60s")))?
        .map_err(|e| ObsidianError::Io(format!("failed to run {program}: {e}")))?;
    let (stdout, t1) = truncate(String::from_utf8_lossy(&output.stdout).into_owned());
    let (stderr, t2) = truncate(String::from_utf8_lossy(&output.stderr).into_owned());
    Ok(ProgramOutput {
        program: program.to_string(),
        exit_code: output.status.code(),
        stdout,
        stderr,
        truncated: t1 || t2,
    })
}

fn program_value(out: ProgramOutput) -> Value {
    serde_json::to_value(out).unwrap_or_else(|_| json!({"error": "serialization failed"}))
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

/// notes.search_omnisearch: Omnisearch plugin HTTP API.
/// Default http://127.0.0.1:51361, override JOONS_OMNISEARCH_URL.
/// Fails by name when the Obsidian app or plugin is not running.
pub async fn search_omnisearch(query: &str) -> Result<Value> {
    let base = env_or("JOONS_OMNISEARCH_URL", "http://127.0.0.1:51361");
    let url = format!("{base}/search?q={}", percent_encode(query));
    let out = run_program(
        "curl",
        &["-sS".into(), "--max-time".into(), "30".into(), url],
    )
    .await?;
    if out.exit_code != Some(0) {
        return Err(ObsidianError::Io(format!(
            "Omnisearch HTTP search failed (Obsidian app or Omnisearch plugin not running?): {}",
            out.stderr.trim()
        )));
    }
    Ok(program_value(out))
}

const OBSIDIAN_CLI: &str = if cfg!(windows) {
    "Obsidian.com"
} else {
    "obsidian"
};

/// notes.search_cli: official Obsidian CLI search.
/// Requires the Obsidian app running; errors say so.
pub async fn search_cli(query: &str, vault: Option<&str>) -> Result<Value> {
    let mut args = Vec::new();
    if let Some(v) = vault.filter(|v| !v.is_empty()) {
        args.push(format!("vault={v}"));
    }
    args.push("search".into());
    args.push(format!("query={query}"));
    let out = run_program(OBSIDIAN_CLI, &args).await?;
    Ok(program_value(out))
}

/// notes.search_rest: Local REST API plugin simple search.
/// Default https://127.0.0.1:27124 (self-signed, curl -k),
/// override JOONS_OBSIDIAN_REST_URL. API key from
/// JOONS_OBSIDIAN_REST_KEY, passed to curl via stdin config.
pub async fn search_rest(query: &str) -> Result<Value> {
    let base = env_or("JOONS_OBSIDIAN_REST_URL", "https://127.0.0.1:27124");
    let key = std::env::var("JOONS_OBSIDIAN_REST_KEY").map_err(|_| {
        ObsidianError::Invalid(
            "JOONS_OBSIDIAN_REST_KEY is not set; Local REST API key required".into(),
        )
    })?;
    let url = format!("{base}/search/simple/?query={}", percent_encode(query));
    let config = format!("header = \"Authorization: Bearer {key}\"\n");
    let out = run_program_stdin(
        "curl",
        &[
            "-sS".into(),
            "-k".into(),
            "--max-time".into(),
            "30".into(),
            "-X".into(),
            "POST".into(),
            "--config".into(),
            "-".into(),
            url,
        ],
        Some(&config),
    )
    .await?;
    if out.exit_code != Some(0) {
        return Err(ObsidianError::Io(format!(
            "Local REST API search failed (Obsidian app or plugin not running?): {}",
            out.stderr.trim()
        )));
    }
    Ok(program_value(out))
}

/// notes.search_rg: ripgrep fallback for when the Obsidian app
/// is not running. The program field says this is the fallback.
pub async fn search_rg(pattern: &str, vault: &str) -> Result<Value> {
    search_rg_with_links(pattern, vault, false).await
}

fn rg_args(pattern: &str, vault: &str, follow: bool) -> Vec<String> {
    let mut args = vec![
        "--line-number".into(),
        "--no-heading".into(),
        "--color=never".into(),
        "--glob".into(),
        "*.md".into(),
    ];
    if follow {
        args.push("--follow".into());
    }
    args.extend(["--".into(), pattern.into(), vault.into()]);
    args
}

pub async fn search_rg_with_links(pattern: &str, vault: &str, follow: bool) -> Result<Value> {
    let out = run_program("rg", &rg_args(pattern, vault, follow)).await?;
    let mut v = program_value(out);
    if let Some(obj) = v.as_object_mut() {
        obj.insert(
            "program".into(),
            json!("ripgrep (fallback: Obsidian app search not used)"),
        );
    }
    Ok(v)
}

fn vault_join(vault: &str, path: &str) -> Result<PathBuf> {
    if path.contains("..") {
        return Err(ObsidianError::Invalid(format!(
            "path must stay inside the vault: {path}"
        )));
    }
    Ok(Path::new(vault).join(path))
}

/// notes.read: read one note from the vault, capped.
pub async fn read(vault: &str, path: &str) -> Result<Value> {
    let p = vault_join(vault, path)?;
    let meta = tokio::fs::metadata(&p)
        .await
        .map_err(|e| ObsidianError::Invalid(format!("cannot stat {}: {e}", p.display())))?;
    if meta.is_dir() {
        return Err(ObsidianError::Invalid(format!(
            "{path} is a directory; use notes.list"
        )));
    }
    let bytes = tokio::fs::read(&p)
        .await
        .map_err(|e| ObsidianError::Io(e.to_string()))?;
    let truncated = bytes.len() as u64 > MAX_READ_BYTES;
    let slice = &bytes[..bytes.len().min(MAX_READ_BYTES as usize)];
    Ok(json!({
        "vault": vault,
        "path": path,
        "size_bytes": meta.len(),
        "truncated": truncated,
        "content": String::from_utf8_lossy(slice),
    }))
}

/// notes.write: create or append only. No overwrite, no delete.
pub async fn write(vault: &str, path: &str, content: &str, mode: &str) -> Result<Value> {
    let p = vault_join(vault, path)?;
    match mode {
        "create" => {
            if p.exists() {
                return Err(ObsidianError::Invalid(format!(
                    "{path} already exists; use mode=append or another path"
                )));
            }
            if let Some(parent) = p.parent()
                && !parent.as_os_str().is_empty()
            {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| ObsidianError::Io(e.to_string()))?;
            }
            tokio::fs::write(&p, content)
                .await
                .map_err(|e| ObsidianError::Io(e.to_string()))?;
        }
        "append" => {
            let mut f = tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&p)
                .await
                .map_err(|e| ObsidianError::Io(e.to_string()))?;
            f.write_all(content.as_bytes())
                .await
                .map_err(|e| ObsidianError::Io(e.to_string()))?;
        }
        other => {
            return Err(ObsidianError::Invalid(format!(
                "mode must be create or append, got '{other}'"
            )));
        }
    }
    let meta = tokio::fs::metadata(&p)
        .await
        .map_err(|e| ObsidianError::Io(e.to_string()))?;
    Ok(json!({"vault": vault, "path": path, "mode": mode, "size_bytes": meta.len()}))
}

/// notes.list: list Markdown notes under a vault folder.
pub async fn list(vault: &str, path: Option<&str>) -> Result<Value> {
    let root = match path.filter(|p| !p.is_empty()) {
        Some(p) => vault_join(vault, p)?,
        None => PathBuf::from(vault),
    };
    if !root.exists() {
        return Err(ObsidianError::Invalid(format!(
            "path does not exist: {}",
            root.display()
        )));
    }
    let out = run_program(
        "rg",
        &[
            "--files".into(),
            "--glob".into(),
            "*.md".into(),
            root.to_string_lossy().into_owned(),
        ],
    )
    .await?;
    Ok(program_value(out))
}

/// notes.links: collect [[wikilinks]] with ripgrep and report
/// targets with no matching note file name in the vault.
pub async fn links(vault: &str) -> Result<Value> {
    let link_out = run_program(
        "rg",
        &[
            "--only-matching".into(),
            "--no-filename".into(),
            "--color=never".into(),
            "--glob".into(),
            "*.md".into(),
            r"\[\[[^\]]+\]\]".into(),
            vault.to_string(),
        ],
    )
    .await?;
    let files_out = run_program(
        "rg",
        &[
            "--files".into(),
            "--glob".into(),
            "*.md".into(),
            vault.to_string(),
        ],
    )
    .await?;
    let mut names = std::collections::HashSet::new();
    for line in files_out.stdout.lines() {
        if let Some(stem) = Path::new(line).file_stem() {
            names.insert(stem.to_string_lossy().to_lowercase());
        }
    }
    let mut targets = std::collections::BTreeSet::new();
    for raw in link_out.stdout.lines() {
        let inner = raw.trim_start_matches("[[").trim_end_matches("]]");
        let target = inner.split('|').next().unwrap_or(inner);
        let target = target.split('#').next().unwrap_or(target).trim();
        if !target.is_empty() {
            targets.insert(target.to_string());
        }
    }
    let broken: Vec<&String> = targets
        .iter()
        .filter(|t| {
            let base = t.rsplit('/').next().unwrap_or(t);
            !names.contains(&base.to_lowercase())
        })
        .collect();
    Ok(json!({
        "vault": vault,
        "link_targets": targets.len(),
        "broken_targets": broken,
    }))
}

/// wiki.sources: list source notes for wiki digest under a
/// folder, with frontmatter title when present. Listing only;
/// wiki writing judgment belongs to the AI.
pub async fn wiki_sources(vault: &str, path: &str) -> Result<Value> {
    let root = vault_join(vault, path)?;
    if !root.exists() {
        return Err(ObsidianError::Invalid(format!(
            "path does not exist: {}",
            root.display()
        )));
    }
    let files_out = run_program(
        "rg",
        &[
            "--files".into(),
            "--glob".into(),
            "*.md".into(),
            root.to_string_lossy().into_owned(),
        ],
    )
    .await?;
    let mut sources = Vec::new();
    for line in files_out.stdout.lines().take(500) {
        let mut title = None;
        if let Ok(text) = tokio::fs::read_to_string(line).await {
            for l in text.lines().take(30) {
                if let Some(rest) = l.strip_prefix("title:") {
                    title = Some(rest.trim().trim_matches('"').to_string());
                    break;
                }
            }
        }
        sources.push(json!({"path": line, "title": title}));
    }
    Ok(json!({"vault": vault, "folder": path, "sources": sources}))
}

/// wiki.write: create one wiki page. Obsidian standard
/// frontmatter is added when the content has none. Approval gate.
pub async fn wiki_write(vault: &str, path: &str, content: &str) -> Result<Value> {
    let body = if content.starts_with("---") {
        content.to_string()
    } else {
        let title = Path::new(path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        format!("---\ntitle: \"{title}\"\ntags:\n  - wiki\nstatus: draft\n---\n\n{content}")
    };
    write(vault, path, &body, "create").await
}

/// notes.standardize: write a standardized copy next to the
/// original ("<name>.standard.md"). Original is preserved.
/// Adds Obsidian-standard frontmatter when missing and converts
/// Markdown file links [text](note.md) to wikilinks [[note|text]].
/// Approval gate applies.
pub async fn standardize(vault: &str, path: &str) -> Result<Value> {
    let src = vault_join(vault, path)?;
    let text = tokio::fs::read_to_string(&src)
        .await
        .map_err(|e| ObsidianError::Invalid(format!("cannot read {path}: {e}")))?;
    let title = Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut out = String::new();
    let body = if text.starts_with("---") {
        text.as_str()
    } else {
        out.push_str(&format!(
            "---\ntitle: \"{title}\"\ntags: []\nstatus: draft\n---\n\n"
        ));
        text.as_str()
    };
    out.push_str(&convert_md_links(body));
    let dest_rel = format!("{}.standard.md", path.strip_suffix(".md").unwrap_or(path));
    let dest = vault_join(vault, &dest_rel)?;
    if dest.exists() {
        return Err(ObsidianError::Invalid(format!(
            "{dest_rel} already exists; remove it or choose another note"
        )));
    }
    tokio::fs::write(&dest, &out)
        .await
        .map_err(|e| ObsidianError::Io(e.to_string()))?;
    Ok(json!({
        "vault": vault,
        "source": path,
        "standardized": dest_rel,
        "original_preserved": true,
        "size_bytes": out.len(),
    }))
}

/// Convert [text](target.md) to [[target|text]]; leave other
/// links (http, anchors, images) unchanged.
pub fn convert_md_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < text.len() {
        if bytes[i] == b'['
            && (i == 0 || bytes[i - 1] != b'!')
            && let Some(close) = text[i..].find("](")
            && let Some(end) = text[i + close..].find(')')
        {
            let label = &text[i + 1..i + close];
            let target = &text[i + close + 2..i + close + end];
            if target.ends_with(".md") && !target.contains("://") {
                let stem = target.strip_suffix(".md").unwrap_or(target);
                let base = stem.rsplit('/').next().unwrap_or(stem);
                if base == label {
                    out.push_str(&format!("[[{base}]]"));
                } else {
                    out.push_str(&format!("[[{base}|{label}]]"));
                }
                i = i + close + end + 1;
                continue;
            }
        }
        let ch_len = text[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        out.push_str(&text[i..i + ch_len]);
        i += ch_len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_search_uses_console_launcher() {
        assert_eq!(OBSIDIAN_CLI, "Obsidian.com");
    }

    #[test]
    fn follow_is_explicit_and_precedes_pattern() {
        assert!(!rg_args("test", ".", false).iter().any(|a| a == "--follow"));
        let args = rg_args("--follow", ".", true);
        assert_eq!(&args[args.len() - 4..], ["--follow", "--", "--follow", "."]);
    }

    #[test]
    fn converts_md_links_only() {
        assert_eq!(
            convert_md_links("see [Note](folder/Note.md) and [x](https://a.b/c.md)"),
            "see [[Note]] and [x](https://a.b/c.md)"
        );
        assert_eq!(convert_md_links("[label](a/b.md)"), "[[b|label]]");
    }

    #[tokio::test]
    async fn write_read_and_standardize_preserves_original() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_string_lossy().into_owned();
        write(&vault, "a.md", "link [b](b.md)\n", "create")
            .await
            .unwrap();
        assert!(write(&vault, "a.md", "x", "create").await.is_err());
        let v = standardize(&vault, "a.md").await.unwrap();
        assert_eq!(v["original_preserved"], json!(true));
        let orig = read(&vault, "a.md").await.unwrap();
        assert!(orig.to_string().contains("[b](b.md)"));
        let std = read(&vault, "a.standard.md").await.unwrap();
        let text = std.to_string();
        assert!(text.contains("[[b]]"), "{text}");
        assert!(text.contains("title:"), "{text}");
    }

    #[tokio::test]
    async fn missing_program_is_named() {
        let err = run_program("joons-obsidian-no-such-program-xyz", &[])
            .await
            .unwrap_err();
        assert!(matches!(err, ObsidianError::MissingProgram(_)));
    }
}
