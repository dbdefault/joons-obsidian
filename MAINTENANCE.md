# Maintainer and repair manual

This manual is for a maintainer with only this checkout. It describes the
current implementation, not guarantees that external programs or a user's
vault are available. Start with the safety section; then locate the symptom
in the repair guide. The executable does not need the rest of JOONS to serve
its own tools. Do not assume that other tools mentioned in bundled guides
exist in this repository.

## Repair entry point

1. Establish scope and authorization. Do not connect to a real vault or
   execute write tools just to diagnose a problem. Capture the command or MCP
   tool, arguments with sensitive values removed, error, executable version,
   operating system and the checkout commit.
2. Identify the layer: CLI dispatch in [`src/main.rs`](src/main.rs), MCP
   schemas and dispatch in [`src/mcp.rs`](src/mcp.rs), operations and process
   wrappers in [`src/tools.rs`](src/tools.rs), or embedded guide lookup in
   [`src/guide.rs`](src/guide.rs). Compare the observed error with the exact
   branch, then reproduce using an isolated synthetic fixture.
3. State a root-cause hypothesis before changing code. Add a focused failing
   test, fix the cause, and rerun the reproduction and relevant checks.
   Review manifest, contract, annotations, safety and backward compatibility.
   If three fixes fail, stop and reconsider the design, as
   [`AGENTS.md`](AGENTS.md) directs.
4. Report precisely what was checked, on which commit and platform, and what
   was not checked. A contract probe, a build, and a live integration test
   establish different facts. Do not claim one proves another.

## GitHub-only repair handoff

When only GitHub access is available, do source review and prepare a change;
do not represent it as a tested or activated repair.

1. In the repository, search for the failing MCP tool name in `src/mcp.rs`
   `TOOLS` and `call_tool`, then follow its function into `src/tools.rs` or
   `src/guide.rs`. For CLI-only symptoms start at `src/main.rs`. Compare the
   relevant `module.json` and `obsidian.contract.json` entries and existing
   unit tests before identifying the cause.
2. With authorization, edit on a new branch or fork, never directly on the
   default branch. Add a focused regression test and any needed contract or
   documentation changes. Open a pull request against the intended base;
   inspect its complete Files changed diff for scope, safety, schema and
   unintended changes. A proposed PR is not approval to merge or deploy.
3. Inspect the PR's available checks and their actual results; do not assume
   CI exists or that a missing check passed. Run the local release CLI
   contracts with `python3 tests/contracts.py`. Record the exact
   head commit and identify checks that need a native environment.
4. Hand that commit and the reproduction to a maintainer with authorized
   Windows or Linux access. Ask them to run the applicable checks in the
   testing section and exercise the affected tool with a fresh synthetic
   fixture, never a real vault or secret. A probe is not a live integration
   test. Report platform, commands, results and gaps before requesting any
   separately authorized activation; the native owner verifies the built
   artifact and a safe call.
5. If the change is wrong, prepare a reviewed Git revert of the identified
   commit or PR; obtain authorization before merging it. A source revert does
   not restore an activated binary or undo vault writes. Hand deployment
   rollback to the authorized operator, who must restore and verify the
   previously known-good artifact as described below.

## Repository map and architecture

* [`Cargo.toml`](Cargo.toml) and `Cargo.lock`: Rust 2024 binary/library;
  `rmcp` is pinned to `=3.16.0`. The package is not published to crates.io.
* [`src/main.rs`](src/main.rs): Clap subcommands, JSON output, stderr
  diagnostics and stdio server startup. [`src/lib.rs`](src/lib.rs) exports
  modules and product/revision constants.
* [`src/mcp.rs`](src/mcp.rs): `TOOLS`, `schema`, `annotations`,
  `ObsidianServer::list_tools`, `call_tool`, `map_err` and `serve_stdio`.
  MCP success uses structured results; argument and operation errors are
  mapped to MCP error data. The server advertises tools, not resources.
