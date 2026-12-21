use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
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
    #[error("{code}: {source}")]
    NoteIo {
        code: &'static str,
        source: std::io::Error,
    },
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
    cmd.kill_on_drop(true);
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
    let base = loopback_origin(&base, "JOONS_OMNISEARCH_URL")?;
    let url = format!("{base}/search?q={}", percent_encode(query));
    let out = run_program(
        "curl",
        &[
            "-q".into(),
            "--noproxy".into(),
            "*".into(),
            "-fsS".into(),
            "--max-time".into(),
            "30".into(),
            url,
        ],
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

fn loopback_origin<'a>(base: &'a str, env_name: &str) -> Result<&'a str> {
    let base = base.strip_suffix('/').unwrap_or(base);
    let valid = base.split_once("://").is_some_and(|(scheme, authority)| {
        matches!(scheme, "http" | "https")
            && ["localhost", "127.0.0.1", "[::1]"].iter().any(|host| {
                authority == *host
                    || authority
                        .strip_prefix(host)
                        .and_then(|s| s.strip_prefix(':'))
                        .is_some_and(|port| {
                            port.bytes().all(|b| b.is_ascii_digit())
                                && port.parse::<u16>().is_ok_and(|n| n > 0)
                        })
            })
    });
    if !valid {
        return Err(ObsidianError::Invalid(format!(
            "{env_name} must be an HTTP(S) loopback origin"
        )));
    }
    Ok(base)
}

