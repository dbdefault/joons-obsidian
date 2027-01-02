use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

mod versions;

pub const MAX_READ_BYTES: u64 = 1_048_576;
pub const SEARCH_PAGE_BYTES: usize = 32_768;
pub const MAX_OUTPUT_CHARS: usize = 200_000;
pub const DEFAULT_SEARCH_LIMIT: usize = 100;
pub const MAX_SEARCH_LIMIT: usize = 500;
pub const DEFAULT_LINKS_LIMIT: usize = 200;
pub const MAX_LINKS_LIMIT: usize = 500;
const OUTPUT_CAP: usize = MAX_OUTPUT_CHARS * 4 + 4;
const RUN_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, thiserror::Error)]
pub enum ObsidianError {
    #[error("{0}")]
    Invalid(String),
    #[error(
        "VERSION_MISMATCH: note version mismatch. Read the current note on the same PC before appending."
    )]
    VersionMismatch,
    #[error("NOT_CONFIGURED: {0}")]
    NotConfigured(String),
    #[error(
        "EXECUTABLE_NOT_FOUND: pure program '{0}' is not installed or not on PATH. Check notes.programs or run 'joons-obsidian programs' on the same PC."
    )]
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
    if let Some((idx, _)) = s.char_indices().nth(MAX_OUTPUT_CHARS) {
        s.truncate(idx);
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
    let (status, (raw_out, out_cut), raw_err, err_cut) =
        program_output(program, args, stdin_data, async |pipe| {
            read_capped_stream(Some(pipe), OUTPUT_CAP).await
        })
        .await?;
    let to_text = |b: Vec<u8>| {
        String::from_utf8(b)
            .unwrap_or_else(|e| String::from_utf8_lossy(&e.into_bytes()).into_owned())
    };
    let (stdout, t1) = truncate(to_text(raw_out));
    let (stderr, t2) = truncate(to_text(raw_err));
    Ok(ProgramOutput {
        program: program.to_string(),
        exit_code: status.code(),
        stdout,
        stderr,
        truncated: out_cut || err_cut || t1 || t2,
    })
}

async fn read_capped_stream<R: tokio::io::AsyncRead + Unpin>(
    pipe: Option<R>,
    max_bytes: usize,
) -> std::io::Result<(Vec<u8>, bool)> {
    let Some(mut reader) = pipe else {
        return Ok((Vec::new(), false));
    };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        if buf.len() < max_bytes {
            let keep = (max_bytes - buf.len()).min(n);
            buf.extend_from_slice(&chunk[..keep]);
            if keep < n {
                truncated = true;
            }
        } else {
            truncated = true;
        }
    }
    Ok((buf, truncated))
}

async fn program_output<T>(
    program: &str,
    args: &[String],
    stdin_data: Option<&str>,
    read_stdout: impl AsyncFnOnce(tokio::process::ChildStdout) -> std::io::Result<T>,
) -> Result<(std::process::ExitStatus, T, Vec<u8>, bool)> {
    let mut cmd = background_async(program);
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
    let stdin_pipe = child.stdin.take();
    let stdout_pipe = child.stdout.take().expect("stdout piped");
    let stderr_pipe = child.stderr.take();
    let fut = async {
        let (out_res, err_res, status_res, input_res) = tokio::join!(
            read_stdout(stdout_pipe),
            read_capped_stream(stderr_pipe, OUTPUT_CAP),
            child.wait(),
            async move {
                if let (Some(data), Some(mut stdin)) = (stdin_data, stdin_pipe) {
                    stdin.write_all(data.as_bytes()).await?;
                    stdin.shutdown().await?;
                }
                Ok::<_, std::io::Error>(())
            }
        );
        if let Err(error) = input_res
            && error.kind() != std::io::ErrorKind::BrokenPipe
        {
            return Err(error);
        }
        let (stderr, cut) = err_res?;
        Ok::<_, std::io::Error>((status_res?, out_res?, stderr, cut))
    };
    // The MCP caller stops waiting at 60s. Return a typed CLI failure first.
    let deadline = if program == OBSIDIAN_CLI {
        Duration::from_secs(45)
    } else {
        RUN_TIMEOUT
    };
    tokio::time::timeout(deadline, fut)
        .await
        .map_err(|_| timeout_error(program, deadline))?
        .map_err(|e| ObsidianError::Io(format!("failed to run {program}: {e}")))
}

fn timeout_error(program: &str, deadline: Duration) -> ObsidianError {
    let seconds = deadline.as_secs();
    let message = if program == OBSIDIAN_CLI {
        format!(
            "{program} timed out after {seconds}s: the Obsidian CLI needs an already-running interactive Obsidian GUI app with the vault open; open the app or use notes.search_rg for headless or automated search"
        )
    } else {
        format!("{program} timed out after {seconds}s")
    };
    note_io(std::io::Error::new(std::io::ErrorKind::TimedOut, message))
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

pub fn require_query(query: &str) -> Result<()> {
    if query.trim().is_empty() {
        return Err(ObsidianError::Invalid(
            "INVALID_ARGUMENT: query must be a nonempty string".into(),
        ));
    }
    Ok(())
}

pub fn parse_limit(raw: Option<&str>, default: usize, max: usize) -> Result<usize> {
    let Some(value) = raw else {
        return Ok(default);
    };
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ObsidianError::Invalid(format!(
            "INVALID_ARGUMENT: limit must be a positive decimal integer from 1 to {max}"
        )));
    }
    let parsed = value.parse::<usize>().map_err(|_| {
        ObsidianError::Invalid(format!(
            "INVALID_ARGUMENT: limit must be a positive decimal integer from 1 to {max}"
        ))
    })?;
    if parsed == 0 || parsed > max {
        return Err(ObsidianError::Invalid(format!(
            "INVALID_ARGUMENT: limit must be a positive decimal integer from 1 to {max}"
        )));
    }
    Ok(parsed)
}

pub fn parse_cli_format(raw: Option<&str>) -> Result<&'static str> {
    match raw.filter(|v| !v.is_empty()) {
        None | Some("text") => Ok("text"),
        Some("json") => Ok("json"),
        Some(_) => Err(ObsidianError::Invalid(
            "INVALID_ARGUMENT: format must be text or json".into(),
        )),
    }
}

fn cap_plugin_hits(mut value: Value, limit: usize) -> Value {
    value["limit"] = json!(limit);
    let stdout = value["stdout"].as_str().unwrap_or("").to_string();
    if value["truncated"] == true {
        return value;
    }
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&stdout) else {
        return value;
    };
    let total = items.len();
    let kept: Vec<_> = items.into_iter().take(limit).collect();
    let returned = kept.len();
    value["stdout"] = json!(serde_json::to_string(&kept).unwrap_or_else(|_| "[]".into()));
    value["total"] = json!(total);
    value["returned"] = json!(returned);
    value["truncated"] = json!(returned < total);
    value
}

fn cap_cli_hits(mut value: Value, format: &str, limit: usize) -> Value {
    value["limit"] = json!(limit);
    value["format"] = json!(format);
    if value["truncated"] == true {
        return value;
    }
    let stdout = value["stdout"].as_str().unwrap_or("").to_string();
    if format == "json" {
        return cap_plugin_hits(value, limit);
    }
    let lines: Vec<&str> = stdout.lines().filter(|line| !line.is_empty()).collect();
    let total = lines.len();
    if total <= limit {
        value["total"] = json!(total);
        value["returned"] = json!(total);
        return value;
    }
    let kept = lines[..limit].join("\n");
    value["stdout"] = json!(if kept.is_empty() {
        kept
    } else {
        format!("{kept}\n")
    });
    value["total"] = json!(total);
    value["returned"] = json!(limit);
    value["truncated"] = json!(true);
    value
}

/// notes.search_omnisearch: Omnisearch plugin HTTP API.
/// Default http://127.0.0.1:51361, override JOONS_OMNISEARCH_URL.
/// Fails by name when the Obsidian app or plugin is not running.
pub async fn search_omnisearch(query: &str) -> Result<Value> {
    search_omnisearch_limited(query, DEFAULT_SEARCH_LIMIT).await
}

pub async fn search_omnisearch_limited(query: &str, limit: usize) -> Result<Value> {
    require_query(query)?;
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
        return Err(ObsidianError::NotConfigured(format!(
            "Omnisearch HTTP API is not reachable on this host (Obsidian app or Omnisearch plugin not running?): {}",
            out.stderr.trim()
        )));
    }
    Ok(cap_plugin_hits(program_value(out), limit))
}

pub(crate) const OBSIDIAN_CLI: &str = if cfg!(windows) {
    "Obsidian.com"
} else {
    "obsidian"
};

/// notes.search_cli: official Obsidian CLI search.
/// Requires the Obsidian app running; errors say so.
pub async fn search_cli(
    query: &str,
    vault: Option<&str>,
    path: Option<&str>,
    limit: Option<&str>,
    format: Option<&str>,
    vault_root: Option<&Path>,
) -> Result<Value> {
    require_query(query)?;
    let limit = parse_limit(limit, DEFAULT_SEARCH_LIMIT, MAX_SEARCH_LIMIT)?;
    let format = parse_cli_format(format)?;
    let mut args = Vec::new();
    if let Some(v) = vault {
        if v.trim().is_empty() || v.contains('\0') {
            return Err(invalid_path("expected a nonblank CLI vault without NUL"));
        }
        args.push(format!("vault={v}"));
    }
    args.push("search".into());
    args.push(format!("query={query}"));
    if let Some(p) = path {
        require_relative_path(p)?;
        if let Some(root) = vault_root {
            check_cli_folder(root, p)?;
        }
        args.push(format!("path={p}"));
    }
    args.push(format!("limit={limit}"));
    args.push(format!("format={format}"));
    let out = run_program(OBSIDIAN_CLI, &args).await?;
    let value = program_value(out);
    if let Some(error) = cli_failure(&value) {
        return Err(error);
    }
    Ok(cap_cli_hits(value, format, limit))
}

fn check_cli_folder(root: &Path, path: &str) -> Result<()> {
    let root = root
        .to_str()
        .ok_or_else(|| invalid_path("non-UTF8 vault root"))?;
    let folder = vault_join(root, path)?;
    if !folder.is_dir() {
        return Err(invalid_path("expected an existing folder"));
    }
    Ok(())
}