* [`src/tools.rs`](src/tools.rs): actual operations, `vault_join`,
  `run_program_stdin`, external process output and limits. HTTP uses `curl`,
  CLI search uses `obsidian`, and fallback/list/link/source discovery uses
  `rg`; subprocess arguments are passed directly, not through a shell.
* [`src/guide.rs`](src/guide.rs) embeds bundled files at compile time with
  `include_str!`. [`skills/obsidian/SOURCE.md`](skills/obsidian/SOURCE.md)
  records the upstream commit, license and mapping; updating files alone
  does not update an already built executable.
* [`module.json`](module.json) declares executable, `serve`, targets and
  tool metadata. [`schema/module.schema.json`](schema/module.schema.json)
  describes the manifest. [`obsidian.contract.json`](obsidian.contract.json)
  contains isolated read-only probes and metadata-only write schemas.
  These files are not a substitute for the live implementation.
* [`build.rs`](build.rs) embeds `JOONS_BUILD_COMMIT`: a valid 40-character
  hexadecimal `JOONS_BUILD_SHA`, otherwise Git HEAD, otherwise forty zeroes.
  The six-digit revision is not an immutable build identity; record the
  commit and artifact digest independently.

The four module search tools are independent: Omnisearch HTTP, official
Obsidian CLI, Local REST API HTTP, and explicitly selected ripgrep fallback.
The README also mentions the plugin's own MCP endpoint; that is an external
integration, not a fifth tool hosted by this server. No automatic fallback,
resident index, vault synchronization installation or paid service is
implemented here.

## Prerequisites and configuration

For development, use a Rust toolchain supporting edition 2024, Cargo, Git,
the locked dependencies and a platform supported by those dependencies.
The manifest targets Windows and Linux x86_64; that declaration is not proof
that a particular build was tested on both. Commands below assume an already
built `joons-obsidian` on PATH; on Windows its filename ends in `.exe`.

| Operation | Runtime dependency and configuration |
| --- | --- |
| Guide, read, write, wiki write, standardize | Local executable and accessible files; no Obsidian app needed. |
| Search CLI | `obsidian` on PATH, running Obsidian and configured CLI; optional `vault` is a vault **name**, not a folder. |
| Omnisearch | `curl` on PATH, running app and Omnisearch HTTP API. `JOONS_OMNISEARCH_URL` defaults to `http://127.0.0.1:51361`. |
| Local REST | `curl`, running app and Local REST API plugin. `JOONS_OBSIDIAN_REST_URL` defaults to `https://127.0.0.1:27124`; `JOONS_OBSIDIAN_REST_KEY` must be set in the server process environment. |
| Fallback search, list, links, wiki sources | `rg` on PATH and an accessible vault folder; no running app needed. |

Set configuration through the host's secret mechanism, not a checked-in
file, command history, log, screenshot or support transcript. The REST key
is passed to curl as a bearer header in stdin configuration, not argv.
REST restricts `curl -k` to loopback HTTP(S) origins (`127.0.0.1`, `localhost`,
`[::1]` with optional port). It skips curl startup configuration, bypasses
proxies and uses `--fail`. Trust the local listener: its certificate is not
verified. Omnisearch checks process status only, not HTTP error status.
Inspect the response, and do not print credentials while troubleshooting.

## Vault and approval safety

Use an isolated synthetic folder outside any synced or real vault. Obtain
explicit user approval before `notes.write`, `wiki.write`, or
`notes.standardize`, even for a fixture if the governing environment requires
it. The MCP server marks those tools destructive and not read-only, but
`call_tool` contains no interactive approval gate: the client/operator must
enforce approval. The `metadata_only` flag means contract checking must not
invoke these tools; it does not disable live invocation. Probe mode also
does **not** intercept write tools.

`vault_join` rejects rooted or drive-prefixed paths and any literal `..`.
It checks the nearest existing target or parent against the canonical vault.
External search roots do not grant note access. The caller still selects
the vault, and paths can change after validation. Use trusted, stable vaults;
this is not a sandbox.