pub async fn search_rest(query: &str) -> Result<Value> {
    let base = env_or("JOONS_OBSIDIAN_REST_URL", "https://127.0.0.1:27124");
    let base = loopback_origin(&base, "JOONS_OBSIDIAN_REST_URL")?;
    let key = std::env::var("JOONS_OBSIDIAN_REST_KEY").map_err(|_| {
        ObsidianError::Invalid(
            "JOONS_OBSIDIAN_REST_KEY is not set; Local REST API key required".into(),
        )
    })?;
    if key.is_empty() || key.contains(['"', '\\', '\r', '\n']) {
        return Err(ObsidianError::Invalid("Invalid Local REST API key".into()));
    }
    let url = format!("{base}/search/simple/?query={}", percent_encode(query));
    let config = format!("header = \"Authorization: Bearer {key}\"\n");
    let out = run_program_stdin(
        "curl",
        &[
            "-q".into(),
            "--noproxy".into(),
            "*".into(),
            "-fsS".into(),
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
        "--no-config".into(),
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

fn check_link_tree(vault: &Path, extra: &[PathBuf]) -> Result<()> {
    use std::collections::HashSet;
    use std::fs;

    let invalid = |e: std::io::Error| {
        ObsidianError::Invalid(format!("Cannot verify linked vault paths: {e}"))
    };
    let root = vault.canonicalize().map_err(invalid)?;
    let mut allowed = vec![root.clone()];
    for path in extra {
        if !path.is_absolute() || !path.is_dir() {
            return Err(ObsidianError::Invalid(
                "JOONS_OBSIDIAN_LINK_ROOTS requires absolute directories".into(),
            ));
        }
        allowed.push(path.canonicalize().map_err(invalid)?);
    }
    let mut active = HashSet::new();
    let mut done = HashSet::new();
    let mut stack = vec![(root, false)];
    while let Some((dir, leaving)) = stack.pop() {
        if leaving {
            active.remove(&dir);
            done.insert(dir);
            continue;
        }
        if done.contains(&dir) {
            continue;
        }
        if !active.insert(dir.clone()) {
            return Err(ObsidianError::Invalid("Linked vault cycle".into()));
        }
        let entries = fs::read_dir(&dir).map_err(invalid)?;
        stack.push((dir, true));
        for entry in entries {
            let entry = entry.map_err(invalid)?;
            let kind = entry.file_type().map_err(invalid)?;
            #[cfg(windows)]
            let linked = {
                use std::os::windows::fs::MetadataExt;
                entry.metadata().map_err(invalid)?.file_attributes() & 0x400 != 0
            };
            #[cfg(not(windows))]
            let linked = kind.is_symlink();
            if linked {
                let target = entry.path().canonicalize().map_err(invalid)?;
                if !allowed.iter().any(|base| target.starts_with(base)) {
                    return Err(ObsidianError::Invalid(
                        "Link target outside the vault and allowed roots".into(),
                    ));
                }
                if fs::metadata(&target).map_err(invalid)?.is_dir() {
                    stack.push((target, false));
                }
            } else if kind.is_dir() {
                stack.push((entry.path(), false));
            }
        }
    }
    Ok(())
}

pub async fn search_rg_with_links(pattern: &str, vault: &str, follow: bool) -> Result<Value> {
    if follow {
        let root = PathBuf::from(vault);
        let extra = std::env::var_os("JOONS_OBSIDIAN_LINK_ROOTS")
            .map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
            .unwrap_or_default();
        tokio::task::spawn_blocking(move || check_link_tree(&root, &extra))
            .await
            .map_err(|e| ObsidianError::Io(e.to_string()))??;
    }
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

fn note_io(source: std::io::Error) -> ObsidianError {
    let code = match source.kind() {
        #[cfg(windows)]
        _ if source.raw_os_error() == Some(448) => "UNTRUSTED_MOUNT",
        std::io::ErrorKind::NotFound => "NOT_FOUND",
        std::io::ErrorKind::PermissionDenied => "PERMISSION_DENIED",
        std::io::ErrorKind::TimedOut => "TIMEOUT",
        _ => "IO_ERROR",
    };
    ObsidianError::NoteIo { code, source }
}

fn vault_join(vault: &str, path: &str) -> Result<PathBuf> {
    let invalid = || ObsidianError::Invalid(format!("path must stay inside the vault: {path}"));
    let relative = Path::new(path);
    if relative.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    }) {
        return Err(invalid());
    }
    let root = Path::new(vault);
    let joined = root.join(relative);
    for ancestor in joined.ancestors().take_while(|p| *p != root) {
        match ancestor.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(note_io(e)),
            Ok(_) => {
                let resolved = ancestor.canonicalize().map_err(note_io)?;
                if !resolved.starts_with(root.canonicalize().map_err(note_io)?) {
                    return Err(invalid());
                }
                break;
            }
        }
    }
    Ok(joined)
}

/// notes.read: read one note from the vault, capped.
pub async fn read(vault: &str, path: &str) -> Result<Value> {
    let p = vault_join(vault, path)?;
    let meta = tokio::fs::metadata(&p).await.map_err(note_io)?;
    if meta.is_dir() {
        return Err(ObsidianError::Invalid(format!(
            "{path} is a directory; use notes.list"
        )));
    }
    let file = tokio::fs::File::open(&p).await.map_err(note_io)?;
    let mut bytes = Vec::new();
    file.take(MAX_READ_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(note_io)?;
    let truncated = bytes.len() as u64 > MAX_READ_BYTES;
    if truncated {
        bytes.truncate(MAX_READ_BYTES as usize);
        if let Err(e) = std::str::from_utf8(&bytes)
            && e.error_len().is_none()
        {
            bytes.truncate(e.valid_up_to());
        }
    }
    Ok(json!({
        "vault": vault,
        "path": path,
        "size_bytes": meta.len(),
        "truncated": truncated,
        "content": String::from_utf8_lossy(&bytes),
    }))
}

/// notes.write: create or append only. No overwrite, no delete.
pub async fn write(vault: &str, path: &str, content: &str, mode: &str) -> Result<Value> {
    let p = vault_join(vault, path)?;
    let mut options = tokio::fs::OpenOptions::new();
    match mode {
        "create" => {
            if let Some(parent) = p.parent()
                && !parent.as_os_str().is_empty()
            {
                tokio::fs::create_dir_all(parent).await.map_err(note_io)?;
            }
            options.write(true).create_new(true);
        }
        "append" => {
            if let Some(parent) = p.parent()
                && !parent.as_os_str().is_empty()
            {
                tokio::fs::create_dir_all(parent).await.map_err(note_io)?;
            }
            options.create(true).append(true);
        }
        other => {
            return Err(ObsidianError::Invalid(format!(
                "mode must be create or append, got '{other}'"
            )));
        }
    }
    let mut file = options.open(&p).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            ObsidianError::Invalid(format!("{path} already exists; choose another path"))
        } else {
            note_io(e)
        }
    })?;
    file.write_all(content.as_bytes()).await.map_err(note_io)?;
    file.flush().await.map_err(note_io)?;
    let meta = file.metadata().await.map_err(note_io)?;
    Ok(json!({"vault": vault, "path": path, "mode": mode, "size_bytes": meta.len()}))
}