fn cli_failure(value: &Value) -> Option<ObsidianError> {
    if value["exit_code"].as_i64() != Some(0) {
        return None;
    }
    let stdout = value["stdout"].as_str()?.trim();
    if stdout == "Vault not found." {
        return Some(ObsidianError::NoteIo {
            code: "VAULT_NOT_FOUND",
            source: std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Obsidian CLI reported 'Vault not found.'; check the app vault name on this host and notes.vaults for registered names",
            ),
        });
    }
    if stdout.starts_with("Error:") {
        return Some(ObsidianError::Invalid(format!(
            "INVALID_ARGUMENT: Obsidian CLI reported: {stdout}"
        )));
    }
    None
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
    search_rest_limited(query, DEFAULT_SEARCH_LIMIT).await
}

pub async fn search_rest_limited(query: &str, limit: usize) -> Result<Value> {
    require_query(query)?;
    let base = env_or("JOONS_OBSIDIAN_REST_URL", "https://127.0.0.1:27124");
    let base = loopback_origin(&base, "JOONS_OBSIDIAN_REST_URL")?;
    let key = std::env::var("JOONS_OBSIDIAN_REST_KEY").map_err(|_| {
        ObsidianError::NotConfigured(
            "JOONS_OBSIDIAN_REST_KEY is not set; Local REST API key required".into(),
        )
    })?;
    if key.trim().is_empty() || key.contains(['"', '\\', '\r', '\n']) {
        return Err(ObsidianError::NotConfigured(
            "Invalid Local REST API key".into(),
        ));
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
    let value = rest_search_result(out)?;
    Ok(cap_plugin_hits(value, limit))
}

fn rest_search_result(out: ProgramOutput) -> Result<Value> {
    if out.exit_code != Some(0) {
        return Err(ObsidianError::Io(format!(
            "Local REST API search failed (Obsidian app or plugin not running?): {}",
            out.stderr.trim()
        )));
    }
    if !out.truncated
        && !matches!(
            serde_json::from_str::<Value>(&out.stdout),
            Ok(Value::Array(_))
        )
    {
        return Err(ObsidianError::Io(
            "Local REST API search expected a JSON array".into(),
        ));
    }
    Ok(program_value(out))
}

#[test]
fn rest_search_checks_only_complete_successes() {
    let parse = |stdout: &str, truncated, code| {
        rest_search_result(ProgramOutput {
            program: "curl".into(),
            exit_code: Some(code),
            stdout: stdout.into(),
            stderr: "diagnostic".into(),
            truncated,
        })
    };
    for body in ["[]", r#" [ {"file":"example.md"} ] "#] {
        assert_eq!(parse(body, false, 0).unwrap()["stdout"], body);
    }
    for body in ["{}", "<html>", "", "null", "[1,"] {
        assert!(matches!(parse(body, false, 0), Err(ObsidianError::Io(_))));
    }
    assert_eq!(parse("[1,", true, 0).unwrap()["truncated"], true);
    let err = parse("[]", false, 22).unwrap_err();
    assert!(matches!(err, ObsidianError::Io(_)));
    assert!(err.to_string().contains("diagnostic"));
}

/// notes.search_rg: ripgrep fallback for when the Obsidian app
/// is not running. The program field says this is the fallback.
pub async fn search_rg(pattern: &str, vault: &str) -> Result<Value> {
    search_rg_with_links(pattern, vault, false).await
}

fn rg_args(pattern: &str, vault: &str, follow: bool) -> Vec<String> {
    let mut args = vec![
        "--no-config".into(),
        "--null".into(),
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
    search_page(pattern, vault, follow, 0).await
}

/// Stable byte position in sorted rg output. Drain stdout after the page to avoid blocking rg.
pub async fn search_page(pattern: &str, vault: &str, follow: bool, offset: u64) -> Result<Value> {
    search_folder(pattern, vault, follow, offset, None).await
}

pub async fn search_folder(
    pattern: &str,
    vault: &str,
    follow: bool,
    offset: u64,
    folder: Option<&str>,
) -> Result<Value> {
    if pattern.trim().is_empty() || pattern.contains('\0') {
        return Err(ObsidianError::Invalid(
            "pattern must be nonblank and contain no NUL".into(),
        ));
    }
    let root = vault_root(vault)?;
    let scope = match folder {
        Some(f) if f.trim().is_empty() => {
            return Err(invalid_path("empty search folder"));
        }
        Some(f) => {
            let dir = vault_join(vault, f)?;
            if !dir.is_dir() {
                return Err(invalid_path("expected an existing folder"));
            }
            dir
        }
        None => root.clone(),
    };
    let link_check_ms = if follow {
        let t0 = std::time::Instant::now();
        let root = scope.clone();
        let extra = std::env::var_os("JOONS_OBSIDIAN_LINK_ROOTS")
            .map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
            .unwrap_or_default();
        tokio::task::spawn_blocking(move || check_link_tree(&root, &extra))
            .await
            .map_err(|e| ObsidianError::Io(e.to_string()))??;
        Some(t0.elapsed().as_millis() as u64)
    } else {
        None
    };
    let t1 = std::time::Instant::now();
    let mut args = rg_args(
        pattern,
        scope
            .to_str()
            .ok_or_else(|| invalid_path("non-UTF8 folder"))?,
        follow,
    );
    args.insert(0, "--sort=path".into());
    let (status, (mut raw, cut, valid), err, err_cut) =
        program_output("rg", &args, None, async |mut pipe| {
            let valid = if offset == 0 {
                true
            } else {
                let count =
                    tokio::io::copy(&mut (&mut pipe).take(offset - 1), &mut tokio::io::sink())
                        .await?;
                let mut boundary = [0];
                count == offset - 1 && pipe.read(&mut boundary).await? == 1 && boundary[0] == b'\n'
            };
            let (bytes, cut) = read_capped_stream(Some(pipe), SEARCH_PAGE_BYTES).await?;
            Ok((bytes, cut, valid))
        })
        .await?;
    if !valid && matches!(status.code(), Some(0 | 1)) {
        return Err(ObsidianError::Invalid(
            "invalid search offset; restart on an unchanged vault".into(),
        ));
    }
    // rg --null emits path NUL line-number:match LF. A newline inside
    // the next path must never become this page's continuation point.
    let mut matches = std::collections::BTreeSet::new();
    let mut start = 0;
    while let Some(path_len) = raw[start..].iter().position(|&b| b == 0) {
        let sep = start + path_len;
        let text = sep + 1;
        let end = match raw[text..].iter().position(|&b| b == b'\n') {
            Some(n) => text + n + 1,
            None if cut => break,
            None => raw.len(),
        };
        let file = std::str::from_utf8(&raw[start..sep])
            .map_err(|_| ObsidianError::Io("non-UTF8 path in ripgrep output".into()))?;
        if let Ok(relative) = Path::new(file).strip_prefix(&root) {
            matches.insert(relative.to_owned());
        }
        raw[sep] = b':';
        start = end;
    }
    let next = if cut {
        if start == 0 {
            return Err(ObsidianError::Invalid(
                "MATCH_TOO_LONG: narrow the pattern or read the file directly".into(),
            ));
        }
        raw.truncate(start);
        Some((offset + start as u64).to_string())
    } else {
        None
    };
    let (stderr, trimmed) = truncate(String::from_utf8_lossy(&err).into_owned());
    // Decode only complete records after computing the raw byte cursor.
    let (stdout, encoding_lossy) = match String::from_utf8(raw) {
        Ok(text) => (text, false),
        Err(e) => (String::from_utf8_lossy(e.as_bytes()).into_owned(), true),
    };
    let out = ProgramOutput {
        program: "rg".into(),
        exit_code: status.code(),
        stdout,
        stderr,
        truncated: cut || trimmed || err_cut,
    };
    let rg_ms = t1.elapsed().as_millis() as u64;
    let complete_ok = !out.truncated
        && matches!(out.exit_code, Some(0 | 1))
        && out.stderr.trim().is_empty()
        && !encoding_lossy
        && next.is_none();
    let match_count = matches.len();
    let mut v = program_value(out);
    v["vault"] = json!(root);
    if complete_ok {
        v["ok"] = json!(true);
        v["match_count"] = json!(match_count);
    }
    if encoding_lossy {
        v["encoding_lossy"] = json!(true);
        v["warning"] = json!(
            "Invalid UTF-8 was replaced in this search page. Reopen matches with notes.read and verify the original encoding before editing."
        );
    }
    if let Some(f) = folder {
        v["folder"] = json!(f);
    }
    if let Some(cursor) = next {
        v["next_offset"] = json!(cursor);
    }
    v["matches"] = Value::Array(
        matches
            .iter()
            .map(|p| json!({"relative_path":p,"absolute_path":root.join(p)}))
            .collect::<Vec<_>>(),
    );
    if let Some(obj) = v.as_object_mut() {
        obj.insert(
            "program".into(),
            json!("ripgrep (fallback: Obsidian app search not used)"),
        );
        if let Some(ms) = link_check_ms {
            obj.insert("link_check_ms".into(), json!(ms));
        }
        obj.insert("rg_ms".into(), json!(rg_ms));
    }
    Ok(v)
}

fn invalid_path(message: impl Into<String>) -> ObsidianError {
    ObsidianError::NoteIo {
        code: "INVALID_PATH",
        source: std::io::Error::new(std::io::ErrorKind::InvalidInput, message.into()),
    }
}

fn note_io(source: std::io::Error) -> ObsidianError {
    let code = match source.kind() {
        #[cfg(windows)]
        _ if source.raw_os_error() == Some(448) => "UNTRUSTED_MOUNT",
        std::io::ErrorKind::NotFound => "NOT_FOUND",
        std::io::ErrorKind::NotADirectory => "INVALID_PATH",
        std::io::ErrorKind::PermissionDenied => "PERMISSION_DENIED",
        std::io::ErrorKind::TimedOut => "TIMEOUT",
        _ => "IO_ERROR",
    };
    ObsidianError::NoteIo { code, source }
}

fn path_error(path: &Path, e: std::io::Error, vault: bool) -> ObsidianError {
    use std::io::ErrorKind::*;
    let (code, hint) = match e.kind() {
        NotFound if vault => ("VAULT_NOT_FOUND", "check the host and existing vault"),
        NotFound if path.parent().is_some_and(|p| !p.is_dir()) => (
            "PARENT_DIRECTORY_NOT_FOUND",
            "check the directory or use create for a new note",
        ),
        NotFound => ("FILE_NOT_FOUND", "check the note name or use create"),
        AlreadyExists => (
            "FILE_ALREADY_EXISTS",
            "read before append or choose another name",
        ),
        PermissionDenied => ("PERMISSION_DENIED", "check access on this host"),
        NotADirectory | IsADirectory | InvalidInput => {
            ("INVALID_PATH", "check the file and directory names")
        }
        _ => return note_io(e),
    };
    ObsidianError::NoteIo {
        code,
        source: std::io::Error::new(e.kind(), format!("{}: {e}; {hint}", path.display())),
    }
}

fn vault_root(vault: &str) -> Result<PathBuf> {
    if vault.trim().is_empty() || vault.contains('\0') {
        return Err(invalid_path("expected a nonblank vault without NUL"));
    }
    let root = Path::new(vault);
    let meta = root
        .symlink_metadata()
        .map_err(|e| path_error(root, e, true))?;
    if !meta.is_dir() || meta.is_symlink() {
        return Err(invalid_path(format!(
            "use an existing original vault directory: {vault}"
        )));
    }
    std::path::absolute(root).map_err(note_io)
}

fn require_relative_path(path: &str) -> Result<()> {
    if path.trim().is_empty() || path.contains('\0') {
        return Err(invalid_path(
            "expected a nonblank relative path without NUL",
        ));
    }
    #[cfg(windows)]
    for segment in path
        .split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != ".")
    {
        let stem = segment
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        let device = matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            });
        if device
            || segment.ends_with(['.', ' '])
            || segment.contains([':', '*', '?', '<', '>', '"', '|'])
            || segment.chars().any(|c| c < ' ')
        {
            return Err(invalid_path(
                "use an ordinary Windows vault path without devices, streams, trailing spaces or periods",
            ));
        }
    }
    if Path::new(path).components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    }) {
        return Err(invalid_path("path must stay inside the vault"));
    }
    Ok(())
}