Create, wiki creation and standardization open new destinations exclusively.
Append requires an existing file and parent directories, and
repeating append duplicates content. Exclusive creation does not roll back
a partial write. Do not rely on these operations as transactional
or on the presence of sync as a backup. Review destinations, coordinate
concurrent access, and preserve an independently verified backup when
needed. The server offers no delete or rollback tool.

## Host-specific program lookup

Run `joons-obsidian programs` under the service account, or call
`notes.programs` with `{}` on the intended target before relying on external
helpers. Prefer the MCP result if the launcher's environment differs from
your shell. Repeat after a change. Each call checks fixed helper names and
returns `platform`, `lookup_only: true` and the per-operation `tools` map.
It never spawns helpers, changes PATH, reads credentials or lists executable
paths. Contract probes return their usual fixture instead.

* `found` names the first candidate in `selected`. Linux checks execute
  access for the effective user. Windows checks for a file. Invalid images,
  missing runtime libraries and execution policies can still prevent use.
* `missing` lists `candidates` and `reason_code: EXECUTABLE_NOT_FOUND`.
  Have the operator check the installation and the service's PATH on the
  affected PC. Keep other hosts available.
* `unusable` marks a `blocked` candidate, such as a directory or an
  inaccessible file. Check the installation and permissions before retrying.

One `rg` check covers listing, ripgrep search, link checks and wiki
source discovery. The CLI and curl entries do not check application
startup, plugin configuration, login, API access or any vault paths.

## MCP tool reference

Every listed argument is a string. `?` denotes optional; all others are
needed by normal dispatch. Schemas set `additionalProperties: false`.
Use the advertised required arguments even for isolated probes. The configured
source default can supply a vault on supported operations. The wiki write
target is always explicit. See `TOOLS` and `validate_arguments` in
[`src/mcp.rs`](src/mcp.rs).

External-process results may include `program`, `exit_code`, `stdout`,
`stderr` and `truncated` (abbreviated `P` below). Check MCP `isError` and
the tool-specific exit rules. A ripgrep search with exit 1 has no matches.
Other nonzero search exits and unsuccessful CLI and listing calls are errors.
The subprocess timeout is 60 seconds. curl has a 30-second limit.