/// notes.list: list Markdown notes under a vault folder.
pub async fn list(vault: &str, path: Option<&str>) -> Result<Value> {
    let root = match path.filter(|p| !p.is_empty()) {
        Some(p) => vault_join(vault, p)?,
        None => PathBuf::from(vault),
    };
    root.metadata().map_err(note_io)?;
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
    root.metadata().map_err(note_io)?;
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
    write(vault, &dest_rel, &out, "create").await?;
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

    fn link_dir(target: &Path, link: &Path) {
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd.exe")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .status()
                .unwrap()
                .success()
        );
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    #[tokio::test]
    async fn linked_search_rejects_external_targets_and_cycles() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        let outside = tmp.path().join("vault-other");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("note.md"), "outside").unwrap();
        link_dir(&outside, &root.join("escape"));
        let vault = root.to_str().unwrap();
        let result = search_rg_with_links("outside", vault, true).await;
        assert!(matches!(result, Err(ObsidianError::Invalid(_))));
        check_link_tree(&root, std::slice::from_ref(&outside)).unwrap();
        let normal = search_rg("outside", vault).await.unwrap();
        assert_eq!(normal["stdout"], "");

        let cycle = tmp.path().join("cycle");
        std::fs::create_dir(&cycle).unwrap();
        link_dir(&cycle, &cycle.join("back"));
        let result = search_rg_with_links("test", cycle.to_str().unwrap(), true).await;
        assert!(matches!(result, Err(ObsidianError::Invalid(_))));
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
    async fn list_reports_missing_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let err = list(tmp.path().to_str().unwrap(), Some("missing"))
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            ObsidianError::NoteIo {
                code: "NOT_FOUND",
                ..
            }
        ));
    }

    #[cfg(windows)]
    #[test]
    fn untrusted_mount_is_not_a_missing_note() {
        let err = note_io(std::io::Error::from_raw_os_error(448));
        assert!(matches!(
            err,
            ObsidianError::NoteIo {
                code: "UNTRUSTED_MOUNT",
                ..
            }
        ));
    }

    #[tokio::test]
    async fn note_read_bounds_utf8_and_distinguishes_absence() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().to_str().unwrap();
        let missing = read(vault, "missing.md").await.unwrap_err();
        assert!(missing.to_string().contains("NOT_FOUND"));
        let p = tmp.path().join("test.md");
        std::fs::write(&p, "").unwrap();
        let empty = read(vault, "test.md").await.unwrap();
        assert_eq!(empty["content"], "");
        assert_eq!(empty["truncated"], false);
        let prefix = "a".repeat(MAX_READ_BYTES as usize - 1);
        std::fs::write(&p, format!("{prefix}한")).unwrap();
        let text = read(vault, "test.md").await.unwrap();
        assert_eq!(text["size_bytes"], MAX_READ_BYTES + 2);
        assert_eq!(text["truncated"], true);
        assert!(text["content"].as_str() == Some(&prefix));
        std::fs::write(&p, format!("{prefix}b")).unwrap();
        let exact = read(vault, "test.md").await.unwrap();
        assert_eq!(exact["truncated"], false);
        assert_eq!(
            exact["content"].as_str().unwrap().len(),
            MAX_READ_BYTES as usize
        );
    }

    #[tokio::test]
    async fn note_create_has_only_one_winner() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().to_str().unwrap();
        let (a, b) = tokio::join!(
            write(vault, "sub/a.md", "first", "create"),
            write(vault, "sub/a.md", "second", "create")
        );
        assert_ne!(a.is_ok(), b.is_ok());
        let winner = if a.is_ok() { "first" } else { "second" };
        assert_eq!(read(vault, "sub/a.md").await.unwrap()["content"], winner);
    }

    #[test]
    fn note_paths_stay_in_the_vault() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        let other = tmp.path().join("other");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&other).unwrap();
        link_dir(&other, &root.join("linked"));
        let vault = root.to_str().unwrap();
        assert!(vault_join(vault, other.to_str().unwrap()).is_err());
        assert!(vault_join(vault, "linked/sub/new.md").is_err());
        assert!(vault_join(vault, "sub/new.md").is_ok());
        assert!(vault_join(vault, "sub/v1..v2.md").is_ok());
        assert!(vault_join(vault, "sub/../escape.md").is_err());
    }

    #[tokio::test]
    async fn append_creates_missing_parent_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().to_str().unwrap();
        write(vault, "nested/dir/log.md", "line1\n", "append")
            .await
            .unwrap();
        write(vault, "nested/dir/log.md", "line2\n", "append")
            .await
            .unwrap();
        let res = read(vault, "nested/dir/log.md").await.unwrap();
        assert_eq!(res["content"], "line1\nline2\n");
    }

    #[test]
    fn loopback_origin_accepts_and_rejects() {
        assert!(loopback_origin("http://127.0.0.1:51361", "JOONS_OMNISEARCH_URL").is_ok());
        assert!(loopback_origin("https://localhost:27124/", "JOONS_OBSIDIAN_REST_URL").is_ok());
        assert!(loopback_origin("https://[::1]:27124", "JOONS_OBSIDIAN_REST_URL").is_ok());
        assert!(loopback_origin("http://example.invalid:51361", "JOONS_OMNISEARCH_URL").is_err());
        assert!(loopback_origin("http://127.0.0.1@evil.invalid", "JOONS_OMNISEARCH_URL").is_err());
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
        assert!(standardize(&vault, "a.md").await.is_err());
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
