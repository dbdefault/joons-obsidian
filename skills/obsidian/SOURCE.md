# Official Obsidian skills bundled in JOONS Obsidian

Source: https://github.com/obsidianmd/obsidian-skills
Source commit: 43d0e1faa2c671b07264cfd5e2406d6f5745eba5
License: MIT (see LICENSE-obsidian-skills in this folder)
Bundled: 2026-12-19

The seven official skills are copied unchanged under this folder:

- obsidian-markdown
- obsidian-bases
- json-canvas
- obsidian-cli
- obsidian-headless
- defuddle
- knap

JOONS exposes them through the read-only `notes.guide` tool so any
AI connected to JOONS 3.0 can read the official instructions on
demand (short tool description first, full guide second) instead
of JOONS re-implementing the formats in custom code.

## How each skill maps to existing JOONS tools (duplicate check)

| Skill | Existing JOONS execution | What the guide adds |
| --- | --- | --- |
| obsidian-markdown | notes.write, notes.standardize, wiki.write | Official syntax for wikilinks, embeds, callouts, properties |
| obsidian-bases | notes.write / files.write for .base files | Official .base YAML schema, filters, formulas, views |
| json-canvas | notes.write / files.write for .canvas files | Official JSON Canvas node/edge schema |
| obsidian-cli | notes.search_cli, exec.run for other CLI commands | Full official CLI command set; app must be running |
| obsidian-headless | Syncthing is the JOONS vault sync choice | Official Sync/Publish CLI; needs paid subscription, not enabled by JOONS |
| defuddle | fetch.trafilatura, fetch.jina, fetch.firecrawl, fetch.crawl4ai in joons-search | Defuddle CLI option; JOONS search extraction already covers this job |
| knap | exec.run if knap is installed | Template rendering instructions; no JOONS tool duplicates it |

No new execution code is added for these skills. The AI reads the
guide, then uses the existing JOONS tools. Update procedure: copy
the upstream skills folder again, update the source commit above,
run the module tests, and redeploy.