fn vault_join(vault: &str, path: &str) -> Result<PathBuf> {
    require_relative_path(path)?;
    let invalid = || invalid_path(format!("path must stay inside the vault: {path}"));
    let base = vault_root(vault)?;
    let root = base.as_path();
    let joined = root.join(path);
    for ancestor in joined.ancestors().take_while(|p| *p != root) {
        match ancestor.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(note_io(e)),
            Ok(_) => {
                let resolved = ancestor.canonicalize().map_err(note_io)?;
                if !resolved.starts_with(root.canonicalize().map_err(note_io)?) {
                    return Err(invalid());
                }
                // Windows may report a missing child even though a file
                // occupies one of its parent components.
                if ancestor != joined && !resolved.metadata().map_err(note_io)?.is_dir() {
                    return Err(note_io(std::io::ErrorKind::NotADirectory.into()));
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
    let directory = || ObsidianError::Invalid(format!("{path} is a directory; use notes.list"));
    let file = tokio::fs::File::open(&p).await.map_err(|e| {
        // Windows denies opening a directory before handle metadata is available.
        if e.kind() == std::io::ErrorKind::PermissionDenied && p.is_dir() {
            directory()
        } else {
            path_error(&p, e, false)
        }
    })?;
    let meta = file.metadata().await.map_err(note_io)?;
    if meta.is_dir() {
        return Err(directory());
    }
    let mut bytes = Vec::new();
    file.take(MAX_READ_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(note_io)?;
    let truncated = bytes.len() as u64 > MAX_READ_BYTES;
    bytes.truncate(MAX_READ_BYTES as usize);
    let (content, encoding_lossy) = match std::str::from_utf8(&bytes) {
        Ok(valid) => (std::borrow::Cow::Borrowed(valid), false),
        Err(e) if truncated && e.error_len().is_none() => {
            // Only the preview boundary split a code point. A real EOF is lossy.
            (
                std::borrow::Cow::Borrowed(
                    std::str::from_utf8(&bytes[..e.valid_up_to()]).expect("valid UTF-8 prefix"),
                ),
                false,
            )
        }
        Err(_) => (String::from_utf8_lossy(&bytes), true),
    };
    let mut out = json!({
        "vault": vault,
        "path": path,
        "size_bytes": meta.len(),
        "truncated": truncated,
        "encoding_lossy": encoding_lossy,
        "content": content,
    });
    if !truncated && bytes.len() as u64 == meta.len() && meta.is_file() {
        let digest = versions::digest(&bytes);
        out["version_token"] = json!(format!("sha256:{digest}"));
        out["sha256"] = json!(digest);
    }
    if encoding_lossy {
        out["warning"] = json!(
            "Non-UTF-8 byte sequence detected; replacement characters were inserted during decoding. Do not rewrite this file before verifying the original encoding."
        );
    }
    Ok(out)
}

/// notes.write: create or append only. No overwrite, no delete.
pub async fn write(vault: &str, path: &str, content: &str, mode: &str) -> Result<Value> {
    write_checked(vault, path, content, mode, None).await
}

pub async fn write_checked(
    vault: &str,
    path: &str,
    content: &str,
    mode: &str,
    expected_version: Option<&str>,
) -> Result<Value> {
    if let Some(expected) = expected_version {
        versions::validate(mode, expected)?;
    }
    let p = vault_join(vault, path)?;
    let mut options = tokio::fs::OpenOptions::new();
    match mode {
        "create" => {
            if let Some(parent) = p.parent()
                && !parent.as_os_str().is_empty()
            {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| path_error(parent, e, false))?;
            }
            options.write(true).create_new(true);
        }
        "append" => {
            options.read(expected_version.is_some()).append(true);
        }
        other => {
            return Err(ObsidianError::Invalid(format!(
                "mode must be create or append, got '{other}'"
            )));
        }
    }
    let mut file = options
        .open(&p)
        .await
        .map_err(|e| path_error(&p, e, false))?;
    let bytes = content.as_bytes();
    let (size, version, check) = if let Some(expected) = expected_version {
        let (start, size, token) = versions::append(file, &p, bytes, expected).await?;
        let check = if start.checked_add(bytes.len() as u64) != Some(size) {
            Ok(Some("size_changed_after_flush"))
        } else {
            match vault_join(vault, path) {
                Ok(saved) => versions::verify(&saved, size, &token).await,
                Err(e) => Err(e),
            }
        };
        (size, Some(token), check)
    } else {
        let start = if mode == "append" {
            file.metadata().await.map_err(note_io)?.len()
        } else {
            0
        };
        file.write_all(bytes).await.map_err(versions::uncertain)?;
        file.flush().await.map_err(versions::uncertain)?;
        let size = file.metadata().await.map_err(versions::uncertain)?.len();
        let check = verify_written_range(vault, path, start, bytes, size).await;
        let token = (mode == "create").then(|| format!("sha256:{}", versions::digest(bytes)));
        (size, token, check)
    };
    let verify_reason = check.unwrap_or(Some("reread_failed"));
    let verified = verify_reason.is_none();
    let mut out = json!({
        "vault": vault, "path": path, "mode": mode, "size_bytes": size,
        "write_status": "completed",
        "written_bytes_verified": verified,
        "verify_state": if verified { "verified" } else { "unverified" },
        "verify_reason": verify_reason,
        "review": "Do not repeat a write on failed verification. Reopen the saved note and verify YAML, evidence and link targets."
    });
    if let Some(token) = version.filter(|_| verified) {
        out["version_token"] = json!(token);
    }
    Ok(out)
}

// Reopen the destination and compare the bytes written by this call. The
// capped, decoded notes.read preview cannot establish a byte-for-byte match.
async fn verify_written_range(
    vault: &str,
    path: &str,
    start: u64,
    expected: &[u8],
    size: u64,
) -> Result<Option<&'static str>> {
    const BLOCK_BYTES: usize = 64 * 1024;
    let mut saved = tokio::fs::File::open(vault_join(vault, path)?)
        .await
        .map_err(note_io)?;
    if start.checked_add(expected.len() as u64) != Some(size)
        || saved.metadata().await.map_err(note_io)?.len() != size
    {
        return Ok(Some("size_changed_after_flush"));
    }
    if start != 0 {
        saved.seek(SeekFrom::Start(start)).await.map_err(note_io)?;
    }
    let mut buffer = vec![0; expected.len().min(BLOCK_BYTES)];
    for chunk in expected.chunks(BLOCK_BYTES) {
        let bytes = &mut buffer[..chunk.len()];
        saved.read_exact(bytes).await.map_err(note_io)?;
        if bytes != chunk {
            return Ok(Some("content_mismatch"));
        }
    }
    if saved.metadata().await.map_err(note_io)?.len() != size {
        return Ok(Some("size_changed_after_flush"));
    }
    Ok(None)
}

/// notes.list: list Markdown notes under a vault folder.
pub async fn list(vault: &str, path: Option<&str>) -> Result<Value> {
    let root = match path.filter(|p| !p.is_empty()) {
        Some(p) => vault_join(vault, p)?,
        None => vault_root(vault)?,
    };
    if !root.metadata().map_err(note_io)?.is_dir() {
        return Err(ObsidianError::Invalid(
            "expected a directory; use notes.read for a single file".into(),
        ));
    }
    let mut out = run_program(
        "rg",
        &[
            "--no-config".into(),
            "--files".into(),
            "--glob".into(),
            "*.md".into(),
            root.to_string_lossy().into_owned(),
        ],
    )
    .await?;
    if out.exit_code == Some(1) && out.stderr.trim().is_empty() {
        out.exit_code = Some(0);
    }
    let mut value = program_value(out);
    value["vault"] = json!(vault_root(vault)?);
    Ok(value)
}

// Windows paths use backslash as a separator. On Unix a backslash is
// part of the actual filename and must survive the round trip to read.
fn note_path(path: &Path) -> std::borrow::Cow<'_, str> {
    let text = path.to_string_lossy();
    if cfg!(windows) && text.contains('\\') {
        text.replace('\\', "/").into()
    } else {
        text
    }
}

/// notes.links: check note names, vault paths and explicit relative links.
pub async fn links(vault: &str) -> Result<Value> {
    links_page(vault, 0, DEFAULT_LINKS_LIMIT).await
}

pub async fn links_page(vault: &str, offset: usize, limit: usize) -> Result<Value> {
    links_page_with_aliases(vault, offset, limit, &Default::default()).await
}

pub(crate) async fn links_page_with_aliases(
    vault: &str,
    offset: usize,
    limit: usize,
    aliases: &std::collections::BTreeMap<String, String>,
) -> Result<Value> {
    let root = &vault_root(vault)?;
    let mut paths = Vec::new();
    visit_markdown_paths(root, |path| paths.push(path)).await?;
    let mut names = std::collections::HashSet::new();
    let mut notes = std::collections::HashSet::new();
    for line in &paths {
        let path = Path::new(line);
        let rel = path
            .strip_prefix(root)
            .map_err(|e| ObsidianError::Io(e.to_string()))?;
        if let Some(stem) = rel.file_stem() {
            names.insert(stem.to_string_lossy().to_lowercase());
            notes.insert(note_path(&rel.with_extension("")).to_lowercase());
        }
    }
    // A relative link must first be resolved against its own source note.
    // Keep only the existence result for this scan, never a reusable path.
    let mut files = std::collections::HashMap::new();
    let mut file_exists = |relative: &str, allow_alias: bool| {
        let key = (relative.to_owned(), allow_alias);
        if let Some(&exists) = files.get(&key) {
            return exists;
        }
        let Ok(path) = vault_join(vault, relative) else {
            return false;
        };
        // An explicit registered prefix may identify a Markdown note on this
        // host. Check existence only. Never traverse an unregistered vault.
        let exists = path.is_file()
            || (allow_alias
                && relative.split_once('/').is_some_and(|(name, tail)| {
                    let Some(base) = aliases.get(name) else {
                        return false;
                    };
                    if tail.is_empty() || tail.ends_with('/') {
                        return false;
                    }
                    let note = if tail.to_ascii_lowercase().ends_with(".md") {
                        tail.to_owned()
                    } else {
                        format!("{tail}.md")
                    };
                    vault_join(base, &note).is_ok_and(|p| p.is_file())
                }));
        files.insert(key, exists);
        exists
    };
    let mut targets = std::collections::BTreeSet::new();
    let mut broken = std::collections::BTreeSet::new();
    for source in &paths {
        let text = tokio::fs::read_to_string(source)
            .await
            .map_err(|e| note_io(std::io::Error::new(e.kind(), format!("{source}: {e}"))))?;
        let stripped = strip_markdown_code(&text);
        for raw in extract_wikilinks(&stripped) {
            let inner = raw.trim_start_matches("[[").trim_end_matches("]]");
            let target = inner.split('|').next().unwrap_or(inner);
            let target = target
                .split('#')
                .next()
                .unwrap_or(target)
                .trim()
                .trim_end_matches('\\');
            if target.is_empty() {
                continue;
            }
            targets.insert(target.to_string());
            let key = target.to_lowercase();
            let key = key.strip_suffix(".md").unwrap_or(&key);
            let found = if key.starts_with("./") || key.starts_with("../") {
                let mut parent = Path::new(source)
                    .strip_prefix(root)
                    .map_err(|e| ObsidianError::Io(e.to_string()))?
                    .to_path_buf();
                parent.pop();
                let inside_vault = target.split('/').all(|part| match part {
                    "." => true,
                    ".." => parent.pop(),
                    name => {
                        parent.push(name);
                        true
                    }
                });
                let relative = note_path(&parent);
                let note = relative.to_lowercase();
                inside_vault
                    && (notes.contains(note.strip_suffix(".md").unwrap_or(&note))
                        || file_exists(&relative, false))
            } else {
                let note_found = if key.contains('/') {
                    notes.contains(key.trim_start_matches('/'))
                } else {
                    names.contains(key)
                };
                note_found || file_exists(target.trim_start_matches('/'), !target.starts_with('/'))
            };
            if !found {
                broken.insert(target.to_string());
            }
        }
    }
    let broken: Vec<_> = broken.into_iter().collect();
    let broken_count = broken.len();
    if offset > broken_count {
        return Err(ObsidianError::Invalid(format!(
            "INVALID_ARGUMENT: notes.links offset {offset} is past broken_count {broken_count}; use an unsigned decimal offset from 0 to {broken_count}"
        )));
    }
    let page: Vec<_> = broken.into_iter().skip(offset).take(limit).collect();
    let end = offset + page.len();
    Ok(json!({
        "vault": vault,
        "link_targets": targets.len(),
        "broken_count": broken_count,
        "broken_targets": page,
        "offset": offset.to_string(),
        "limit": limit,
        "truncated": end < broken_count,
        "next_offset": (end < broken_count).then(|| end.to_string()),
    }))
}

/// wiki.sources: list source notes for wiki digest under a
/// folder, with frontmatter title when present. Listing only;
/// wiki writing judgment belongs to the AI.
pub async fn wiki_sources(vault: &str, path: &str) -> Result<Value> {
    wiki_sources_page(vault, path, 0).await
}

pub async fn wiki_sources_page(vault: &str, path: &str, offset: usize) -> Result<Value> {
    let root = if path.is_empty() {
        vault_root(vault)?
    } else {
        vault_join(vault, path)?
    };
    if !root.metadata().map_err(note_io)?.is_dir() {
        return Err(ObsidianError::Invalid(
            "expected a directory; use notes.read for a single file".into(),
        ));
    }
    let mut files = Vec::new();
    let mut total = 0;
    visit_markdown_paths(&root, |line| {
        if !line.ends_with(".standard.md") {
            if total >= offset && files.len() < 500 {
                files.push(line);
            }
            total += 1;
        }
    })
    .await?;
    if offset > total {
        return Err(ObsidianError::Invalid(format!(
            "INVALID_ARGUMENT: wiki.sources offset {offset} is past total {total}; allowed offsets are unsigned decimals from 0 to {total}"
        )));
    }
    let vault_root = std::path::absolute(vault).map_err(note_io)?;
    let mut sources = Vec::with_capacity(files.len());
    for line in &files {
        let mut title = None;
        if let Ok(file) = tokio::fs::File::open(line).await {
            let mut buf = Vec::new();
            if file.take(8192).read_to_end(&mut buf).await.is_ok() {
                let text = String::from_utf8_lossy(&buf);
                title = extract_frontmatter_title(&text);
            }
        }
        let rel_path = Path::new(line)
            .strip_prefix(&vault_root)
            .map(note_path)
            .map_err(|e| ObsidianError::Io(e.to_string()))?;
        sources.push(json!({"path": rel_path, "title": title}));
    }
    let end = offset + sources.len();
    Ok(json!({
        "vault": vault, "folder": path, "sources": sources, "total": total,
        "truncated": end < total, "next_offset": (end < total).then(|| end.to_string())
    }))
}

async fn visit_markdown_paths(root: &Path, mut visit: impl FnMut(String)) -> Result<()> {
    let (status, (), _, _) = program_output(
        "rg",
        &[
            "--no-config".into(),
            "--files".into(),
            "--null".into(),
            "--sort".into(),
            "path".into(),
            "--glob".into(),
            "*.md".into(),
            "--".into(),
            root.to_string_lossy().into_owned(),
        ],
        None,
        async |pipe| {
            let mut reader = BufReader::new(pipe);
            let mut bytes = Vec::new();
            while reader.read_until(0, &mut bytes).await? != 0 {
                if bytes.pop() != Some(0) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "incomplete wiki source path",
                    ));
                }
                visit(String::from_utf8(std::mem::take(&mut bytes)).map_err(|_| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "non-UTF-8 wiki source path",
                    )
                })?);
            }
            Ok(())
        },
    )
    .await?;
    if !matches!(status.code(), Some(0 | 1)) {
        return Err(ObsidianError::Io(format!(
            "rg failed to list wiki sources: {status}"
        )));
    }
    Ok(())
}