| Tool and arguments | Live result and important behavior |
| --- | --- |
| `notes.programs` | Check external program names on the selected host without starting them. |
| `notes.vaults` `offset?` | Host-local MCP registry only. Returns names sorted by key, total, string offset, truncated, nullable next_offset and access_checked=false. Shows up to 50 names per page. No filesystem probes. Valid names are nonblank, have no control characters, slashes, backslashes or colons, and differ from `.` and `..`. Targets must be absolute and NUL-free. Invalid entries are excluded from lookup and listing. Invalid JSON or non-string mappings fail without echoing values. |
| `notes.guide` `topic?` | `{topic, skill, source, source_commit, license, content}`. Omitted topic returns index; canonical topics are `index`, `markdown`, `bases`, `canvas`, `cli`, `headless`, `defuddle`, `knap`, plus `vaults` which lists registered vault names on this host. Lookup is trimmed and case-insensitive and supports official-name aliases in `lookup`; unknown topic is an error. |
| `notes.search_omnisearch` `query`, `limit?` | `P` from `curl -sS --max-time 30` on `/search?q=<percent-encoded query>`. Empty query or invalid limit is `INVALID_ARGUMENT`. Unreachable plugin is `NOT_CONFIGURED`. JSON array hits are capped by limit (default 100, max 500) with `truncated`, `total` and `returned`. |
| `notes.search_cli` `query`, `vault?`, `path?`, `limit?`, `format?` | Requires the desktop CLI on that host. `format` is `text` or `json`; `limit` is 1-500 and defaults to 100. Invalid values are `INVALID_ARGUMENT` and never reach the CLI. Nonzero or missing exit status sets MCP isError and preserves the program result. |
| `notes.search_rest` `query`, `limit?` | `P` from POST `/search/simple/?query=<percent-encoded query>`; missing key is `NOT_CONFIGURED`. Empty query is `INVALID_ARGUMENT`. JSON hits are capped like Omnisearch. |
| `notes.search_rg` `pattern`, `vault`, `folder?`, `offset?`, `links?` | Omit folder for the whole vault. Otherwise supply a nonempty relative directory. Omit links unless explicitly following approved links with `follow`. Each page holds at most 32768 bytes of raw ripgrep output. Exit 1 means no matches. Use distinct `matches[].relative_path` with notes.read. Only continue on the same inputs with a returned next_offset. Clipped stderr alone may set truncated without a cursor. |
| `notes.read` `vault`, `path` | Returns vault, path, original size_bytes, truncated, encoding_lossy and content. Reads one byte past 1 MiB to detect clipping. A split UTF-8 character is omitted. If invalid bytes are replaced, encoding_lossy is true and warning explains the risk. Verify the original encoding before rewriting. |
| `notes.write` `vault`, `path`, `content`, `mode`, `expected_version?` | Requires approval. Use create or append. Check written_bytes_verified, verify_state and verify_reason after completion. For create and plain append, verify the written range with size checks in blocks of at most 64 KiB. A versioned append checks the entire file again after unlocking. The 1 MiB preview cap applies only to reads. Reread errors, byte mismatches or size changes leave a completed write unverified. Inspect the file before any retry. |
| `notes.list` `vault`, `path?` | Omitted or empty path lists the vault root. Result includes the vault actually listed. stdout is capped at 200000 characters. Normal ripgrep ignore and hidden filters apply. An empty listing with exit 1 and no diagnostic becomes exit 0. Other nonzero or missing exit codes set MCP isError. |
| `notes.links` `vault`, `limit?`, `offset?` | Returns link_targets, broken_count and a page of broken_targets (default 200, max 500) with truncated and next_offset. Checks wikilinks outside code, including vault paths and explicit relative targets. Excludes ordinary Markdown links. A clean report does not verify external URLs. |
| `wiki.sources` `vault`, `path`, `offset?` | Empty path selects the root. Lists up to 500 sorted source notes per page, excluding .standard.md copies. Inspect total and truncated. Use only this tool’s next_offset on the same host, vault and folder. Stop at null and restart after file list changes. Invalid or past-the-end offsets return INVALID_ARGUMENT with the allowed range. |
| `wiki.write` `vault`, `path`, `content` | Approval required. Calls create-mode write, returning its `{vault, path, mode, size_bytes}`. If content does not start with `---`, prepends title from file stem, `wiki` tag and draft status; existing prefix is accepted without validating YAML. |
| `notes.standardize` `vault`, `path` | Approval required. Returns `{vault, source, standardized, original_preserved, size_bytes}` plus the write verification fields. It writes sibling `<name>.standard.md`, refuses an existing destination and leaves source unchanged in normal execution. Adds draft frontmatter if text does not start with `---`; `convert_md_links` performs a simple textual conversion of eligible `.md` links, not a complete Markdown parser. Review the copy. |

The file and search results can contain private note content. Avoid copying
them into public issues, logs, or external services; redact paths and content.
The `links` and `wiki.sources` summaries can silently underreport when `rg`
fails or output is capped, so an empty result is not proof of completeness.

## CLI and MCP examples

CLI success prints pretty JSON to stdout; errors print `error: ...` to stderr
and return failure. A successful wrapper result may still contain nonzero
`exit_code`. `serve` reserves stdout for MCP transport; tracing is on stderr,
controlled by `RUST_LOG` and defaulting to `warn`. Do not mix other stdout
output into the transport.

```text
joons-obsidian guide markdown
joons-obsidian search-omnisearch "synthetic query"
joons-obsidian search-cli "synthetic query" --vault "Fixture"
joons-obsidian search-rest "synthetic query"
joons-obsidian search-rg "alpha" /absolute/path/to/isolated-fixture
joons-obsidian read /absolute/path/to/isolated-fixture alpha.md
joons-obsidian list /absolute/path/to/isolated-fixture
joons-obsidian links /absolute/path/to/isolated-fixture
joons-obsidian serve
```

