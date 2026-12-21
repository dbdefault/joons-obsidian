# JOONS Obsidian 261220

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

## Vault tools

| Tool | Notes |
| --- | --- |
| `notes.guide` | Official Obsidian skill guides (7 skills) |
| `notes.read` | Read one note, capped at 1 MiB |
| `notes.write` | Create or append only, no overwrite. Approval required |
| `notes.list` | List Markdown notes under a vault folder |
| `notes.links` | Wikilink targets and broken ones |
| `wiki.sources` | Source notes for wiki digest, with titles |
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