/// wiki.write: create one wiki page. Obsidian standard
/// frontmatter is added when the content has none. Approval gate.
pub async fn wiki_write(vault: &str, path: &str, content: &str) -> Result<Value> {
    let has_frontmatter = split_frontmatter(content).is_some();
    let body = if has_frontmatter {
        content.to_string()
    } else {
        let title = Path::new(path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let escaped = yaml_escape_double_quoted(&title);
        format!("---\ntitle: \"{escaped}\"\ntags:\n  - wiki\nstatus: draft\n---\n\n{content}")
    };
    if !Path::new(vault).is_absolute() {
        return Err(ObsidianError::Invalid(
            "WIKI_ROOT_REQUIRED: use an absolute wiki vault".into(),
        ));
    }
    let destination = vault_join(vault, path)?;
    let mut receipt = write(vault, path, &body, "create").await?;
    receipt["absolute_path"] = json!(destination);
    Ok(receipt)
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
        .map_err(|e| path_error(&src, e, false))?;
    let title = Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut out = String::new();
    let mut body = text.as_str();
    if let Some(rest) = body.strip_prefix('\u{feff}') {
        out.push('\u{feff}');
        body = rest;
    }
    if let Some((fm, rest)) = split_frontmatter(body) {
        out.push_str(fm);
        body = rest;
    } else {
        let escaped = yaml_escape_double_quoted(&title);
        out.push_str(&format!(
            "---\ntitle: \"{escaped}\"\ntags: []\naliases: []\nstatus: draft\n---\n\n"
        ));
    }
    out.push_str(&convert_md_links(body));
    let dest_rel = format!("{}.standard.md", path.strip_suffix(".md").unwrap_or(path));
    let receipt = write(vault, &dest_rel, &out, "create").await?;
    Ok(json!({
        "vault": vault,
        "source": path,
        "standardized": dest_rel,
        "original_preserved": true,
        "written_bytes_verified": receipt["written_bytes_verified"],
        "verify_state": receipt["verify_state"],
        "verify_reason": receipt["verify_reason"],
        "review": receipt["review"],
        "size_bytes": receipt["size_bytes"],
    }))
}

/// Convert [text](target.md) to [[target|text]]; leave other
/// links (http, anchors, images) unchanged.
fn yaml_escape_double_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

/// Split a document into `(frontmatter_with_delimiters, rest)` only when it
/// starts with `---` (after an optional UTF-8 BOM) AND has a closing `---` or
/// `...` line. A lone horizontal rule `---` returns `None`.
fn split_frontmatter(text: &str) -> Option<(&str, &str)> {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = body.split_inclusive('\n');
    let first = lines.next()?;
    if first.trim_end() != "---" {
        return None;
    }
    let mut end = first.len();
    for line in lines {
        end += line.len();
        let trimmed = line.trim_end();
        if trimmed == "---" || trimmed == "..." {
            return Some((&body[..end], &body[end..]));
        }
    }
    None
}

fn extract_frontmatter_title(text: &str) -> Option<String> {
    let (fm, _) = split_frontmatter(text)?;
    let mut lines = fm.lines();
    // Skip opening `---`
    lines.next()?;
    for line in lines {
        let trimmed = line.trim_end();
        if trimmed == "---" || trimmed == "..." {
            break;
        }
        if let Some(rest) = line.strip_prefix("title:") {
            // Preview a single scalar only. Omit unsupported YAML instead of
            // returning a block indicator, collection, or trailing comment.
            if !rest.starts_with([' ', '\t']) {
                return None;
            }
            let val = rest.trim();
            if val.starts_with('"') {
                return serde_json::from_str::<String>(val).ok();
            }
            if val.starts_with('\'') {
                let inner = val.strip_prefix('\'')?.strip_suffix('\'')?;
                if inner.split("''").any(|part| part.contains('\'')) {
                    return None;
                }
                return Some(inner.replace("''", "'"));
            }
            if val.is_empty()
                || val.starts_with(['|', '>', '#', '[', '{', '&', '*', '!', '%', '@', '\x60'])
                || val == "~"
                || val.eq_ignore_ascii_case("null")
                || [" #", "\t#", ": ", ":\t"].iter().any(|s| val.contains(*s))
                || val.ends_with(':')
            {
                return None;
            }
            return Some(val.to_string());
        }
    }
    None
}

fn fence_marker(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    (count >= 3).then_some((ch, count))
}

fn is_closing_fence(line: &str, ch: char, min_count: usize) -> bool {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    count >= min_count && trimmed[count..].trim().is_empty()
}

/// Replace fenced code blocks and inline code spans with spaces/empty slices
/// so regex/scanner checks do not treat syntax examples as real wikilinks.
fn strip_markdown_code(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut active_fence: Option<(char, usize)> = None;
    let mut line_start = true;
    let mut i = 0;
    while i < text.len() {
        let line_end = text[i..]
            .find('\n')
            .map(|n| i + n + 1)
            .unwrap_or(text.len());
        if line_start {
            let line = &text[i..line_end];
            if let Some((fch, fcount)) = active_fence {
                if is_closing_fence(line, fch, fcount) {
                    active_fence = None;
                }
                out.push('\n');
                i = line_end;
                continue;
            }
            if let Some(fm) = fence_marker(line) {
                active_fence = Some(fm);
                out.push('\n');
                i = line_end;
                continue;
            }
            line_start = false;
        }
        if bytes[i] == b'`' {
            let tick_count = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            if let Some(close_rel) = find_closing_backticks(&bytes[i + tick_count..], tick_count) {
                let end = i + tick_count + close_rel + tick_count;
                for b in &bytes[i..end] {
                    if *b == b'\n' {
                        out.push('\n');
                    }
                }
                i = end;
                continue;
            }
        }
        let ch_len = text[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        out.push_str(&text[i..i + ch_len]);
        i += ch_len;
        if bytes[i - 1] == b'\n' {
            line_start = true;
        }
    }
    out
}

fn find_closing_backticks(bytes: &[u8], count: usize) -> Option<usize> {
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            if run == count {
                return Some(i);
            }
            i += run;
        } else if bytes[i] == b'\n' {
            // Inline code spans cannot cross a blank line (paragraph boundary).
            let mut j = i + 1;
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'\r') {
                j += 1;
            }
            if j >= bytes.len() || bytes[j] == b'\n' {
                return None;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    None
}

fn extract_wikilinks(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    for line in text.lines() {
        let mut rest = line;
        while let Some((candidate, tail)) = rest.split_once("]]") {
            if let Some(start) = candidate.rfind("[[")
                && !candidate[start + 2..].contains('[')
            {
                found.push(&rest[start..candidate.len() + 2]);
            }
            rest = tail;
        }
    }
    found
}

#[test]
fn malformed_opener_does_not_hide_later_links() {
    assert_eq!(
        extract_wikilinks("[[bad [[one]] [[open\n[[two]]"),
        vec!["[[one]]", "[[two]]"]
    );
}
#[tokio::test]
async fn file_is_not_a_vault_folder() {
    assert!(matches!(
        links_page(" ", 0, 10).await,
        Err(ObsidianError::NoteIo {
            code: "INVALID_PATH",
            ..
        })
    ));
    let d = tempfile::tempdir().unwrap();
    let v = d.path().to_str().unwrap();
    std::fs::write(d.path().join("test.md"), "test").unwrap();
    assert!(list(v, Some("test.md")).await.is_err());
    assert!(wiki_sources(v, "test.md").await.is_err());
    assert!(
        links(d.path().join("test.md").to_str().unwrap())
            .await
            .is_err()
    );
}

/// Convert [text](target.md) to [[target|text]]; leave other
/// links (http, anchors, images) and code blocks/spans unchanged.
pub fn convert_md_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut active_fence: Option<(char, usize)> = None;
    let mut line_start = true;
    let mut i = 0;
    while i < text.len() {
        let line_end = text[i..]
            .find('\n')
            .map(|n| i + n + 1)
            .unwrap_or(text.len());
        if line_start {
            let line = &text[i..line_end];
            if let Some((fch, fcount)) = active_fence {
                out.push_str(line);
                if is_closing_fence(line, fch, fcount) {
                    active_fence = None;
                }
                i = line_end;
                continue;
            }
            if let Some(fm) = fence_marker(line) {
                active_fence = Some(fm);
                out.push_str(line);
                i = line_end;
                continue;
            }
            if line.contains('|') {
                out.push_str(line);
                i = line_end;
                continue;
            }
            line_start = false;
        }
        if bytes[i] == b'`' {
            let tick_count = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            if let Some(close_rel) = find_closing_backticks(&bytes[i + tick_count..], tick_count) {
                let end = i + tick_count + close_rel + tick_count;
                out.push_str(&text[i..end]);
                i = end;
                continue;
            }
        }
        if bytes[i] == b'['
            && (i == 0 || bytes[i - 1] != b'!')
            && bytes[..i].iter().rev().take_while(|&&b| b == b'\\').count() % 2 == 0
            && let Some(close) = text[i + 1..line_end]
                .find(['[', ']', '\r', '\n'])
                .map(|n| n + 1)
            && text[i + close..line_end].starts_with("](")
            && let Some(end) = text[i + close..line_end].find(')')
        {
            let label = &text[i + 1..i + close];
            let target = &text[i + close + 2..i + close + end];
            if target.ends_with(".md")
                && target.len() > 3
                && !target.contains(['/', '\\', '#', '?', ':', '|', '[', ']'])
                && !label.contains('|')
            {
                let base = target.strip_suffix(".md").unwrap_or(target);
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
        if bytes[i - 1] == b'\n' {
            line_start = true;
        }
    }
    out
}

/// Keep CLI children off the interactive desktop, including redirected commands.
fn background_async(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let command = Command::new(program);
    #[cfg(windows)]
    {
        let mut command = command;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        command
    }
    #[cfg(not(windows))]
    command
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    #[test]
    fn search_limit_and_cli_format_reject_invalid_values() {
        assert_eq!(parse_limit(None, 100, 500).unwrap(), 100);
        assert_eq!(parse_limit(Some("1"), 100, 500).unwrap(), 1);
        assert_eq!(parse_limit(Some("500"), 100, 500).unwrap(), 500);
        for bad in ["", "0", "-1", "bogus", "501", "1.5", "+1"] {
            assert!(parse_limit(Some(bad), 100, 500).is_err(), "{bad}");
        }
        assert_eq!(parse_cli_format(None).unwrap(), "text");
        assert_eq!(parse_cli_format(Some("json")).unwrap(), "json");
        assert!(parse_cli_format(Some("bogus")).is_err());
        assert!(require_query("").is_err());
        assert!(require_query("  ").is_err());
        assert!(require_query("JOONS").is_ok());
    }

    #[test]
    fn plugin_and_cli_hits_are_capped() {
        let plugin = cap_plugin_hits(json!({"stdout":"[1,2,3,4]","truncated":false}), 2);
        assert_eq!(plugin["returned"], 2);
        assert_eq!(plugin["total"], 4);
        assert_eq!(plugin["truncated"], true);
        let cli = cap_cli_hits(
            json!({"stdout":"a.md\nb.md\nc.md\n","truncated":false}),
            "text",
            2,
        );
        assert_eq!(cli["stdout"], "a.md\nb.md\n");
        assert_eq!(cli["truncated"], true);
    }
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

    #[tokio::test]
    async fn distinguish_split_preview_from_incomplete_eof() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        let path = dir.path().join("preview.md");
        let mut bytes = vec![b'a'; MAX_READ_BYTES as usize - 1];
        bytes.extend_from_slice("中".as_bytes());
        std::fs::write(&path, &bytes).unwrap();
        let preview = read(vault, "preview.md").await.unwrap();
        assert_eq!(preview["truncated"], true);
        assert_eq!(preview["encoding_lossy"], false);
        assert_eq!(
            preview["content"].as_str().unwrap().len(),
            MAX_READ_BYTES as usize - 1
        );
        bytes.truncate(MAX_READ_BYTES as usize);
        std::fs::write(&path, bytes).unwrap();
        let eof = read(vault, "preview.md").await.unwrap();
        assert_eq!(eof["truncated"], false);
        assert_eq!(eof["encoding_lossy"], true);
    }

    #[tokio::test]
    async fn read_flags_non_utf8_lossy_bytes_separately_from_valid_replacement_char() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        std::fs::write(dir.path().join("clean.md"), "Cafe").unwrap();
        std::fs::write(dir.path().join("non_utf8.md"), b"Caf\xe9").unwrap();
        std::fs::write(dir.path().join("valid_fffd.md"), "Caf\u{fffd}").unwrap();

        let clean = read(vault, "clean.md").await.unwrap();
        assert_eq!(clean["encoding_lossy"], false);
        assert!(clean.get("warning").is_none());

        let lossy = read(vault, "non_utf8.md").await.unwrap();
        assert_eq!(lossy["encoding_lossy"], true);
        assert!(lossy["warning"].as_str().unwrap().contains("Non-UTF-8"));

        let valid_fffd = read(vault, "valid_fffd.md").await.unwrap();
        assert_eq!(valid_fffd["encoding_lossy"], false);
    }

    #[test]
    fn title_preview_omits_unsupported_yaml_instead_of_showing_markers() {
        for text in [
            "|-",
            ">",
            ">+2",
            "|2-",
            "# only a comment",
            "A title # comment",
            "Title\t# note",
            "['a','b']",
            "\"incomplete",
            "'single",
            "title: value",
            "null",
            "~",
        ] {
            let doc = format!("---\ntitle: {text}\n---\n");
            assert_eq!(extract_frontmatter_title(&doc), None, "{text}");
        }
        for (text, expected) in [
            ("C# tools", "C# tools"),
            ("'one # two'", "one # two"),
            ("\"# tag\"", "# tag"),
            ("\"line\\nbreak\"", "line\nbreak"),
            ("'it''s'", "it's"),
            ("한글", "한글"),
        ] {
            let doc = format!("---\ntitle: {text}\n---\n");
            assert_eq!(
                extract_frontmatter_title(&doc).as_deref(),
                Some(expected),
                "{text}"
            );
        }
        assert_eq!(
            extract_frontmatter_title("---\ntitle:untagged\n---\n"),
            None
        );
    }

    #[test]
    fn frontmatter_helpers_reject_hr_and_code_example_titles() {
        let hr_only = "---\n\n# Heading\n";
        assert!(split_frontmatter(hr_only).is_none());
        assert_eq!(extract_frontmatter_title(hr_only), None);

        let code_example_only = "# Properties Reference\n\n```yaml\ntitle: My Note Title\n```\n";
        assert_eq!(extract_frontmatter_title(code_example_only), None);

        let bom_fm = "\u{feff}---\ntitle: \"Real \\\"Quoted\\\" Title\"\n---\nBody\n";
        assert!(split_frontmatter(bom_fm).is_some());
        assert_eq!(
            extract_frontmatter_title(bom_fm),
            Some("Real \"Quoted\" Title".into())
        );
    }

    #[tokio::test]
    async fn links_ignore_wikilinks_inside_fenced_and_inline_code() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        std::fs::write(dir.path().join("real.md"), "ok").unwrap();
        std::fs::write(
            dir.path().join("index.md"),
            "See [[real]] and `[[inline_example]]`\n```md\n[[fenced_example]]\n```\n",
        )
        .unwrap();
        let out = links(vault).await.unwrap();
        assert_eq!(out["link_targets"], 1);
        assert_eq!(out["broken_targets"], json!([]));
    }

    #[tokio::test]
    async fn links_ignore_multiline_inline_code_and_keep_later_real_links() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        std::fs::write(dir.path().join("real.md"), "ok").unwrap();
        std::fs::write(
            dir.path().join("index.md"),
            "Code ``[[example]]\nstill inside`` then [[real]]\n\nUnclosed `[[hidden]]\nnext\n\n[[real]] and [[missing]]\n",
        )
        .unwrap();
        let out = links(vault).await.unwrap();
        assert_eq!(out["link_targets"], 3);
        assert_eq!(out["broken_targets"], json!(["hidden", "missing"]));
    }

    #[test]
    fn converts_md_links_skipping_code_blocks_and_inline_code() {
        let input = "See [Real](a/b.md) and `[Inline](x.md)`\n```md\n[Fenced](y.md)\n```\n";
        assert_eq!(
            convert_md_links(input),
            "See [Real](a/b.md) and `[Inline](x.md)`\n```md\n[Fenced](y.md)\n```\n"
        );
    }

    #[test]
    fn converts_md_links_preserves_markdown_table_lines() {
        let input = "| Col | Link |\n| --- | --- |\n| Row | [Label](target.md) |\nOutside [Label](target.md)\n";
        assert_eq!(
            convert_md_links(input),
            "| Col | Link |\n| --- | --- |\n| Row | [Label](target.md) |\nOutside [[target|Label]]\n"
        );
    }

    #[test]
    fn multiline_inline_code_span_preserves_example_links() {
        let input = "Example `` `[[example]]`\n[inside](x.md) `` end [Real](real.md)\n";
        assert_eq!(
            convert_md_links(input),
            "Example `` `[[example]]`\n[inside](x.md) `` end [[real|Real]]\n"
        );
        assert_eq!(
            convert_md_links("`[[example]]`\n\n[Real](real.md)\n"),
            "`[[example]]`\n\n[[real|Real]]\n"
        );
    }

    #[test]
    fn closing_backtick_after_multiline_span_still_allows_later_links() {
        assert_eq!(
            convert_md_links("Start ``[[example]]\ninside`` and [Real](real.md)\n"),
            "Start ``[[example]]\ninside`` and [[real|Real]]\n"
        );
    }

    #[test]
    fn unclosed_backtick_does_not_hide_links_in_next_paragraph() {
        let input = "Unclosed `[[example]]\nstill\n\nNext [[real]] and [Note](note.md)\n";
        assert_eq!(
            convert_md_links(input),
            "Unclosed `[[example]]\nstill\n\nNext [[real]] and [[note|Note]]\n"
        );
        assert_eq!(
            strip_markdown_code(input),
            "Unclosed `[[example]]\nstill\n\nNext [[real]] and [Note](note.md)\n"
        );
    }

    #[tokio::test]
    async fn repeated_attachments_are_relative_to_the_source_and_rechecked_next_call() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        for folder in ["first", "second"] {
            let source = dir.path().join(folder);
            std::fs::create_dir(&source).unwrap();
            std::fs::write(
                source.join("note.md"),
                "[[./cover.png]] [[./cover.png|cover]] [[../asset.pdf]] [[asset.pdf]]",
            )
            .unwrap();
        }
        std::fs::write(dir.path().join("first/cover.png"), "one").unwrap();
        std::fs::write(dir.path().join("asset.pdf"), "shared").unwrap();
        let first = match links(vault).await {
            Err(ObsidianError::MissingProgram(_)) => return,
            result => result.unwrap(),
        };
        assert_eq!(first["link_targets"], 3);
        assert_eq!(first["broken_targets"], json!(["./cover.png"]));
        std::fs::write(dir.path().join("second/cover.png"), "two").unwrap();
        std::fs::remove_file(dir.path().join("asset.pdf")).unwrap();
        let second = links(vault).await.unwrap();
        assert_eq!(second["link_targets"], first["link_targets"]);
        assert_eq!(
            second["broken_targets"],
            json!(["../asset.pdf", "asset.pdf"])
        );
    }

    #[tokio::test]
    async fn links_check_the_specified_folder_not_just_the_note_name() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        let sources = dir.path().join("sources");
        std::fs::create_dir(&sources).unwrap();
        std::fs::write(sources.join("report.md"), "source").unwrap();
        std::fs::write(dir.path().join("root-only.md"), "").unwrap();
        std::fs::write(sources.join("Figure.PNG"), "").unwrap();
        std::fs::write(
            dir.path().join("index.md"),
            "[[report]] [[sources/report#section|source]] [[sources/report.md]] [[wrong/report]]",
        )
        .unwrap();
        std::fs::write(
            sources.join("index.md"),
            "[[./root-only.md]] [[./Figure.PNG]] [[./report]] [[../index]] [[../wrong/report]] [[sources/report\\|표시]]",
        )
        .unwrap();
        let result = match links(vault).await {
            Err(ObsidianError::MissingProgram(_)) => return,
            result => result.unwrap(),
        };
        assert_eq!(
            result["broken_targets"],
            json!(["../wrong/report", "./root-only.md", "wrong/report"])
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn wiki_paths_preserve_literal_backslashes_on_unix() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        std::fs::create_dir(dir.path().join("x")).unwrap();
        std::fs::write(dir.path().join("x/item.md"), "directory").unwrap();
        std::fs::write(dir.path().join(r"x\item.md"), "literal").unwrap();
        let list = wiki_sources(vault, "").await.unwrap();
        let paths = list["sources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["path"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert!(
            paths.contains(&r"x\item.md") && paths.contains(&"x/item.md"),
            "{paths:?}"
        );
        for path in paths {
            let body = read(vault, path).await.unwrap();
            assert_eq!(
                body["content"],
                if path.contains('\\') {
                    "literal"
                } else {
                    "directory"
                }
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn links_do_not_treat_backslash_as_a_directory_on_unix() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        std::fs::write(dir.path().join(r"x\item.md"), "literal").unwrap();
        std::fs::write(dir.path().join("index.md"), "[[x/item.md]] [[./x/item.md]]").unwrap();
        let report = links(vault).await.unwrap();
        assert_eq!(
            report["broken_targets"],
            json!(["./x/item.md", "x/item.md"])
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn search_pagination_preserves_paths_with_newlines() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        let name = "a\nline.md";
        let path = dir.path().join(name);
        let record_len = path.to_str().unwrap().len() + 4; // NUL, line number, colon and newline
        let first = "x".repeat(SEARCH_PAGE_BYTES - record_len - vault.len() - 3);
        std::fs::write(&path, format!("{first}\nx\n")).unwrap();
        let page = search_page("x", vault, false, 0).await.unwrap();
        assert_eq!(page["matches"][0]["relative_path"], name);
        let next = page["next_offset"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .unwrap();
        assert_eq!(next as usize, record_len + first.len());
        let second = search_page("x", vault, false, next).await.unwrap();
        assert_eq!(second["matches"], page["matches"]);
        assert!(second["stdout"].as_str().unwrap().ends_with(":2:x\n"));
        assert!(second["next_offset"].is_null());
    }

    #[tokio::test]
    async fn wiki_offset_at_total_returns_an_empty_page_and_larger_fails() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        std::fs::write(dir.path().join("one.md"), "").unwrap();
        let first = match wiki_sources(vault, "").await {
            Err(ObsidianError::MissingProgram(_)) => return,
            other => other.unwrap(),
        };
        assert_eq!(first["total"], 1);
        let done = wiki_sources_page(vault, "", 1).await.unwrap();
        assert_eq!(done["sources"], json!([]));
        assert_eq!(done["total"], 1);
        assert_eq!(done["truncated"], false);
        assert!(done["next_offset"].is_null());
        assert!(matches!(
            wiki_sources_page(vault, "", 2).await,
            Err(ObsidianError::Invalid(message)) if message.contains("0 to 1")
        ));
    }

    #[tokio::test]
    async fn wiki_rejects_a_stale_cursor_after_the_last_source_disappears() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        let first = match wiki_sources(vault, "").await {
            Err(ObsidianError::MissingProgram(_)) => return,
            other => other.unwrap(),
        };
        assert_eq!(first["total"], 0);
        assert!(matches!(
            wiki_sources_page(vault, "", 500).await,
            Err(ObsidianError::Invalid(_))
        ));
    }

    #[tokio::test]
    async fn wiki_sources_reports_remaining_notes() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        let folder = dir.path().join("notes");
        std::fs::create_dir(&folder).unwrap();
        for i in 0..501 {
            std::fs::write(folder.join(format!("{i:03}.md")), "").unwrap();
        }
        let first = match wiki_sources(vault, "notes").await {
            Err(ObsidianError::MissingProgram(_)) => return,
            result => result.unwrap(),
        };
        assert_eq!(first["sources"].as_array().unwrap().len(), 500);
        assert_eq!(first["total"], 501);
        assert_eq!(first["next_offset"], "500");
        let last = wiki_sources_page(vault, "notes", 500).await.unwrap();
        assert_eq!(last["sources"].as_array().unwrap().len(), 1);
        assert_eq!(last["sources"][0]["path"], json!("notes/500.md"));
        assert_eq!(last["truncated"], false);
        assert!(last["next_offset"].is_null());
    }

    #[tokio::test]
    #[cfg(target_os = "linux")]
    async fn long_source_listing_preserves_pages_and_final_links() {
        let dir = tempfile::tempdir().unwrap();
        let vault = format!("{}{}", dir.path().display(), "/.".repeat(1550));
        for i in 0..666 {
            let text = match i {
                0 => "[[665]]",
                665 => "[[missing]]",
                _ => "",
            };
            std::fs::write(dir.path().join(format!("{i:03}.md")), text).unwrap();
        }
        let first = match wiki_sources(&vault, ".").await {
            Err(ObsidianError::MissingProgram(_)) => return,
            result => result.unwrap(),
        };
        assert_eq!(first["total"], 666);
        assert_eq!(first["next_offset"], "500");
        let last = wiki_sources_page(&vault, ".", 500).await.unwrap();
        assert_eq!(last["total"], 666);
        assert_eq!(last["truncated"], false);
        assert!(last["next_offset"].is_null());
        let paths: Vec<_> = [&first, &last]
            .into_iter()
            .flat_map(|page| page["sources"].as_array().unwrap())
            .map(|source| source["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths.len(), 666);
        for (i, path) in paths.iter().enumerate() {
            assert_eq!(*path, format!("{i:03}.md"));
        }
        let report = links(&vault).await.unwrap();
        assert_eq!(report["broken_targets"], json!(["missing"]));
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
    async fn path_contract_identifies_an_existing_file_in_a_parent_component() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().to_str().unwrap();
        let file = tmp.path().join("folder.md");
        std::fs::write(&file, "original").unwrap();
        for path in ["folder.md/new.md", "folder.md/missing/deeper/new.md"] {
            for err in [
                read(vault, path).await.unwrap_err(),
                list(vault, Some(path)).await.unwrap_err(),
                write(vault, path, "bad", "create").await.unwrap_err(),
                write(vault, path, "bad", "append").await.unwrap_err(),
            ] {
                assert!(
                    matches!(
                        &err,
                        ObsidianError::NoteIo {
                            code: "INVALID_PATH",
                            ..
                        }
                    ),
                    "{err}"
                );
            }
        }
        assert_eq!(std::fs::read_to_string(file).unwrap(), "original");
    }

    #[tokio::test]
    async fn path_contract_append_requires_existing_note() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().to_str().unwrap();
        for (path, code) in [
            ("nested/dir/log.md", "PARENT_DIRECTORY_NOT_FOUND"),
            ("log.md", "FILE_NOT_FOUND"),
        ] {
            let err = write(vault, path, "x", "append").await.unwrap_err();
            assert!(err.to_string().contains(code), "{err}");
            assert!(
                read(vault, path)
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains(code)
            );
        }
        assert!(!tmp.path().join("nested").exists());
        write(vault, "nested/dir/log.md", "line1\n", "create")
            .await
            .unwrap();
        write(vault, "nested/dir/log.md", "line2\n", "append")
            .await
            .unwrap();
        let res = read(vault, "nested/dir/log.md").await.unwrap();
        assert_eq!(res["content"], "line1\nline2\n");
    }

    #[tokio::test]
    async fn path_contract_no_implicit_vault() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("absent");
        let err = write(root.to_str().unwrap(), "a.md", "x", "create")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("VAULT_NOT_FOUND"));
        assert!(!root.exists());
    }

    #[tokio::test]
    async fn path_contract_search_to_read() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().to_str().unwrap();
        let path = "\u{d55c} \u{4e2d}/a.md";
        write(vault, path, "marker:2:test", "create").await.unwrap();
        let result = search_rg("marker", vault).await.unwrap();
        let preview = result["stdout"].as_str().unwrap();
        assert!(!preview.contains('\0'));
        assert!(preview.contains("a.md:1:marker"), "{preview}");
        let hit = &result["matches"][0];
        assert_eq!(
            Path::new(hit["absolute_path"].as_str().unwrap()),
            tmp.path().join(path)
        );
        assert_eq!(
            read(
                result["vault"].as_str().unwrap(),
                hit["relative_path"].as_str().unwrap()
            )
            .await
            .unwrap()["content"],
            "marker:2:test"
        );
        assert!(
            write(vault, path, "x", "create")
                .await
                .unwrap_err()
                .to_string()
                .contains("FILE_ALREADY_EXISTS")
        );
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
    async fn standardize_preserves_missing_source_errors_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        for (path, expected) in [
            ("missing.md", "FILE_NOT_FOUND"),
            ("absent/missing.md", "PARENT_DIRECTORY_NOT_FOUND"),
        ] {
            let error = standardize(vault, path).await.unwrap_err();
            assert!(
                matches!(&error, ObsidianError::NoteIo {code, ..} if *code == expected),
                "{error}"
            );
            assert!(error.to_string().contains("missing.md"), "{error}");
        }
        assert_eq!(std::fs::read_dir(vault).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn standardize_keeps_yaml_separate_from_body_links() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        let yaml = "---\r\ntags: []\r\naliases: []\r\nsource: '[원문](a.md)'\r\n---\r\n";
        let original = format!("{yaml}# 제목\n[[기존]] [참고](b.md)\n");
        write(vault, "note.md", &original, "create").await.unwrap();
        standardize(vault, "note.md").await.unwrap();
        assert_eq!(
            read(vault, "note.standard.md").await.unwrap()["content"],
            format!("{yaml}# 제목\n[[기존]] [[b|참고]]\n")
        );
    }

    #[tokio::test]
    async fn standardize_keeps_links_inside_multiline_inline_code() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        let body = "Example `` `[[example]]`\n[inside](x.md) `` end [Real](real.md)\n";
        write(vault, "source.md", body, "create").await.unwrap();
        standardize(vault, "source.md").await.unwrap();
        let out = read(vault, "source.standard.md").await.unwrap();
        let content = out["content"].as_str().unwrap();
        assert!(
            content.ends_with("Example `` `[[example]]`\n[inside](x.md) `` end [[real|Real]]\n")
        );
    }

    #[tokio::test]
    async fn write_receipts_reject_changed_sizes_and_lossy_matches() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        let name = "note.md";
        let path = dir.path().join(name);
        let check = |length| verify_written_range(vault, name, 3, b"end", length);
        assert!(check(6).await.is_err());
        std::fs::write(&path, b"abcend").unwrap();
        assert_eq!(check(6).await.unwrap(), None);
        assert_eq!(check(5).await.unwrap(), Some("size_changed_after_flush"));
        std::fs::write(&path, b"abcend!").unwrap();
        assert_eq!(check(6).await.unwrap(), Some("size_changed_after_flush"));
        std::fs::write(&path, b"abcEnD").unwrap();
        assert_eq!(check(6).await.unwrap(), Some("content_mismatch"));
        // Decoding these bytes as a preview produces a replacement character.
        std::fs::write(&path, b"abc\xff").unwrap();
        let preview = read(vault, name).await.unwrap();
        assert_eq!(preview["encoding_lossy"], true);
        assert_eq!(preview["content"], "abc\u{fffd}");
        assert_eq!(
            verify_written_range(vault, name, 3, "\u{fffd}".as_bytes(), 4)
                .await
                .unwrap(),
            Some("size_changed_after_flush")
        );
        let mut saved = vec![b'a'; 70_000];
        let expected = saved.clone();
        saved[69_999] = b'z';
        std::fs::write(&path, &saved).unwrap();
        assert_eq!(
            verify_written_range(vault, name, 0, &expected, 70_000)
                .await
                .unwrap(),
            Some("content_mismatch")
        );
    }

    #[tokio::test]
    async fn guarded_append_releases_lock_and_checks_the_full_note() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        let name = "note.md";
        let path = dir.path().join(name);
        let initial = "x".repeat(MAX_READ_BYTES as usize + 1);
        let created = write(vault, name, &initial, "create").await.unwrap();
        let expected = created["version_token"].as_str().unwrap();
        assert_eq!(
            expected,
            format!("sha256:{}", versions::digest(initial.as_bytes()))
        );
        let preview = read(vault, name).await.unwrap();
        assert_eq!(preview["truncated"], true);
        assert!(preview.get("version_token").is_none());
        let stale = format!("sha256:{}", "a".repeat(64));
        assert!(matches!(
            write_checked(vault, name, "bad", "append", Some(&stale)).await,
            Err(ObsidianError::VersionMismatch)
        ));
        let receipt = write_checked(vault, name, "끝", "append", Some(expected))
            .await
            .unwrap();
        assert_eq!(receipt["written_bytes_verified"], true);
        let latest = receipt["version_token"].as_str().unwrap();
        let saved = (initial + "끝").into_bytes();
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        assert_eq!(latest, format!("sha256:{}", versions::digest(&saved)));
        let mut edited = saved.clone();
        edited[0] = b'y';
        std::fs::write(&path, &edited).unwrap();
        assert_eq!(
            versions::verify(&path, saved.len() as u64, latest)
                .await
                .unwrap(),
            Some("content_mismatch")
        );
        assert!(matches!(
            write_checked(vault, name, "bad", "append", Some(latest)).await,
            Err(ObsidianError::VersionMismatch)
        ));
        assert_eq!(std::fs::read(&path).unwrap(), edited);
    }

    #[tokio::test]
    async fn lock_contention_and_legacy_append_have_distinct_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        let path = dir.path().join("a.md");
        let created = write(vault, "a.md", "", "create").await.unwrap();
        let expected = created["version_token"].as_str().unwrap();
        let lock = std::fs::OpenOptions::new()
            .append(true)
            .read(true)
            .open(&path)
            .unwrap();
        crate::append_lock::try_lock(&lock).unwrap();
        let blocked = write_checked(vault, "a.md", "wrong", "append", Some(expected)).await;
        crate::append_lock::unlock(&lock).unwrap();
        assert!(
            blocked
                .unwrap_err()
                .to_string()
                .contains("cannot lock note")
        );
        assert!(std::fs::read(&path).unwrap().is_empty());
        let guarded = write_checked(vault, "a.md", "", "append", Some(expected))
            .await
            .unwrap();
        assert_eq!(guarded["version_token"], expected);
        let legacy = write(vault, "a.md", "next", "append").await.unwrap();
        assert_eq!(legacy["written_bytes_verified"], true);
        assert!(legacy.get("version_token").is_none());
        assert_eq!(std::fs::read(&path).unwrap(), b"next");
    }

    #[tokio::test]
    async fn write_receipts_verify_bytes_beyond_the_read_preview() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        let original = format!("{}끝", "a".repeat(MAX_READ_BYTES as usize - 1));
        let created = write(vault, "note.md", &original, "create").await.unwrap();
        assert_eq!(created["written_bytes_verified"], true);
        assert_eq!(created["verify_state"], "verified");
        let suffix = format!("{}🌏", "가".repeat(24_000));
        for chunk in [suffix.as_str(), ""] {
            let receipt = write(vault, "note.md", chunk, "append").await.unwrap();
            assert_eq!(receipt["written_bytes_verified"], true);
            assert_eq!(receipt["verify_reason"], Value::Null);
            assert_eq!(receipt["size_bytes"], original.len() + suffix.len());
        }
        let preview = read(vault, "note.md").await.unwrap();
        assert_eq!(preview["truncated"], true);
        assert_eq!(preview["encoding_lossy"], false);
        assert_eq!(
            preview["content"].as_str().unwrap().len(),
            MAX_READ_BYTES as usize - 1
        );
        let saved = std::fs::read_to_string(dir.path().join("note.md")).unwrap();
        assert_eq!(saved, original + &suffix);
    }

    #[tokio::test]
    async fn generated_headers_do_not_invalidate_large_write_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_str().unwrap();
        let content = "a".repeat(MAX_READ_BYTES as usize);
        let wiki = wiki_write(vault, "wiki.md", &content).await.unwrap();
        assert_eq!(wiki["written_bytes_verified"], true);
        std::fs::write(dir.path().join("source.md"), &content).unwrap();
        let copy = standardize(vault, "source.md").await.unwrap();
        assert_eq!(copy["written_bytes_verified"], true);
        assert_eq!(copy["verify_state"], "verified");
        assert!(copy["verify_reason"].is_null());
        assert!(copy["size_bytes"].as_u64().unwrap() > MAX_READ_BYTES);
        for name in ["source.standard.md", "wiki.md"] {
            let file = std::fs::read_to_string(dir.path().join(name)).unwrap();
            assert!(file.starts_with("---\n") && file.ends_with(&content));
        }
        assert_eq!(
            std::fs::read_to_string(dir.path().join("source.md")).unwrap(),
            content
        );
    }

    #[tokio::test]
    async fn write_read_and_standardize_preserves_original() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_string_lossy().into_owned();
        let created = write(&vault, "a.md", "link [b](b.md)\n", "create")
            .await
            .unwrap();
        assert_eq!(created["written_bytes_verified"], true);
        let appended = write(&vault, "a.md", "추가\n", "append").await.unwrap();
        assert_eq!(appended["written_bytes_verified"], true);
        assert!(write(&vault, "a.md", "x", "create").await.is_err());
        let v = standardize(&vault, "a.md").await.unwrap();
        assert_eq!(v["original_preserved"], json!(true));
        assert_eq!(v["written_bytes_verified"], true);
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