The HTTP and CLI searches above require the corresponding live integration;
do not run them against a real vault without authorization. CLI has no write,
wiki-sources, or standardize subcommand. MCP clients launch the executable
with argument `serve`, perform the MCP initialization handshake and use
`tools/list` and `tools/call`. Example client configuration, replacing the
placeholder with an absolute executable path:

```json
{"mcpServers":{"joons-obsidian":{"command":"/absolute/path/to/joons-obsidian","args":["serve"]}}}
```

After initialization, a client can issue this JSON-RPC request; substitute
only a synthetic folder you control:

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"notes.read","arguments":{"vault":"/absolute/path/to/isolated-fixture","path":"alpha.md"}}}
```

The result is MCP structured content containing the `notes.read` object
described above. Check MCP isError and any structured diagnostics. For an isolated contract probe, launch the
server with `JOONS_CONTRACT_PROBE=1`; a read-only call returns
`{"ok":true,"probe":true,"tool":"notes.read","note":"isolated contract probe; no live program executed"}`
instead of accessing a file or external program. The probe runs before
argument validation and does not establish live functionality. Never use
probe mode as protection against an actual write call.

## Verify conditional note writes

Use a temporary local vault. Read the entire note with `notes.read`.
Pass its `version_token` as `expected_version` to `notes.write` in
append mode. Compare the resulting bytes and token independently, then
replay the same request. Confirm `VERSION_MISMATCH` and unchanged bytes.
Also check a concurrent write through Files with the same content token.

`src/tools/versions.rs` streams 64 KiB blocks from the append handle
under the same nonblocking lock protocol as Files. It checks the current
content before mutation and reopens the path after releasing the lock.
Lock contention may fail before the version check. Inspect the note
before retrying. Locks coordinate cooperating writers on the same
filesystem. They cannot serialize unrelated editors, path replacements,
sync replicas or storage that does not honor these locks.

## Isolated fixture recipe

The following is an example for a future authorized maintainer, not evidence
that these commands were run. In a temporary workspace you own, create a
new empty folder not inside a vault, repository or sync tree. Use the folder
as `VAULT`; never replace it with an actual vault. The following POSIX shell
example creates only synthetic data and performs read-only module calls:

```sh
VAULT="$(mktemp -d)"
printf '%s\n' '---' 'title: Alpha' '---' 'hello [[Beta]]' > "$VAULT/alpha.md"
printf '%s\n' '# Beta' > "$VAULT/Beta.md"
joons-obsidian read "$VAULT" alpha.md
joons-obsidian list "$VAULT"
joons-obsidian links "$VAULT"
joons-obsidian search-rg hello "$VAULT"
```

Expect read content and size, a list containing both Markdown paths, no broken
`Beta` target, and a ripgrep match, subject to available `rg` and its
configuration. Check returned statuses; the examples are not asserted test
results. Retain or remove the fixture only under the user's applicable
cleanup rules. To exercise write behavior, request approval first and use a
separate fresh synthetic destination; never use a real vault as a fixture.

## Troubleshooting and fixes

* `pure program '...' is not installed or not on PATH`: identify which
  wrapper needs it, install or expose the intended executable with approval,
  and restart the server so it inherits the corrected environment. Do not
  silently substitute a different search backend.
* `JOONS_OBSIDIAN_REST_KEY is not set; Local REST API key required`: configure
  the key securely in the server's environment and restart it. Empty keys
  are rejected; never print credentials to check.
* HTTP failure or empty/unexpected response: check app/plugin state, endpoint,
  curl exit code and sanitized body separately. REST uses `--fail` but
  Omnisearch does not. Reproduce with a
  controlled synthetic service before changing code.
* CLI search returns a structured result but no hits: inspect `exit_code`
  and stderr, app state, CLI availability and vault **name**. Server success
  alone does not mean Obsidian accepted the search.
* `notes.read` file errors include `error.data.error_code` on direct MCP calls:
  `NOT_FOUND`, `PERMISSION_DENIED`, `TIMEOUT` or `IO_ERROR`. Empty files
  succeed with `content: ""`. Do not infer absence from missing result fields.
* `path must stay inside the vault` or `path does not exist`:
  check the supplied relative path and fixture root; `..` anywhere is
  rejected. Do not bypass validation using absolute paths or symlinks.
* `already exists`: select a new synthetic destination or explicitly review
  the existing output; do not delete or overwrite a user's data as a repair.
  For a new note use approved create, not append. Read back before retrying.
* Missing links/sources: verify `rg` availability, exit status with a
  controlled reproduction, ignore rules, 200,000-character output cap and
  500-source limit. These tools do not implement full Obsidian resolution.
* MCP discovery or schema mismatch: compare `TOOLS`, `module.json`,
  `obsidian.contract.json` and the actual `tools/list` response. Read-only
  required arrays are intentionally empty for probes; write schemas retain
  required fields. Verify the client's executable path and `serve` argument.
  Check stderr without exposing note content or secrets.
* A timeout is not proof that a child process stopped or that a write did
  not happen. Inspect the relevant state safely before any retry, especially
  append. Do not retry an external write until its outcome is known.
* Unknown guide topic: use the index or exact names in `guide::lookup`;
  rebuild after an authorized bundled-guide update.

## Tests, contracts and verification

Existing unit tests in `src/tools.rs` cover basic link conversion,
create/read/standardize and missing program; `src/guide.rs` checks the index,
topics and unknown-topic errors. They do not establish full path confinement,
concurrency safety, live plugins, HTTP status handling or cross-platform
behavior. Add targeted tests for a proposed fix with synthetic temporary
data; do not use a real vault or live credentials.

For a future authorized code change, the repository's documented checks are:

```text
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
joons-developer check --server target/release/joons-obsidian --contract obsidian.contract.json --module module.json
```

Use `.exe` for the Windows server path. The developer checker is an external
tool, not included in this checkout, and its availability and compatibility
must be verified separately. After building the release executable run
`python3 tests/contracts.py` for isolated CLI checks, including a simulated
console launcher on Windows. `STANDARD.md` references a legacy schema not
present here.

Probe contracts exercise synthetic responses for nine read-only tools and
metadata for three write tools; they do not execute the real search, vault
logic or writes. Separately validate live schemas, annotations and safe
calls in an authorized isolated environment. For actual integration claims,
check each applicable live dependency independently, on the target platform,
using synthetic data. Capture exit codes, versions, test coverage, timings,
commit and platform; report skipped or unavailable checks.

## Upgrade and rollback

1. Read [`AGENTS.md`](AGENTS.md) and [`STANDARD.md`](STANDARD.md). Work in
   an authorized isolated branch/worktree, record the starting commit and
   clean/dirty state, and preserve the existing deployed artifact and its
   verified digest. Never infer deployment or release approval from a manifest.
2. For a dependency or tool update, inspect release notes and actual source
   changes, maintain the lockfile, and review behavior, security and license.
   For bundled skills, compare the upstream source at a known commit, retain
   attribution/license, update `SOURCE.md`, `SOURCE_COMMIT`, embedded paths
   and tests as appropriate. Rebuild is required for embedded content.
3. Keep `TOOLS`, dispatcher, manifest, contract, annotations and tests aligned.
   Review incompatible wire changes under a new schema version; do not
   silently change a tool's arguments or result semantics.
4. Run the authorized verification above, dependency and secret checks, and
   controlled MCP calls on each intended platform. Record commit, tree,
   toolchain, target and artifact hashes. Publishing, replacing binaries and
   touching a live vault require separate explicit authorization.
5. If an authorized rollout fails, stop further rollout; preserve evidence.
   Restore the previously verified binary/configuration through the
   deployment system's approved rollback procedure and verify its identity
   and a safe call. This repository supplies no automatic rollback command.
   Rolling back a binary does not undo vault writes: recovery of data requires
   a separately authorized, verified backup and conflict review.
