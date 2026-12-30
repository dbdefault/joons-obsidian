# JOONS Obsidian 261220

## Why this deployment is private (2026-12-21)

The public module remains the reusable upstream. This independent repository
starts at `a2aa4e8` and owns the JOONS 3.0 recording policy. Official Obsidian
syntax is distinct from our required properties, source review, manual digest
rules and canonical-vault workflow. Publishing those changes upstream would
expose internal operating procedures and impose them on unrelated users.
The write receipt checks bytes, not factual accuracy or link validity. Reopen
the same note and review it before reporting completion. Keep actual notes,
credentials and vault configuration out of Git. Review upstream changes here,
test against a disposable vault, and deploy only a verified private revision.
Retain the previous package for rollback; never roll back users' notes.

Maintainers: start with the [maintenance and repair manual](MAINTENANCE.md).
It maps every tool to its implementation, contracts, safety boundaries,
diagnostics, and verification steps for an independent checkout.

JOONS 3.0 Obsidian vault module. Four pure connection paths are
exposed as separate tools and never merged; the AI picks one.
No resident index is built here and no paid service is used.
Vault sync is Syncthing (free); installing it is out of scope
for this module.

## Connection paths

| Tool | Pure program | Notes |
| --- | --- | --- |
| `notes.search_omnisearch` | Omnisearch plugin HTTP API | Default `http://127.0.0.1:51361`, override `JOONS_OMNISEARCH_URL` |
| `notes.search_cli` | Official Obsidian CLI (`Obsidian.com` on Windows, `obsidian` elsewhere) | Requires the Obsidian app running |
| `notes.search_rest` | Local REST API plugin | Default `https://127.0.0.1:27124`, override `JOONS_OBSIDIAN_REST_URL`; key in `JOONS_OBSIDIAN_REST_KEY` |
| `notes.search_rg` | ripgrep (`rg`) | Explicit fallback when the app is not running; result says so |

The Local REST API plugin also provides the Obsidian MCP mode;
register that plugin's MCP endpoint directly in MCP clients that
want it. This module calls the same plugin over HTTP so the
search paths stay comparable and transparent.

A missing program or a stopped Obsidian app/plugin is an
explicit error naming what is missing, never a silent substitute.

## Official Obsidian skills (notes.guide)