#[tokio::test]
async fn absent_vault_keeps_code_for_implicit_root() {
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("absent");
    for path in [None, Some("."), Some("")] {
        assert!(matches!(
            list(missing.to_str().unwrap(), path).await,
            Err(ObsidianError::NoteIo {
                code: "VAULT_NOT_FOUND",
                ..
            })
        ));
    }
}

#[cfg(test)]
#[tokio::test]
async fn search_rg_keeps_pages_bounded_and_preserves_every_match_line() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().to_str().unwrap();
    let body: String = (0..400)
        .map(|i| format!("needle-{i:03} {}\n", "x".repeat(150)))
        .collect();
    std::fs::write(dir.path().join("note.md"), body).unwrap();

    let mut lines = std::collections::HashSet::new();
    let mut offset = 0;
    let mut pages = 0;
    loop {
        let page = search_page("needle", vault, false, offset).await.unwrap();
        pages += 1;
        let stdout = page["stdout"].as_str().unwrap();
        assert!(stdout.len() <= 32_768, "{}", stdout.len());
        for line in stdout.lines() {
            assert!(lines.insert(line.to_string()));
        }
        let Some(next) = page["next_offset"].as_str() else {
            break;
        };
        offset = next.parse().unwrap();
    }
    assert!(pages > 1);
    assert_eq!(lines.len(), 400);
}

#[tokio::test]
async fn search_rg_sets_ok_and_match_count_on_complete_success() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.md"), "alpha one\nalpha two\n").unwrap();
    let root = dir.path().to_str().unwrap();

    let hit = search_rg("alpha", root).await.unwrap();
    assert_eq!(hit["ok"], json!(true));
    assert_eq!(hit["match_count"], json!(1));

    let miss = search_rg("no-such-token-xyz", root).await.unwrap();
    assert_eq!(miss["ok"], json!(true));
    assert_eq!(miss["match_count"], json!(0));
}

#[test]
fn cli_failure_messages_are_not_reported_as_success() {
    let not_found =
        json!({"exit_code":0,"stdout":"Vault not found.\n","stderr":"","truncated":false});
    assert!(matches!(
        cli_failure(&not_found),
        Some(ObsidianError::NoteIo {
            code: "VAULT_NOT_FOUND",
            ..
        })
    ));
    let invalid_query = json!({"exit_code":0,"stdout":"Error: Invalid search query.\n","stderr":"","truncated":false});
    assert!(matches!(
        cli_failure(&invalid_query),
        Some(ObsidianError::Invalid(message)) if message.starts_with("INVALID_ARGUMENT: ") && message.contains("Invalid search query.")
    ));
    for success in [
        json!({"exit_code":0,"stdout":"note.md:1:needle\n","stderr":"","truncated":false}),
        json!({"exit_code":0,"stdout":"No matches found.\n","stderr":"","truncated":false}),
        json!({"exit_code":1,"stdout":"","stderr":"failed","truncated":false}),
    ] {
        assert!(cli_failure(&success).is_none(), "{success}");
    }
}