The seven official skills from
[obsidianmd/obsidian-skills](https://github.com/obsidianmd/obsidian-skills)
(MIT) are bundled unchanged under `skills/obsidian/` and exposed
through the read-only `notes.guide` tool: no topic returns the
index, `topic=markdown|bases|canvas|cli|headless|defuddle|knap`
returns that skill. Short description first, full guide second,
so any AI on JOONS 3.0 reads the official instructions instead of
JOONS re-implementing Obsidian formats in custom code. The
duplicate check against existing JOONS tools is in
`skills/obsidian/SOURCE.md`; no new execution code is added.

## Before using external programs

Run `joons-obsidian programs` or call `notes.programs` with `{}`. When the
gateway offers `target_pc`, select the intended PC and check `executed_on`
before relying on the result. The module checks fixed executable names in
its own environment without returning paths or starting programs. Check
`tools` for the status of each operation. A `found` entry is a lookup
result only. Vault names, paths and credentials are not required. A missing
`rg` affects `notes.list`, `notes.search_rg`, `notes.links` and
`wiki.sources`. A detected client does not confirm plugin or app readiness.

## Vault tools

Each MCP tool checks its listed string arguments before accessing the vault.
Omit unused optional fields. A misspelled folder or path is an error.
When appending to a note, use the same PC, vault and relative path for
each step.

1. Read the note. A complete `notes.read` returns a raw-byte `sha256`
   and a `version_token`. A truncated preview has neither. For a large
   file, use the verified receipt from a create or guarded append, or
   `files.read` in info mode with the authorized absolute path.
2. Send the exact token as `expected_version` in an approved
   `notes.write` with `mode=append`. Create remains exclusive and
   does not accept a version. Check `written_bytes_verified` before
   using the new token. Reopen the note to verify the content.
3. On `VERSION_MISMATCH`, the guard refused the write. Review changes
   before choosing a new version. If the call timed out, verification
   failed or the result is `WRITE_OUTCOME_UNKNOWN`, check the saved
   note before deciding whether any content is still missing.

The token covers all original bytes, including line endings and any
non-UTF-8 bytes. It is a precondition on content. It grants no access.
A note that returns to exactly its old bytes also returns to the old
token. Appends without a precondition are supported for older clients.
They lack duplicate protection and do not return a new version.

On Windows, a second caller checking a stale version can briefly lock
the file during verification. A guarded append retries only the read
after a lock conflict, up to six times with 126 ms of scheduled waits
in total. A continuing lock, changed content or any other read failure
leaves the write unverified and the response omits the next token.

| Tool | Notes |
| --- | --- |
| `notes.programs` | Check external program names on the selected host without starting them. |
| `notes.guide` | Official Obsidian skill guides (7 skills) |
| `notes.vaults` | List the host's registered filesystem names, without root paths |
| `notes.read` | Read one note, capped at 1 MiB |
| `notes.write` | Exclusive create with parents or append to an existing note, optionally with `expected_version`. Approval required |
| `notes.list` | List Markdown notes under a vault folder |
| `notes.links` | Wikilink targets and broken ones. Repeated attachment paths share a lookup within each scan. Returns `broken_count` and a page of `broken_targets` (default 200, max 500) with `truncated` and `next_offset`. Rerun after changes. Check ordinary Markdown links (relative or external) separately. |
| `wiki.sources` | Source notes for wiki digest, with titles. At most 500 sources per page. |
| `wiki.write` | Create a wiki page, Obsidian-standard frontmatter. Approval required |
| `notes.standardize` | Standardized copy (`<name>.standard.md`), original preserved. Approval required |

Markdown follows the Obsidian pure standard: YAML frontmatter,
`[[wikilinks]]`, `#tags`. Wiki digest is implemented in Rust in
this module, following the Obsidian standard way.

## Searching linked vaults

Enable the official CLI and put its folder on PATH for the account running
the module. On Windows the console launcher returns search results to stdout;
the desktop executable can exit successfully with no search output.
Pass the registered vault name to `notes.search_cli`, not its folder path.

For file search, `notes.search_rg` accepts a folder path. By default ripgrep
skips nested directory links. For a trusted wiki assembled from junctions,
use `{"vault":"C:/Example/wiki","pattern":"example","links":"follow"}`.
Before `--follow`, the host checks the entire tree for cycles, unresolved
links and targets outside the canonical vault. To allow external folders,
set `JOONS_OBSIDIAN_LINK_ROOTS` to absolute trusted directories separated by
`;` on Windows or `:` on Linux. Keep the tree stable during search; this
preflight is not a sandbox against concurrent edits. Omit `links` normally.
No additional index or background process is needed.

The CLI and plugin tools are optional, not a promise of host availability.
Use `notes.search_rg` directly on hosts without a configured plugin or CLI.
Local REST accepts only HTTP(S) origins on `127.0.0.1`, `localhost` or
`[::1]`, with an optional port. Paths, credentials and remote hosts are
rejected. The self-signed plugin certificate is not verified on loopback.

## Run

```text
joons-obsidian serve                       # MCP over stdio
joons-obsidian search-omnisearch <query>
joons-obsidian search-cli <query> [--vault <name>]
joons-obsidian search-rest <query>
joons-obsidian search-rg <pattern> <vault-folder>
joons-obsidian read <vault-folder> <path>
joons-obsidian list <vault-folder>
joons-obsidian links <vault-folder>
joons-obsidian guide [markdown|bases|canvas|cli|headless|defuddle|knap]
```

## Develop

Rust edition 2024, MIT, English documentation. See
[STANDARD.md](STANDARD.md) and [AGENTS.md](AGENTS.md).

```text
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
python3 tests/contracts.py
```

## Mixed tool contracts

State-changing tools are declared `metadata_only` in `module.json` with their
exact `input_schema`; live annotations set readOnlyHint false and
destructiveHint true, and probes never invoke them. Read-only tools answer
`JOONS_CONTRACT_PROBE=1` with an isolated probe response and execute no live
program. Run `joons-developer check --server target/release/joons-obsidian --contract obsidian.contract.json --module module.json` (append `.exe` on Windows).

### Finding a registered name

Use `notes.vaults` with `{}` on the intended PC before a filesystem call, or
after `VAULT_NOT_FOUND`. Through Gateway, set `target_pc` and carry the
returned `executed_on` forward. For example, if the result lists `Docs`,
call `notes.read` with `{"vault":"Docs","path":"README.md"}` on that same PC.
For more than 50 names, pass `next_offset` back as a string in `offset`.
Restart from the first page if the registrations change.

The list exposes registered names to readers of this tool. Use non-sensitive
names. Paths and contents are omitted. The tool never scans storage, opens
the app or checks access. An empty result means this process has no usable
registrations. A listed folder can still be missing or inaccessible. The
desktop CLI and plugin contexts are separate. For `wiki.write` always
supply the dedicated absolute wiki vault.

An operator can set `JOONS_OBSIDIAN_DEFAULT_VAULT` to an existing absolute
source folder in a single host's module environment. With this setting the
local MCP server accepts an omitted `vault` for `notes.read`, `notes.list`,
`notes.links`, `notes.search_rg`, `notes.write`, `notes.standardize` and
`wiki.sources`. An explicit value always goes through normal validation.
The omitted-vault default is whatever absolute folder that host configured.
A gateway may inject a parent workspace path; that folder is not necessarily
one of the names from `notes.vaults`. `notes.list`, `notes.links`,
`notes.search_rg` and `wiki.sources` report the vault actually used.
Callers that need one registered vault should pass that name explicitly.
An invalid or missing source must be corrected on that host. Neither the
catalog nor `notes.vaults` publishes the configured path.

Use one default at a time. On an older gateway that adds its host default
to every request, move that value to the local module environment and
remove the host's `default_vault` in the same configuration update. Keep
the separate inbox setting. Verify an ordinary read, a guide call, and
rejection of a wiki request with no destination using a temporary vault.
The module cannot distinguish a gateway-injected absolute path from one
the caller supplied. Always select the intended host and give
`wiki.write` its own explicit destination.

For MCP filesystem notes tools and `wiki.sources`, use a registered name or
the exact absolute root of a registered vault or `JOONS_OBSIDIAN_DEFAULT_VAULT`.
Use the configured spelling and a relative note path. Subdirectories and
`JOONS_OBSIDIAN_LINK_ROOTS` do not independently qualify as vaults.
Register exact, case-sensitive names per host in the module environment, e.g.
`JOONS_OBSIDIAN_VAULTS='{"repo":"/data/repo"}'`. Both `repo` and `./repo`
use that entry. Other relative vaults never fall back to the server working
directory. The standalone CLI uses local filesystem paths. `notes.search_cli`
keeps the app's own name resolution. Registration is not an access grant.
From `notes.search_rg` reuse `executed_on` from Gateway as `target_pc`,
`vault` and each `matches[].relative_path` as `path`. Reopen after writing.
If `VAULT_NOT_FOUND`, check the PC and registration. Never create the vault
as a side effect. Use approved `create` for a missing note or parent only.
For `INVALID_PATH`, check whether a file occupies a parent component
such as `folder.md` in `folder.md/sub/note.md`. Choose the intended
directory before retrying. Stop on `PERMISSION_DENIED`.

For classified MCP failures, read `error.data.error_code`. A missing
`rg` helper is reported as `EXECUTABLE_NOT_FOUND` on the selected PC.
`VAULT_NOT_FOUND` identifies the vault lookup. A missing note or directory
can yield `FILE_NOT_FOUND` or `PARENT_DIRECTORY_NOT_FOUND`. For
`WIKI_ROOT_REQUIRED` specify the dedicated absolute destination explicitly.
Other failures can lack an error code. Do not derive one from path text.

## Destination and search checks

After `notes.write`, `wiki.write` or `notes.standardize`, check
`written_bytes_verified`, `verify_state` and `verify_reason`. A successful
check compares the saved bytes for this operation and the observed file size.
Create verifies the whole generated file. Append verifies only the new range.
It does not certify earlier bytes or protect against later edits. Reopen and
inspect an unverified write before considering any retry. A separate
`notes.read` preview still stops at 1 MiB. Check `truncated` independently.

For wiki.write, supply the absolute, dedicated wiki vault. This operation rejects
repository aliases before resolving a source vault. Validate the returned
absolute_path against the intended destination and check written_bytes_verified.
An explicit absolute path is a caller choice. The module cannot infer which
directory your organization designates as a wiki.

For notes.search_rg on a stable vault, repeat the same query with the returned
next_offset string as offset. Stop when next_offset is absent. Restart after
edits. Sorted pages hold at most 32,768 bytes of raw ripgrep output and end
at complete match records, even if a filename contains a newline. Each page
rescans the tree. A single oversized record returns MATCH_TOO_LONG.

If decoding a returned page replaces invalid UTF-8 bytes in `stdout`,
`notes.search_rg` includes `encoding_lossy=true` and a warning. This is
independent of `truncated` and applies only to the current page. A literal
U+FFFD in valid UTF-8 does not trigger the warning. An unflagged result
says nothing about the original encoding of the rest of the file. Use
`notes.read` to check each matched note and verify its original encoding
before editing. Replacement characters can expand the displayed text.
Always reuse the supplied cursor. Never derive an offset from the preview.

Use `matches[].relative_path` or `wiki.sources` entries' `path` unchanged
with the same vault and host. Linux filenames can contain literal backslashes.
Both tools use unsigned decimal strings as cursors. Only reuse a cursor with
the tool that produced it. Restart the listing if a wiki cursor is past the
last remaining source.

### Restricting a search

Pass `folder` as a vault-relative existing directory to `notes.search_rg`, for
example `{"vault":"example","folder":"sales/2027","pattern":"budget"}`.
Keep the same folder and pattern on every page. Result paths remain relative
to the original vault. Omitting the folder searches the whole vault.