#[test]
fn cli_timeout_names_running_app_and_rg_fallback() {
    let error = timeout_error(OBSIDIAN_CLI, Duration::from_secs(45));
    assert!(
        matches!(&error, ObsidianError::NoteIo { code, .. } if *code == "TIMEOUT"),
        "{error}"
    );
    let message = error.to_string();
    assert!(message.contains("45s"), "{message}");
    assert!(
        message.contains("interactive Obsidian GUI app"),
        "{message}"
    );
    assert!(message.contains("already-running"), "{message}");
    assert!(message.contains("notes.search_rg"), "{message}");
    let generic = timeout_error("curl", Duration::from_secs(60));
    assert_eq!(generic.to_string(), "TIMEOUT: curl timed out after 60s");
}

#[tokio::test]
async fn cli_missing_folder_is_rejected_before_running_a_program() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("notes")).unwrap();
    std::fs::write(root.join("notes/a.md"), "needle").unwrap();
    assert!(check_cli_folder(root, "notes").is_ok());
    for (path, code) in [
        ("zzqq-nofolder", "INVALID_PATH"),
        ("notes/a.md", "INVALID_PATH"),
        ("../outside", "INVALID_PATH"),
    ] {
        let error = check_cli_folder(root, path).unwrap_err();
        assert!(
            matches!(&error, ObsidianError::NoteIo { code: found, .. } if *found == code),
            "{path}: {error}"
        );
    }
    let error = search_cli(
        "needle",
        Some("Docs"),
        Some("zzqq-nofolder"),
        None,
        None,
        Some(root),
    )
    .await
    .unwrap_err();
    assert!(matches!(
        error,
        ObsidianError::NoteIo {
            code: "INVALID_PATH",
            ..
        }
    ));
}
