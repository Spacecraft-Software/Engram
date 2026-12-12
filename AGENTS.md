# Engram — agent context

Shared verbatim chat memory for multi-model LLM pipelines. SQLite+FTS5, one file, three transports.

## Vitals

```sh
cargo build --release                    # LTO, 1 codegen unit, panic=abort
cargo doc -p rmcp --open                 # verify rmcp 0.16 macro shape if build fails
```

`cargo test` covers the rules subsystem (unit tests in `rules.rs`/`store.rs`) and the memory surfaces (integration tests in `tests/cli.rs`). CI: `.github/workflows/ci.yml` (rustfmt, clippy, tests). Formatter config: `rustfmt.toml`.

## Architecture

`src/main.rs` → `Store` (`src/store.rs`) — single source of truth, synchronous `Arc<Mutex<Store>>`. Three surfaces dispatch to the same `Store` methods:

| Surface | Entrypoint | Notes |
|---|---|---|
| CLI | `engram remember/recall/search/context/save-chat/mcp/serve/schema/describe` | clap derive, stdin fallback for content |
| MCP | `engram mcp` | rmcp 0.16 stdio, `#[tool_router]`/`#[tool_handler]` macros |
| HTTP | `engram serve` | axum, `127.0.0.1:8420`, bearer token (`src/http_auth.rs`) |

## CLI quirks

- `remember` content: positional **or** stdin pipe. No content → error exit 2. `--dry-run` validates and shows what would be stored without writing.
- `recall`/`search` accept `--budget-tokens N`: results are packed to a token budget (estimator `chars-div-4` — ceil(Unicode chars / 4), min 1; no single tokenizer is correct across models). Recall packs newest-first (oldest drop) but output stays chronological; search packs in rank order. The envelope then carries `metadata.budget` (`requested_tokens`, `estimator`, `estimated_tokens`, `included`, `dropped`, `dropped_ids`, `channels`). Without the flag, output is byte-identical to before. Same `budget_tokens` argument exists on the MCP `recall`/`search` tools (result becomes `{"memories": [...], "budget": {...}}`) and the HTTP recall/search routes.
- `context [--scope S] [--query Q] [--budget-tokens N=3000] [--limit N=50]`: one-shot session-start block — active rules first (**always all included**, even over budget), then memories packed into the remainder. No query → newest-first selection; with `--query` → reciprocal rank fusion (k=60) of the recency and FTS channels. Presentation is chronological either way. Scope resolves via the rule-command cascade. Also `GET /v1/context` over HTTP; no MCP context tool yet (M3).
- Mode cascade: explicit `--format`/`--json` > `AI_AGENT`/`AGENT` set non-empty or `CI` truthy > non-TTY stdout → machine output (single-line JSON to stdout, structured error to stderr).
- `--format <json|jsonl|csv|yaml>` (global; `--json` is an alias for `--format json`). `jsonl`: first line `{"metadata":...,"data":null}`, then one line per record. `csv`: RFC 4180 rows on stdout, metadata as one JSON line on stderr. `yaml`: the same envelope as a YAML 1.2 block document, string values double-quoted (`src/output/yaml.rs`, hand-written: `serde_yaml` is archived and engram only writes YAML). `explore`/`-E`: interactive browser (`src/explore.rs`).
- `--accessible` (global): plain linear output per Standard §18. Also via `SPACECRAFT_A11Y=1`; the flag wins over `SPACECRAFT_A11Y=0`.
- `--fields a,b` (global, CLI Standard §3): keep only those keys in each record, in that order, in every format (CSV columns follow it). A record is an object in `data`, or in an array inside a `data` object (`context`'s `memories`/`rules`, `rule list`'s `rules`), whose own fields (`scope`, `budget`) stay; an **empty** array counts too (`is_container`), so an empty result keeps its shape instead of collapsing to `{}`; a plain `data` object is filtered itself. CSV headers come from the `--fields` list, not the first record. `metadata.fields` echoes the list. `src/output/fields.rs`; applied in `envelope_value`, which every emitter goes through. Measured 2026-11-02 with `id,content`: recall −17%, search −37%, context −20%. It replaced a planned `--compact` (drop null/empty fields), which saved 0% because `Memory` already skips `None` fields.
- `--no-track` (global): read-only auditing — do not update access counts on reads. CLI-only; MCP/HTTP reads always track (`access_count`/`last_accessed_at` are internal columns feeding `consolidate --report` decay; never serialized on `Memory`).
- `install [--harness H]... [--db-path P] [--list] [--dry-run] [--force] [--hooks]`: write `/engram-save-chat`, `/engram-ingest`, `/engram-context` into each detected harness's command directory. Start with `--list`. Only detected harnesses, only files carrying engram's banner, never a delete; idempotent (a second run reports `unchanged` and touches no mtimes). Of the seven known harnesses only Claude Code, Codex, and Opencode have a writable command surface; the rest are reported as having none. CLI-only — never an HTTP route, because it writes into `$HOME`. `--hooks` additionally merges an opt-in `SessionEnd` hook into the harness's settings (Claude Code only), taking a backup first, leaving other hooks alone, and refusing a settings file it cannot parse. That hook runs `ingest` and never `save-chat`.
- `ingest [--harness H] [--session id|latest|all] [--scope S] [--list] [--dry-run] [--include-thinking|--include-tools|--include-sidechains]`: capture the harness's own session transcript into a scope as `user`/`assistant` memories. Tool payloads and thinking are excluded by default (payloads are never stored even with `--include-tools` — only their size); everything dropped is counted in `filtered`. Readers exist for **Claude Code and Codex**; with both installed, engram refuses to guess and requires `--harness`. Idempotent: turn ids are uuid v5 over (harness, session, record), so a re-run inserts 0 and a live session inserts only its new tail. `--max-bytes` (64 MiB default) refuses an oversized transcript rather than reading it by surprise — 114 MB Codex rollouts exist. A harness with no reader exits 2 with a fallback hint and writes nothing to stdout. CLI-only.
- `save-chat [--scope S] [--file PATH] [--model NAME] [--dry-run]`: archive a scope's history as a complete Texinfo document. Default `chat/<timestamp>.texi`; relative paths resolve against the **project root**, not the cwd; auto-gitignores `chat/` (reported as the `gitignore` object: `path`, `entry`, `action` of `added`/`already-ignored`/`would-add`, and a `detail` sentence naming engram as the actor). `--model` falls back to `MODEL`/`LLM_MODEL`/`AI_AGENT`/`AGENT`. Rewrites whole — never appends — so re-running over an unchanged scope is byte-identical and reports `outcome: "unchanged"`. Rules are excluded and the read is untracked (archiving is not retrieval). `--scope` is optional and resolves via the usual cascade.
- `ENGRAM_DB` env var for db path (default: `engram.db`).
- `--no-color` respects `NO_COLOR` convention.
- `describe` subcommand prints JSON capability manifest (CLI Standard introspection).
- `schema` prints JSON Schema for engram's data types, as `{"Memory": ..., "Rule": ...}`.

## Storage

SQLite + FTS5, WAL journal mode, 5s busy timeout. The `memories_fts` virtual table is kept in sync via `AFTER INSERT`/`AFTER DELETE` triggers plus a **content-narrowed** `AFTER UPDATE OF content` trigger (M5 — access-tracking bumps and supersession updates must not churn the FTS index; SQLite has no `CREATE OR REPLACE TRIGGER`, so `install_fts_update_trigger` compares `sqlite_master.sql` against `MEMORIES_AU_DDL`, whitespace-collapsed, and drops+recreates it in one `IMMEDIATE` transaction **only on a mismatch**). **Opening an existing database must not write.** Any DDL takes the write lock and bumps the schema cookie; the old unconditional rewrite made every process, even an untracked `recall`, wait out the 5 s busy timeout behind any other writer and fail `database is locked`. `reopening_an_existing_database_takes_no_write_lock` holds `BEGIN IMMEDIATE` on a second connection and asserts the open succeeds and `PRAGMA schema_version` does not move; keep new migrations conditional for the same reason (`CREATE … IF NOT EXISTS` on an existing object is fine, a probe-then-`ALTER` is fine). FTS5 query sanitization in `sanitize_fts_query` wraps every token as escaped quoted phrase — free-text queries must not hit raw FTS5 syntax.

## Project-root resolution

`managed_file::find_git_root` walks up looking for a **working tree**, not for
the mere existence of `.git`. A directory must contain `.git/HEAD`; a `.git`
*file* (worktree or submodule pointer) also counts. Existence alone is not
enough: an empty `/tmp/.git` on the author's machine made `save-chat` resolve
its project root to `/tmp`, create `/tmp/chat/`, and add `chat/` to
`/tmp/.gitignore`. Any test that resolves a project root must plant its own
marker (`pinned_project` in `tests/cli.rs`) rather than depending on whether an
ancestor of the tempdir happens to look like a repository.

## Conventions (Spacecraft Software Standard)

- SPDX `SPDX-FileCopyrightText` + `SPDX-License-Identifier: GPL-3.0-or-later` on every `.rs` file.
- ISO 8601 UTC (`Z` suffix) for all timestamps via `jiff` — never local time.
- Structured errors to stderr (single-line JSON in machine mode).
- `Response<T>` envelope on every command/route.
- Role defaults to `"note"` on all surfaces.

## Rules

Durable policy, as opposed to memories (which record what happened). Stored as
`memories` rows with `role = "rule"` and a stable `rule_id`, unique per scope —
one write path, one FTS index, no parallel table.

```sh
engram rule add --id <kebab-id> [--scope S] [--agent A] [TEXT]   # stdin if TEXT omitted; upserts
engram rule list [--scope S] [--include-retired]
engram rule retire --id <kebab-id> [--scope S]                   # tombstone, not delete
engram rule purge --id <kebab-id> --yes [--dry-run]              # delete a RETIRED rule (CLI-only)
engram remember ... --supersedes <id>                            # close old validity window, record replacement
engram recall --scope S --as-of <ISO8601> | --include-superseded # time travel / full history
engram index [--scope S] [--dry-run]                             # backfill vectors (vector feature; local model only)
engram search Q --mode fts|hybrid                                # explicit retrieval mode (auto-hybrid when ready)
engram consolidate --extract [--scope S] [--dry-run]             # deterministic fact extraction (M4; CLI-only; no scope = ALL scopes)
engram consolidate --dedup [--yes]                               # near-duplicate groups (exact-normalized ∪ vector cosine>=0.92); --yes supersedes losers to the newest — never deletes (M5)
engram consolidate --report                                      # report-only: contradiction pairs (heuristic; resolve via --supersedes) + top-20 decay by age/un-accessedness (M5)
engram rule sync [--scope S] [--file PATH]... [--dry-run]
```

- **Scope cascade:** `--scope` → `ENGRAM_SCOPE` → git working-tree basename (for a **linked worktree**, the main repository's name — `scope_origin: "git-worktree"`; keyed on the gitdir's `commondir` file, which submodules lack, so a submodule keeps its own name; only the *name* moves, `root` stays the worktree so `rule sync` writes there) → cwd
  basename. Returned as `scope_origin` on every response. `rules::resolve_scope`
  resolves against the process's directory; `rules::resolve_scope_in` takes the
  directory as an argument, which is what `ingest --cwd` uses — reading another
  project's transcripts while filing them under the caller's scope was silent
  mis-filing, and the response said `git-root` while doing it. Under MCP this resolves
  against the *server process's* cwd — pass `scope` explicitly for a shared server.
- **`sync` is the delivery step.** `rule add` only writes SQLite; nothing reads
  SQLite. Rendering into `AGENTS.md`/`CLAUDE.md` is what makes a rule take effect.
  Both surfaces return a `next_step` saying so.
- **Sentinels:** `<!-- engram:rules:begin ... -->` / `<!-- engram:rules:end -->`.
  Only that region is rewritten; everything else in the file is preserved. Rule
  text containing `engram:rules:` is rejected at write time — it would break out
  of its own block.
- **Idempotent by construction:** the block carries no generation timestamp, so
  it is a pure function of the rules. Unchanged rules ⇒ `unchanged` ⇒ no write.
  Safe in a hook or commit gate; `--dry-run` makes it a read-only check.
- **Upsert, not append:** re-using a `rule_id` revises that rule. `created_at`
  survives; `updated_at` moves. Two competing copies of a rule would be worse
  than none.
- **Retire tombstones, never deletes.** A retired rule leaves `rule list` and the
  synced files but stays in the database, stays findable via `search`, and comes
  back from `--include-retired` flagged `retired: true`. Erasing the record of a
  policy that once applied would defeat the purpose of a memory store. Re-adding
  the same id reinstates it — the id is the rule's identity. Retiring twice is
  idempotent (`already-retired`); retiring an unknown id is an error (exit 3 /
  HTTP 404), not a silent success. **Retiring does not touch the markdown** —
  follow with `rule sync` or the files keep asserting the retired rule.
- MCP tools: `rule_add`, `rule_list`, `rule_retire`, `rule_sync`.
- HTTP: `POST /v1/rules`, `GET /v1/rules` (`?scope=`, `?include_retired=`),
  `DELETE /v1/rules/:rule_id` (retires; soft), `POST /v1/rules/sync`. As of
  0.2.0 **all** routes — rules and `/v1/memory*` alike — return real status
  codes (400/404/500); errors no longer arrive as `200` with an error body
  (breaking change — check the HTTP status, not just the body).
  `POST /v1/rules/sync` is the only route that writes outside the database;
  paths derive from the server's cwd, never from caller input, and the CLI's
  `--file` override is intentionally not exposed.

## Agent usage

- Call `rule_list` at session start to load the policy governing this project.
- Call `rule_add` + `rule_sync` when the user states a standing requirement —
  something that must hold in *future* sessions. One-off facts go to `remember`.
- Call `rule_retire` + `rule_sync` when the user withdraws one. Do not hand-edit
  the managed block to remove a rule; the next sync would restore it.
- Call `remember` after any decision, fact, or rationale — scope to project/task/run id.
- Call `recall` at session start for that scope — or `context` for rules + budget-packed memories in one call.
- Call `search` before asserting something was already decided.
- CLI, MCP, and HTTP hit the same `Store`; behavior is identical for
  remember/recall/search. Rules are on all three surfaces too.

## Building and running

**Build:**
```sh
cargo build --release    # LTO, 1 codegen unit, panic=abort per Standard §3
```

Verify the `rmcp` 0.16 macro shape (if build fails due to macro mismatch):
```sh
cargo doc -p rmcp --open
```

**Run (CLI):**
```sh
./target/release/engram remember --agent claude-code --scope my-task "Decided: X stays synchronous."
./target/release/engram recall --scope my-task
./target/release/engram search "synchronous"
```

**Run as MCP server** (wire into Claude Code / other clients):
```sh
./target/release/engram mcp --db ./engram.db
```

**Run as HTTP server** (`127.0.0.1:8420`, bearer token required):
```sh
./target/release/engram serve --db ./engram.db --addr 127.0.0.1:8420
T=$(cat ~/.local/state/engram/http-token)
curl -s -H "Authorization: Bearer $T" -H 'Content-Type: application/json' -XPOST localhost:8420/v1/memory -d '{"agent":"kimi","scope":"x","content":"..."}'
curl -s -H "Authorization: Bearer $T" "localhost:8420/v1/memory/recall?scope=x&limit=10"
```

**HTTP authentication** (`src/http_auth.rs`, 0.8.0). Loopback keeps out other machines, not other programs, and `POST /v1/rules/sync` rewrites `AGENTS.md`, so the token is on by default.
- **Token file:** `--token-file`, else `$XDG_STATE_HOME/engram/http-token` (absolute only), else `~/.local/state/engram/http-token`. Created on first start with `create_new`, file `0600`, directory `0700`; 64 hex chars from two v4 UUIDs (`getrandom`), so no new dependency. A file that group/others can read, or shorter than 32 chars, is refused with exit 2 **before** the socket is bound. Off Unix, `check_permissions` fails closed: engram cannot read a Windows ACL without the Win32 security API and is not built there, so it refuses rather than trusts (CodeRabbit on #32). `serve` prints the path, never the token.
- **Check:** one `from_fn_with_state` layer over the whole router, so a new route cannot skip it. Scheme case-insensitive; constant-time compare; failure is 401 with `WWW-Authenticate: Bearer realm="engram"` and the usual `{"error":{message,hint,timestamp}}` body. `/v1/health` stays open for supervisors.
- **`--no-auth`** restores the open server and is refused unless the bound address is loopback.
- **Tests:** route tests build `router(store, Auth::Disabled)` via `app()`; the bearer tests use `guarded()`. Any test that could reach `rules/sync` passes `dry_run`, so a broken check can never write a real `AGENTS.md`.

`cargo test` covers the rules subsystem (unit tests in `rules.rs`/`store.rs`) and the memory surfaces (integration tests in `tests/cli.rs`). CI runs rustfmt, clippy, and the test suite via `.github/workflows/ci.yml`.

## Command reference

**CLI:**
- `remember --agent <name> --scope <id> [--role <role>] [--dry-run] [<content>]` — store a message (or read from stdin); `--dry-run` validates and shows what would be stored without writing
- `recall --scope <id> [--limit <n>] [--budget-tokens <n>]` — fetch last N messages for a scope (default 50). With `--budget-tokens`, results are packed to the budget newest-first (the oldest drop), output stays chronological, and the envelope carries `metadata.budget`
- `search <query> [--scope <id>] [--limit <n>] [--budget-tokens <n>]` — full-text search (default limit 20). With `--budget-tokens`, results are packed in rank order and the envelope carries `metadata.budget`
- `context [--scope <id>] [--query <q>] [--budget-tokens <n>] [--limit <n>]` — assemble a budget-packed context block for session start: active rules first (**always all included**, even over budget — policy is never silently dropped), then memories selected newest-first, or by reciprocal-rank fusion of recency+FTS relevance+extracted-fact channels when `--query` is given; included memories are presented chronologically. Defaults: budget 3000, limit 50 per channel; scope resolves via the same cascade as the `rule` commands
- `rescope --from <scope> --to <scope> [--session <id> [--harness H] [--cwd DIR] [--max-bytes N]] [--dry-run] [--yes]` — move mis-filed memories. Whole scope: memories, rules and their facts (`facts.scope` follows by `memory_id`); `--session`: only that ingested session's turns, session found via `transcript::locate_session` (so a Claude Code session filed under another directory needs no `--cwd`), ids re-derived from the transcript via `transcript::turn_id` with every optional channel on (options change which turns exist, never an id) — there is no session column. One transaction over a TEMP selection table, so counts, conflict check and updates agree. Report-only without `--yes`; `--dry-run` wins. Errors, never empty successes: unknown source scope exit 3, same/blank scope exit 2, a `rule_id` in both scopes exit 5 with nothing moved. FTS and `memory_vectors` record no scope; supersession and access columns move with the row. CLI-only
- `consolidate [--extract] [--dedup [--yes]] [--report] [--scope <id>] [--dry-run]` — idle-time maintenance, three combinable phases (at least one required, else InvalidArgument exit 2): `--extract` (M4) runs the deterministic fact extractor and upserts into the facts index (`--dry-run` applies here only); `--dedup` (M5) finds near-duplicate groups of current non-rule memories per scope — normalized-exact text always, stored-vector cosine ≥ 0.92 when the hybrid gate passes, edges unioned — reporting winner (newest) + losers, and **only with `--yes`** supersedes each loser via `mark_superseded_by` (M2 semantics, no new row, never a delete; idempotent); `--report` (M5) is always report-only: contradiction pairs (word-set Jaccard ≥ 0.5 + negation marker on exactly one side — a heuristic; resolve via `remember --supersedes`, never auto-resolved) and the top-20 decay candidates (`staleness = age_days + 30/(1+access_count)`). Data shape is one optional section per phase: `{extract?, dedup?, report?}`. `--scope` omitted means **every** scope — no cascade, unlike the rule commands. CLI-only by design
- `save-chat [--scope <id>] [--file <path>] [--model <name>] [--dry-run]` — archive a scope's history as a complete Texinfo document. Paths resolve against the **project root** (`rules::resolve_scope`), not the process cwd, so the command targets the same file from any subdirectory; `--file` defaults to `chat/<timestamp>.texi`, and `chat/` is added to `.gitignore` when absent (reported as the `gitignore` object — `action` is `added`, `already-ignored` or `would-add` — not done silently). `--model` names the archiving model (falls back to `MODEL`/`LLM_MODEL`/`AI_AGENT`/`AGENT`, then `unknown-model`). **The document is a pure function of the scope**, exactly as the rules block is: an existing archive is rewritten *whole* (never appended to), re-running over an unchanged scope is byte-identical and reports `outcome: "unchanged"`, and the provenance header therefore carries the *last message's* timestamp rather than the export's wall clock. Rules are excluded (an archive is a transcript) and the read is untracked via `Store::export_history` (archiving is not retrieval — counting it would corrupt the M5 decay signal); superseded rows *are* included
- `ingest [--harness <name>] [--session <id|latest|all>] [--scope <id>] [--cwd <path>] [--include-thinking] [--include-tools] [--include-sidechains] [--max-bytes <n>] [--max-chars-per-turn <n>] [--list] [--dry-run]` — **capture a harness's own session transcript** into a scope as ordinary memories, with roles `user`/`assistant` (values the schema always declared and nothing ever wrote until now). This is what makes "verbatim chat memory" literally true; before it, `save-chat` could only export what an agent chose to `remember`. Harness resolution: `--harness` → environment marker (`CLAUDECODE` etc.) → the single installed harness with a reader — **two candidates is an error, never a guess**. Scope maps by cwd through the same `rules::resolve_scope` cascade. `--list` reports sessions *plus* the whole harness table, so "no sessions here" is distinguishable from "cannot read this harness". CLI-only
- `rule add --id <kebab-id> [--scope <id>] [--agent <name>] [<text>]` — record or revise a rule (stdin if text omitted)
- `rule list [--scope <id>] [--include-retired]` — rules in effect, ordered by id
- `rule retire --id <kebab-id> [--scope <id>]` — withdraw a rule (tombstone; re-adding reinstates)
- `rule purge --id <kebab-id> [--scope <id>] --yes [--dry-run]` — permanently delete a **retired** rule's row (the one true delete; CLI-only — destructive ops are not agent-invocable)
- `rule sync [--scope <id>] [--file <path>]... [--dry-run]` — render rules into `AGENTS.md`/`CLAUDE.md`
- `install [--harness <name>]... [--db-path <path>] [--list] [--dry-run] [--force]` — write engram's slash commands (`/engram-save-chat`, `/engram-ingest`, `/engram-context`) into each detected harness's own command directory. **Start with `--list`.** Only *detected* harnesses are written to (engram never `mkdir`s a home for software you don't have), only files carrying engram's banner are overwritten (`--force` overrides, and a hand-written file is reported `skipped` with a reason), and nothing is deleted. Idempotent by byte comparison — a second run reports every file `unchanged` and does not touch mtimes. **CLI-only, never an HTTP route** (see below)
- `mcp` — run as MCP server (stdio)
- `serve [--addr <ip:port>]` — run HTTP server (default `127.0.0.1:8420`)
- `schema` — print JSON Schema, as `{"Memory": ..., "Rule": ...}`
- `describe` — print CLI Standard capability manifest (JSON)

**Global flags:**
- `--db <path>` — database file (env: `ENGRAM_DB`, default: `engram.db`)
- `--json` — machine output; alias for `--format json`
- `--format <json|jsonl|csv|yaml>` — machine output format, overrides mode auto-detection. `jsonl`: first line is `{"metadata":...,"data":null}`, then one line per record (arrays) or one line with the object. `csv`: RFC 4180 rows on stdout (header from the first record's keys), metadata as one JSON line on stderr. `yaml`: the envelope as YAML 1.2, string values double-quoted. `explore` (alias `-E`): the interactive browser — see below
- `--no-color` — disable colors (respects `NO_COLOR` env var)
- `--accessible` — accessible output per Standard §18: plain linear text, no color, status tags. Also enabled by `SPACECRAFT_A11Y=1`; the flag wins over `SPACECRAFT_A11Y=0`
- `--term-protocols <list>` — force terminal protocols on/off (`-all,+clipboard`); see "Terminal protocols"
- `--no-track` — read-only auditing: do not update access counts on reads. CLI-only; MCP/HTTP have no opt-out (agent reads are exactly what the tracking measures)

## Environment

- `ENGRAM_DB` — override database path
- `ENGRAM_SCOPE` — default scope for `rule` commands
- `SPACECRAFT_TERM_PROTOCOLS` — terminal-protocol override list (`--term-protocols` replaces it)
- `ENGRAM_TERM_PROBE_MS` — explore's keyboard-probe deadline in ms (default 200, max 5000)
- `ENGRAM_AGENT` — default `--agent` for `rule add`
- `AI_AGENT`, `AGENT` (set non-empty), `CI` (truthy) — trigger machine output mode (detected for structured logging in CI/agent contexts)
- `SPACECRAFT_A11Y` — `1` enables accessible output, `0` disables auto-detection (`--accessible` still wins)
- `NO_COLOR` — disable colors

## YAML output (`--format yaml`)

`src/output/yaml.rs` renders the JSON envelope as a YAML 1.2 block document. It is hand-written, with no runtime dependency: `serde_yaml` is archived, and engram only ever *writes* YAML from a `serde_json::Value`.

- **Every string value is double-quoted**, and so is every key except a plain identifier other than a YAML 1.1 boolean/null word (`on`, `No`, …). That removes the whole class of plain-scalar bugs: `yes`, `null`, `1.5`, `- x`, `key: value` and a leading `#` all stay strings. `quote` escapes what a double-quoted scalar cannot hold raw (C0, DEL, C1, U+FFFE/FFFF) plus U+0085/2028/2029, which YAML 1.1 parsers treat as line breaks.
- **Tests parse the output back** with `yaml-rust2` (a YAML 1.2 parser, **dev-dependency only**) and compare it with the source JSON, including 33 adversarial strings as values and as keys. PyYAML (YAML 1.1) also read a real `context` output back identical (checked 2026-11-01).
- Errors stay single-line JSON on stderr, as in every machine mode.

## Explore mode (`--format explore`, `-E`)

`src/explore.rs`, behind the default `tui` Cargo feature (ratatui 0.30 only; crossterm comes through `ratatui::crossterm`, so the two cannot drift). Implements the CLI Standard's `references/tui-explore.md`.

- **Never starts where it could trap or corrupt.** `explore::blocker` runs in `main` (`explore_or_fallback`) before raw mode can be entered: `AI_AGENT`/`AGENT` set (presence, not `=1`), `CI` truthy, stdout not a TTY, **stderr** not a TTY (it is the rendering surface; Codex on #35), `TERM=dumb`, accessible mode. A browser failure exits 1 from `emit_explore` after the terminal is restored, since `emit_ok` cannot return a status. Each falls back with a `TUI_FALLBACK` warning — the `{"diagnostic":{...}}` envelope on stderr when falling back to JSON, a `[WARN]` line when accessible mode on a terminal falls back to plain text. Without `tui`, `--format explore` exits 2 with `FEATURE_UNAVAILABLE`.
- **stdout carries only the user's choice.** Rendering goes to the alternate screen on **stderr**. Enter on a record's detail view prints `{"metadata":…,"data":<record>}` as one line and exits; quitting prints nothing; exit is 0 either way. A `Restore` guard and a panic hook both leave raw mode and the alternate screen.
- **Same records as `--fields`.** `fields::is_container` decides, so an empty `context` browses as zero records rather than as its own fields. Container rows get a `section` column, stripped again from a selected record.
- **Pure state machine, tested without a terminal.** `App::handle(KeyEvent) -> Outcome` covers both keybinding sets (CUA and Vim live together, plus `gg`/`:q` chords), filter, sort (numbers numerically), selection and export (`create_new`: never overwrites). `draw` is tested through `TestBackend`.
- **Column widths are computed, not left to the solver.** `column_widths` gives short columns their natural width (cap 38, floor 4 when shrinking) and long ones at least half the table. Driving a real 110-column terminal found two solver failures `TestBackend` with three columns never showed: `Fill` gave `content` zero width beside a UUID and two timestamps, and `Min` fixed that by squeezing `id`/`agent`/`scope`/`role` to nothing. `content_stays_visible_beside_ids_and_timestamps` pins the realistic case.
- **Palette:** Steelbore Modern tokens (values from `steelbore.toml`), roles per tui-explore §3; with `NO_COLOR` or `--no-color`, bold/reverse/underline carry the emphasis.
- The headless `terminal` MCP emulator used to test it implements neither the alternate screen nor one row of redraw correctly; when something looks wrong there, render the same data into `TestBackend` before blaming engram.

## Terminal protocols (`src/term_protocols.rs`)

Implements the `spacecraft-tui-protocols` skill. Engram speaks three protocols: the kitty keyboard protocol (explore), OSC 52 clipboard write (explore `y`), and OSC 9;4 progress (`import`, `index`). Graphics, animation, OSC 5522 and OSC 22 are reported as `unused` because engram shows no images and has no mouse regions. Their names still parse, so one `SPACECRAFT_TERM_PROTOCOLS` value works across Spacecraft programs.

- **The gate (`term_protocols::gate`) beats every override.** Nothing is written when stderr is not a TTY, `AI_AGENT`/`AGENT` is set to a non-empty value (the same test as the output-mode cascade; an empty export is not an agent marker), `CI` is truthy, or `TERM` is unset or `dumb`. `+progress` beats the allow-list, never the gate: escape bytes in a pipe or an agent transcript are never what anyone meant.
- **Override:** `--term-protocols` replaces `SPACECRAFT_TERM_PROTOCOLS` wholesale (it is not merged per name). Within one list, entries apply left to right. An unknown name exits 2 and names the source it came from. `describe` reports the result under `term_protocols`.
- **The keyboard probe is hand-rolled on purpose.** crossterm's `supports_keyboard_enhancement` waits 2 s on a terminal that answers nothing, and the deadline cannot be changed. `explore::probe_kitty_keyboard` writes `CSI ? u CSI c` to `/dev/tty`, polls with `rustix` until the DA1 reply or 200 ms (`ENGRAM_TERM_PROBE_MS`, capped at 5 s), then drains for 20 ms. It must run **before** crossterm's event reader first polls, or crossterm would swallow the replies; a key typed during the probe is lost. `scan_replies` is the pure, tested parser.
- **Setup and restore order.** Setup: raw mode → probe → alternate screen → push `CSI > 1 u` (flag 1 only). Restore reverses it (pop `CSI < u` → leave alt screen → raw off) from `restore_terminal`, which the `Restore` drop, the panic hook and the signal watcher all call. `ACTIVE` makes a second call a no-op. A missed pop leaves the user's shell receiving `CSI … u` for every key, so it counts as a blocker, not a cosmetic bug.
- **`restore_on_signal`** registers an idempotent restore function and, on first use, starts one `signal-hook` iterator thread for INT/TERM/HUP/QUIT. It uses a thread, not a handler, because the restore writes to the terminal and takes locks. On a signal it runs every registered restore, then `emulate_default_handler`, so the exit status still says the process was signalled. **The watcher is never stopped.** signal-hook cannot reinstall `SIG_DFL`, so unregistering would leave those signals ignored for the rest of the process (CodeRabbit on #37). Restores must therefore be no-ops once their mode has ended.
- **OSC 9;4 is allow-list only.** The collision is that many terminals show `OSC 9 ; text` as a notification. WezTerm needs `TERM_PROGRAM_VERSION` ≥ 20250210 (the 20240203 stable notifies). iTerm2 needs 3.6+. kitty is left out because its version needs an XTVERSION probe, and the CLI commands do not enter raw mode to ask. Inside tmux, zellij or screen progress is skipped, not wrapped. Updates go out only when the integer percent changes, at most five a second. `Drop` and the signal path clear the bar. Accessible mode adds `[INFO]` lines at each tenth.
- **OSC 52** is sent unwrapped (tmux forwards it with `set-clipboard on`), and the status line says it was *sent*, because no reply exists. A payload over 100 000 base64 bytes is refused. Base64 is a ten-line encoder in the module rather than a dependency.
- **Testing without a terminal emulator.** `TestBackend` cannot see escape bytes. A Python `pty.fork` harness that answers DA1 (with or without `CSI ? 0 u`), records every byte, and sends keys and signals verified push-after-alt, pop-before-alt-off, SIGTERM/SIGHUP restore with the signal exit status, `-all`, env vs. flag, and a silent terminal (2026-11-07).

## Semantic search (the `vector` feature, M3)

Opt-in at build time: `cargo build --release --features vector`. The default build stays FTS5-only with zero ML dependencies. Facts:

- **Engine:** Model2Vec static embeddings via `model2vec-rs` compiled with `default-features = false` + `local-only` — the hf-hub network fetch path is compiled OUT; engram never downloads a model (§9 PFA). Install one by hand (e.g. `minishlab/potion-base-8M`: `model.safetensors` + `tokenizer.json` + `config.json`).
- **Model cascade:** `--model-path` → `ENGRAM_MODEL` → `$XDG_DATA_HOME/engram/model` (default `~/.local/share/engram/model`). The directory basename is the model name in `memory_vectors.model`; vectors from different models are never compared.
- **Storage:** `memory_vectors` side table (memory_id PK/FK, model, dim, embedding BLOB f32-LE) — deliberately NOT sqlite-vec (alpha C extension vs §5.5 packaging) and NOT columns on `memories` (FTS triggers untouched). Similarity is brute-force cosine: sub-millisecond under 100k rows.
- **Indexing:** `engram remember` embeds live on the CLI when a model resolves; `engram index [--scope] [--batch] [--dry-run]` backfills everything else (MCP/HTTP writes, pre-model history). Rule rows are never embedded.
- **Retrieval:** `search --mode fts|hybrid`; omitted, hybrid engages automatically when (feature ∧ model resolves ∧ vectors indexed), else fts. Explicit `--mode hybrid` with a missing prerequisite is a structured exit-2/HTTP-400 error, never a silent fallback. Hybrid = FTS top-50 + cosine top-50 → `rrf_fuse(k=60)`; `context` gains the vector as a third channel the same way.
- **The gate:** measured 2026-08-02 on the held-out `bench/queries.jsonl` (frozen before implementation): hybrid 0.918 vs fts 0.856 recall@5 = +6.2 points ≥ +5 → PASS; the margin is entirely conceptual/synonym queries. See `bench/RESULTS.md` — including why the first (+77.9) measurement was rejected as a baseline defect.

## Extracted-fact index (M4)

The TencentDB L0↔L1 pattern: L0 is the verbatim memory, L1 is a *derived index* of the decision/constraint sentences inside it. Facts never replace verbatim — each `facts` row is a verbatim substring of its parent's content plus a drill-down pointer (`memory_id` → `engram get` / the MCP `get` tool).

- **Extractor: `deterministic-v1` only — no LLM on the write path, ever.** `facts::extract` splits content into lines (plus sentence-splits of multi-sentence lines), trims bullet markers, and keeps units that start (case-insensitively) with one of 19 markers (`Decided:`, `Decision:`, `TODO`, `FIXME`, `NOTE:`, `Rule:`, `Fix:`, `Fixed:`, `Chose:`, `Chosen:`, `Rejected:`, `Constraint:`, `Gotcha:`, `Warning:`, `Never `, `Always `, `Must `, `Do not `, `Don't `). Floor 12 chars, cap 8 facts per memory (first eight distinct in document order), exact-dedupe. Facts are stored verbatim — rewriting would be the lossy-extraction trap.
- **Liveness derives from the parent.** Extraction is append-only (`INSERT OR REPLACE` on deterministic v5 ids — idempotent, re-runs don't grow the table); nothing deletes facts when a memory is superseded. Instead `fact_candidates` JOINs `memories` and applies the validity filter to the parent, so stale facts stop surfacing the moment their parent does. The fact columns `valid_to`/`superseded_by` are reserved and stay NULL.
- **Channel wiring.** With a `--query`, `context` fuses recency + FTS + **facts** (parents of matching facts, deduped, rank order) — plus vector when the hybrid gate passes — and reports `channels.facts`. Hybrid search is now fts + vector + facts. Plain FTS `search` is unchanged (memories only; facts are substrings of content, so the channel can only *boost* the memory that states a decision above ones that merely mention its words — it can never be a sole finder).
- **CLI-only, on purpose.** `engram consolidate --extract` exists on neither MCP nor HTTP: extraction is an operator's idle-time batch job; agents get facts through `context`/hybrid ranking automatically. CLI-only (see the MCP tool ledger below for the one canonical count).
- Rule rows are never extracted from — policy travels through the rules section, not retrieval.

## Idle consolidation + decay (M5)

`engram consolidate` grew two phases beyond `--extract` (all combinable; at least one required; still CLI-only):

- **`--dedup [--yes]`** — near-duplicate detection over the CURRENT, non-rule memories of each scope. Two detectors run and their edges are **unioned** into connected components: *exact* (normalized text: trim, lowercase, collapse internal whitespace — always on) and *vector* (cosine ≥ 0.92 between **stored** embeddings, same-scope pairs only — runs exactly when the auto-hybrid gate would pass: feature ∧ model resolves ∧ vectors indexed). Each group's NEWEST row (max `created_at`, id tie-break) wins. Without `--yes` it is report-only; with `--yes` every loser goes through `Store::mark_superseded_by(loser, winner, now)` — **M2 supersession semantics reused** (`valid_to` + `superseded_by` set, `WHERE valid_to IS NULL`), *not* `remember_superseding`: no new row is inserted because the winner already exists. Dedup NEVER deletes, and it is idempotent — superseded losers are no longer Current, so a second run finds nothing.
- **`--report`** — always report-only, two sections. (a) *Contradictions*: pairs of CURRENT same-scope non-rule memories with word-set Jaccard ≥ 0.5 AND a negation marker (`not `, `never `, `no longer `, `don't `, `do not `, `isn't `, `wasn't `, `stopped `) on exactly one side. A documented heuristic — a human or agent resolves via `remember --supersedes`; the tool never auto-resolves. (b) *Decay*: every CURRENT non-rule memory scored `staleness = age_days * 1.0 + 30.0/(1+access_count)` (crude, but monotone in age and un-accessedness), top 20 returned with age, access_count, last_accessed_at.

**Access tracking** feeds the decay signal: `recall`/`search`/`search_hybrid`/`context`/`get` bump `access_count`/`last_accessed_at` at the end of the read, inside the same lock, for the memories actually **returned** (never dropped candidates, never the rules section — `rules()` is untracked, and dry-runs write nothing). The columns are internal: `Memory` serialization is byte-identical with or without them. **A busy database skips the bump instead of failing the read:** `track_access` begins one `IMMEDIATE` transaction under `TRACKING_BUSY_TIMEOUT` (250 ms, against the 5 s `BUSY_TIMEOUT` everything else uses), restores the full timeout, and returns `Ok` on `DatabaseBusy`/`DatabaseLocked`. Before, the bump waited 5 s behind any other writer and turned a successful read into `database is locked`. The skip is unreported on purpose (no warnings channel, and decay is a heuristic); `a_tracked_read_under_a_held_write_lock_succeeds_and_skips_the_bump` pins the behavior. Opt-out is the global `--no-track` CLI flag (read-only auditing), wired right after `Store::open`; MCP and HTTP have no opt-out — agent reads are exactly what the tracking measures.

## MCP tool ledger — the canonical count

**Ten tools, and the ceiling is now reached.** This is the single place the count lives; it used to be restated in three sections and drifted. `src/mcp.rs`'s module doc carries the same statement for readers who are in the code.

`remember`, `recall`, `search`, `get`, `context`, `rule_add`, `rule_list`, `rule_retire`, `rule_sync`, `save_chat`.

Every tool's schema costs context on every turn of every conversation, which is why the cap exists (`doc/engram.texi`). **An eleventh tool must displace an existing one, and the displacement must be argued in the manual.**

- `save_chat` (M4) earned the last slot only because it carries *both halves* of the capture story: `from_transcript: true` captures the session, then archives. Spending the slot on archiving alone would have left MCP able to export a conversation but never record one, with no slot left to fix it.
- **No `file` argument, ever.** The destination derives from the server's resolved project root. A caller-chosen path is a traversal primitive handed to a model whose input includes attacker-influenceable text — the same reasoning that keeps `--file` off `rule_sync`'s MCP surface.
- Deliberately CLI-only and **not** candidates for the slot: `install` (writes into `$HOME`), `ingest` (agents reach it through `save_chat --from-transcript`), `consolidate`/`index`/`rescope` (operator batch jobs whose results arrive through ranking anyway), `rule purge` (destructive ops are not agent-invocable).
- Both surfaces share one implementation: `archive::save_chat` and `transcript::capture` are called by the CLI *and* the MCP tool, so they cannot drift in what they write, filter, redact, or count.

## Transcript capture (`engram ingest`)

`src/harness.rs` + `src/transcript/{mod,claude_code,redact}.rs`. Reads the session file a harness already writes for itself and stores each message as an ordinary memory, so `recall`/`search`/`context`/`consolidate` see the real conversation.

Ten readers exist — `claude_code`, `codex`, `antigravity`, `grok`, `kimi`, `deepcode`, `opencode`, `goose`, `copilot`, `qwen` — serving **twelve** harnesses (count them with `engram ingest --list`: every harness whose `reader` is non-null; the figure here drifted twice by hand-counting). Adding another means adding a `ReaderKind` variant, which the two `match`es in `transcript/mod.rs` then force you to handle.

**A store-backed reader has a different shape from a file-per-session one**, and three things follow from it:

- **`read` takes the session id as well as the path**, because every session shares one file. The dispatcher in `read_session` already holds the `SessionRef`, so it just passes both.
- **The store is opened `SQLITE_OPEN_READ_ONLY`.** It belongs to a program that may be running right now; a read-only handle makes "engram never writes to another tool's database" structural rather than a promise.
- **`--max-bytes` measures the session, not the file.** For a file-per-session harness the two are identical, which is why the check reads as a file-size check in `claude_code` and `codex`. Opencode's store is 550 MB of *all* sessions, so measuring the file refused every session in it with `transcript is 550273024 bytes` — a transcript nobody asked for. The guard's real job is to stop one runaway conversation exhausting memory, so the store readers accumulate text and check against that. `SessionRef.bytes` is likewise the session's own size, summed from its rows.

Reader-specific facts worth keeping:

- **One reader serves Opencode and ZCode**, whose CLI is an Opencode fork with the same `session`/`message`/`part` schema — the `claude_code`/OpenClaude relationship again. Reconstructing a turn is a two-table join: `message` has the role and time, the text lives in `part` rows ordered by their own creation time. Parts are overwhelmingly *not* conversation (a real store: `tool` 9854, `step-start` 6439, `step-finish` 6335, `reasoning` 3945, `text` 3322, `patch` 461), so counting them rather than dropping them silently is the whole point.
- **Copilot CLI's row is two turns.** The prompt and the reply share one row *and one timestamp* — the harness records no separate time for the reply. The halves need distinct `source_uuid` suffixes (`0:user`, `0:assistant`) or the second would collide with the first through `turn_id` and be dropped by `INSERT OR IGNORE`.
- **Goose's `message_id` is nullable**, so identity falls back to the row's position — the same reasoning `codex` uses for records carrying no id of their own.
- **Qwen shares the Claude Code reader.** Its records use Claude Code's envelope but put the body at `message.parts[]`, whose entries carry *no* `type` field. `collect_text` therefore treats an untyped block carrying text as text; without that it counted the entire conversation as `non_message` while reporting a healthy-looking histogram. Only session discovery differs (`projects/<mangled-cwd>/chats/`), which is why `qwen.rs` exists at all.

- **Antigravity attributes sessions through a database, not the log.** The transcript names no cwd; each root's sibling `conversation_summaries.db` maps `conversation_id` → `workspace_uris` (a JSON array of `file://` URIs), plus `parent_conversation_id`/`nesting_depth` for subagents. It is opened `SQLITE_OPEN_READ_ONLY` with a 2 s busy timeout. Matching is **exact** canonical cwd equality, like Codex — never ancestor matching, which would offer an umbrella session run at `/spacecraft-software` to every child project and file it there. The IDE root has no summaries DB, so its sessions are unattributed: never picked by `latest`/`all`, reachable by `--session <id>` via `antigravity::find_by_id`. A DB that exists but cannot be read is an error naming the file; a missing one is not.
- **Orca IDE hosts Antigravity outside `~/.gemini`.** Each Orca session gets its own root, `~/.config/orca/agy-sessions/<hash>/`, with the same `brain/<uuid>/.system_generated/logs/transcript.jsonl` + `conversation_summaries.db` layout, so `roots()` appends every child's `brain` (sorted) after the three `~/.gemini` roots, and `.config/orca/agy-sessions` is a detection probe. Orca seeds each root's summaries DB with a copy of the CLI's rows; that is harmless because listing starts from `brain/` entries, not from DB rows. Before this (2026-12-12), an Orca-hosted session listed `sessions: []` and `latest` exited 3.
- **Antigravity identity is a content fingerprint, not a line index.** IDE logs replay earlier records verbatim and restart `step_index` mid-file (855 duplicates in two files), so position is unsafe. `source_uuid` is a v5 digest over (type, source, step_index, created_at, content, thinking, canonical tool_calls) — excluding `status` — so a replay and a RUNNING→DONE pair each store once. `status: RUNNING` is counted in `filtered.pending`.
- **Antigravity timestamps get an ordering-only fraction.** The log records whole seconds and up to six records share one; `recall` breaks `created_at` ties by `id`, a uuid, so same-second turns would reorder randomly. Each distinct record gets `.000`, `.001`, … in file order, always three digits so TEXT ordering stays chronological. It is not harness precision.
- **Antigravity user text is the `<USER_REQUEST>` body only.** The rest of a `USER_INPUT` (`<ADDITIONAL_METADATA>` with local time, settings changes) is dropped; a missing wrapper counts as `unknown_record`. Measured 2026-10-29: 15,240 records in → 3,476 turns out across 82 transcripts (sidechains included), 0 unknown.
- **Codex layout:** `~/.codex/sessions/YYYY/MM/DD/rollout-<ISO>-<uuid>.jsonl`. The tree encodes the **date, not the cwd**, so there is nothing to mangle — each rollout's first record is a `session_meta` carrying `cwd` verbatim, and listing reads exactly that one line per file.
- **Codex has two channels, and `event_msg` wins.** `event_msg` is what the UI displayed (flat strings); `response_item` is the raw API traffic. `event_msg` is primary not merely because it parses more easily but because it is *less* noisy: on a real rollout it held 2 user messages where `response_item` held 3, and the extra one was an `<environment_context>` block the harness injects. `response_item` is a fallback used only when a rollout has no `event_msg` conversation at all, so retiring the display channel would degrade rather than silently yield nothing. When the display channel wins, the raw duplicates are counted as `non_message`.
- **Codex session ids are per-rollout, NOT `session_meta.session_id`.** That field is *not unique* — resuming a session writes a new file reusing the same id, and three files sharing one id exist on this machine. Since `turn_id` derives from the session id, reusing it would collide turns at the same line index across rollouts and `INSERT OR IGNORE` would silently drop them. Engram therefore keys on the file name minus `rollout-` (unique, sortable, still contains the uuid). There is a test for exactly this.
- **Codex records carry no per-record id**, so `source_uuid` is `{line_index}:{v5 digest of the text}`. The index alone would suffice for an append-only log; folding in the content means an inserted line does not renumber every later turn into a new identity.
- **`--max-bytes` is not theoretical.** A 114 MB rollout exists on this machine; the 64 MiB default refuses it with a structured error naming the override. Both readers stream line by line.
- **Claude Code layout:** `~/.claude/projects/<mangled-cwd>/<session-uuid>.jsonl`. `mangle_cwd` replaces **every character outside `[A-Za-z0-9_-]`** with `-` (so the leading slash becomes a leading dash, and a dot becomes one too), **preserves case** — `-spacecraft-software-Majestic` and `…-majestic` are different directories — and maps an empty result to `unknown`. The harness's own function is the authority: `e.replace(/[^a-zA-Z0-9\-_]/g,"-")`. Replacing only `/` was wrong for any dotted path and silently so: `/…/construct/.claude/worktrees/x` is written `…construct--claude-worktrees-x`, engram looked for `…construct-.claude-worktrees-x`, and the session read as `NOT_FOUND` rather than as a mangling failure — and *every* worktree Claude Code creates lives under `.claude/worktrees/`. The test helper in `tests/cli.rs` must mirror the rule exactly; a `TempDir` path contains `.tmpXXXX`, so a planter using the old rule writes a directory the reader no longer looks in. **Forward-only by construction**: a literal `-` in a path is indistinguishable from a replaced character in the result, so no inverse is exported. Sibling `<uuid>/subagents/` transcripts are deliberately not read — a subagent is a different conversation and folding it in would interleave two narratives by timestamp.
- **Filtering is the feature, not a detail.** Measured on a real 1.7 MB session: 935 records in, **46 turns out** — 140 `tool_use`, 139 `tool_result`, 52 `thinking`, 226 non-message, 331 empty. Tool payloads and thinking are excluded **by default**; even with `--include-tools` a tool result is summarized to its byte size and the payload is *never* stored, because payloads are where file contents, command output, and credentials live. Every drop is counted in `filtered` and reported.
- **Never guess, two rules.** (a) Anything a read cannot turn into a turn is counted rather than skipped silently, in **three separate counters**, because the three mean different things and call for different responses. `unknown_record` is an unrecognized record `type` — a format change in a file engram does not own, fixed by extending an allowlist; it earned its keep twice: by surfacing three Codex tool types (`web_search_call`, `tool_search_call`, `tool_search_output`) that the first implementation miscategorized, and later by surfacing two record types Claude Code had added — `atis-latch` (~180 per session) and `cost-state` — which together made a real session report **189 unknown records**. Neither carries a `message`, so no turn was ever lost; the cost was the alarm itself, since a counter that reports ~190 every run is one you stop reading. It happened again by 2026-10-29: nine more types (`api-request`, `api-request-blob`, `api-request-shape`, `history-suppression`, `frame-link`, `tools-used`, `artifact-autoreact-ledger`, `artifact-comment-monitor`, `continued-in`), about 7,000 records over 22 sessions in two weeks. And again by 2026-11-06: `session-owner` (account and organization ids, no `message`), 31 records in 6 sessions, which pushed one live session's count from 2 to 6 in twenty minutes. And by 2026-12-08: `api-request-route` (which provider served a request, plus a short `credential` label) and `data-flow-records` (a ledger of plugin tool events), 48 records in one session; neither carries a `message`. `api-request-blob` **carries a `message` key** — a fragment of the outgoing API request, not a turn — so it is the one that must never be routed by "has a message" rather than by `type`. `history-suppression` (`cause: restored_owner_mismatch`) is what Claude Code writes when `/login` switches organizations and earlier thinking is set aside; the user-facing "Claude can't use thinking from another organization" notice is a harness `system` record, not an engram error. Census these with a full parser (`python3 -I`), not `jaq`, for the reason below. Note the census trap that hid them: `jaq` gave up partway through an 11 MB transcript and reported only the first 1,316 of 6,519 lines, which read as "every type is already allowlisted". `torn_line` is an interrupted write, which lands mid-file and not only at EOF; nothing in engram is wrong, and it is *transient* when a transcript is read while its harness is still appending. `missing_uuid` is a conversation record with no `uuid` — the only one of the three where a real turn was lost. These shared one counter until 2026-08-08, which made every torn line read as a format change and sent a reader chasing a harness that had not moved: one session reported 56 "unknown records" that were all complete lines minutes later. A signal that cries wolf two times in three stops being read, which costs exactly the early warning the counter exists to give. (b) An unparseable timestamp is an **error**, never a substitution of now: `recall_inner` orders by `created_at`, so a wall-clock fallback would collapse a whole conversation into one instant and destroy reading order invisibly.
- **`created_at` is the transcript's timestamp**, and `valid_from` is set to match. This bends the documented "`created_at` is transaction time" reading, and has to, for the ordering reason above.
- **A dry run reads the store.** `Store::preview_turns` applies `INSERT OR IGNORE`'s rule without writing — including a run-wide `pending` set, so `import --dry-run` over many copies of one export counts it once. It used to report every turn as new (`inserted: 403, skipped_existing: 0` seconds before the real run inserted 5). Both paths also report `existing_in_other_scopes`: a turn id does not include its scope, so re-capturing under a new scope moves nothing, and without this field that looked like success.
- **"latest" means this session when the harness says which.** Claude Code exports `CLAUDE_CODE_SESSION_ID` and files a transcript under the directory the session *started* in, never moving it. So a session launched at `/spacecraft-software` and working in `pathfinder` was `NOT_FOUND` from `pathfinder`, and a worktree session resumed from its parent was too. When the variable is set (and `--cwd` is not), `ingest` and MCP `save_chat` look the id up across every project directory (`claude_code::find_by_id`, which accepts only `[A-Za-z0-9_-]` ids since it joins one into a path). An id with no transcript is `NOT_FOUND` — never a fallback to the newest file, which can be a different concurrent session. Under MCP the variable is read from the *server process's* environment: exact for the per-session stdio server a harness spawns, but a shared server would name the session that spawned it, not the caller's — the same caveat as cwd.
- **Idempotence comes from the id, not from bookkeeping.** `turn_id = uuid_v5(NAMESPACE_OID, "engram-turn:{harness}:{session}:{record}")` — the same discipline as `facts::fact_id` — plus `Store::ingest_turns`'s `INSERT OR IGNORE` in one transaction. Re-ingesting inserts 0; resuming a live session inserts only the new tail. `OR IGNORE` never deletes, so the external-content FTS trigger fires only for rows that really landed and the index cannot drift (contrast `extract_facts`, which uses `INSERT OR REPLACE` and therefore depends on `recursive_triggers`).
- **No reader is a typed variant, not a `bool`.** `TranscriptSupport::{Reader, NotImplemented{detail}, Unsupported{detail}}` makes "0 turns captured" structurally unreachable for a harness engram cannot read: the caller must match, and the reason is already written down. Which harnesses sit in which variant has moved as readers landed (Codex, Opencode, Goose, Qwen, Copilot CLI and Antigravity all have readers now); `src/harness.rs` is the authority, not this sentence. All of them exit 2 with a hint naming the `remember`-then-`save-chat` fallback, and **stdout stays empty** — an empty success is exactly the failure mode this design prevents.
- **Redaction** (`redact.rs`) replaces credential-shaped substrings before storage and counts them per kind in the envelope. Best-effort, not a guarantee — it catches machine-issued token shapes, not a password typed in prose. The real defense is the default filtering above. `harness::home_dir()` reads `$HOME` directly rather than via the `dirs` crate: a **testability decision**, since every harness path derives from it and a test that sets `HOME` to a tempdir is then hermetic by construction. Do not turn it into a dependency.
- **Fixtures are synthetic**, never copied sessions (`tests/fixtures/transcripts/README.md` explains why): a real transcript holds whatever the user pasted.

## The harness table, and what it may claim

`src/harness.rs`. 21 entries, all present on the author's machine. The table's failure mode is not omission but **false confidence** — three entries once told users a thing was impossible when it was not, and nobody re-checks a documented impossibility:

| Harness | Once claimed | Verified truth |
|---|---|---|
| Antigravity | "protocol buffers … no line-oriented transcript to read" | writes plain JSONL at `<root>/brain/<uuid>/.system_generated/logs/transcript.jsonl` under **three** roots (`antigravity-cli`, `antigravity`, `antigravity-ide`) — 82 here (`fd` hides them: `.system_generated` is a dot-directory, so the count is 0 without `-H`). A reader exists now (`transcript/antigravity.rs`) |
| Copilot CLI | "SQLite database with an undocumented schema" | `turns(session_id, turn_index, user_message, assistant_response, timestamp)`, `UNIQUE(session_id, turn_index)`, joined to `sessions(cwd, repository, branch)` — a flat pre-paired transcript |
| Kimi | "the project directory is a hash with no published mapping back to a working directory" | reversible three ways: `session_index.jsonl` maps session→workDir, each `state.json` carries `workDir`, and the legacy hash is **MD5 of the absolute path** (verified against two directories) |
| Kimi | "what is missing is a per-message timestamp" | true only of protocol-1.0 wire logs (sessions migrated from `~/.kimi`). Protocol ≥ 1.3 stamps every display record with `time` in Unix ms — 67 of 77 sessions here. A reader exists now (`transcript/kimi.rs`) |

So: a `TranscriptSupport` detail states only what was *probed*, and `NotImplemented` means "readable, reader not written" while `Unsupported` means "no line-oriented transcript exists at all". Getting that distinction wrong is what produced the table above. Sizes are not evidence either — `kilo` (174 MB), `mimocode` (135 MB) and `warp` (235 MB) look like large session stores and are almost entirely *binary*.

- **`export_command` is the answer to a missing reader, not trivia.** When `ingest` refuses a readerless harness, the hint now names that harness's own export command and points at `engram import`, instead of sending the user to re-run the work through `remember`. Goose (`goose session export --format markdown -o FILE`), Opencode and Copilot CLI have one (Kimi's `kimi export` writes a zip `import` cannot read, so it is not offered); Codex, Qwen, Cursor and ZCode have none.
- **Grok's `updates.jsonl` uses two JSON-RPC methods.** Conversation (`user_message_chunk`, `agent_message_chunk`, `agent_thought_chunk`, `tool_call`, `tool_call_update`) arrives as standard ACP `session/update`; Grok's machinery (`hook_execution`, `turn_completed`, `session_recap`, `memory_dream_*`) as `_x.ai/session/update`. The first version of the reader accepted only the vendor method, because the record it was written from was a hook, and the real-data dry run reported **106 unknown records and 0 turns**. The unit fixtures had copied the same assumption, so they passed. Fixtures now mirror the split. `chat_history.jsonl` is the model context (no timestamps, no ids, `<user_query>`-wrapped user text) and is not read. `tool_call_update` arrives twice per call; only the one carrying `status` counts as a `tool_result`. A chunk run still open at EOF counts as `pending`.
- **Kimi reads the display channel of `agents/main/wire.jsonl`.** User text comes from `turn.prompt`/`turn.steer` with `origin.kind == "user"` (other origins — `skill_activation`, `background_task` notifications — are `meta`), reply text and thinking from `context.append_loop_event` → `content.part` (`part.type` `text`/`think`, id = event `uuid`). `context.append_message` is the context channel and counts as `non_message`. A submission is **one** turn keyed `prompt:<promptId>`: `prompt.accepted` (when it carries text, that is what the user *typed*, e.g. `Continue with goal and use /skill:x`) and the following `turn.prompt` (the harness's *expansion*, `User activated the skill …`) share the id, so the typed text wins and a live session read between the two records is not stored twice. Nothing is matched by text: a first version deduped on text across the session, which dropped a repeated `Continue` and re-identified a queued prompt once its `turn.prompt` landed (Codex review on #25), and it also misread the typed/expanded pair as "a prompt queued while a turn failed". Protocol < 1.3 is never listed, and asking for one by id is `TranscriptError::Unreadable` ("this kimi session cannot be read"), never a guess at times. Kimi's `export_command` is deliberately `None`: `kimi export` writes a zip that `engram import` cannot read, so naming it sent users into a second failure (CodeRabbit on #25). Measured 2026-10-30: 60 sessions, 279 turns, 0 unknown; 7 more timed sessions name a `workDir` that no longer exists and are reachable only by id. Subagent logs (`agents/agent-N/`) are not read.
- **DeepCode was verified from source, not from data.** The only session on this machine failed before a reply (`failReason: "API key not found"`), so the record shape comes from `packages/core/src/session.ts` in `lessweb/deepcode-cli` at `efb0364` (`SessionMessage {id, role, content, messageParams, visible, compacted, createTime, meta}`). Re-check it against a real conversation when one exists. Listing matches the project's `sessions-index.json` `originalPath` exactly; the directory name is not inverted (long paths are hashed). DeepCode rewrites the whole file on compaction/undo, which is safe only because every record has a stable `id`.
- **Grok's cwd mapping is reversible**, unlike Claude Code's: `.grok/sessions/%2Fspacecraft-software%2Fbravais` is the percent-encoded absolute path, so a reader would not need the cwd supplied.
- **A layout that resembles Claude Code's is not Claude Code's.** `deepcode` writes `projects/<mangled-cwd>/<uuid>.jsonl`, but its records carry none of the keys (`type`, `uuid`, `cwd`) the reader dispatches on — the resemblance is the directory naming only.
- **ZCode is an opencode fork** (`.zcode/cli/db/db.sqlite`, same `session`/`message`/`part` schema), so one reader would serve both, exactly as `claude_code` serves OpenClaude. Its sibling `rollout/model-io-*.jsonl` is an HTTP log that resends the entire conversation on every line — forensics, not a transcript.

## Importing exported transcripts (`engram import`)

`src/import.rs`. `ingest` reads the session file a harness writes for itself, which covers a harness engram has a reader for and nothing else. `import` reads what was *exported* — so it reaches a harness whose store engram cannot parse (protobuf, editor workspace state) but which offers its own export command, and it reads back engram's own `save-chat` archives, which were previously the one format engram could write and not read.

- **Deliberately not a `ReaderKind`.** That enum is built around "one path per installed harness", discovered from a `HarnessSpec` plus a working directory. A file somebody hands you fits none of that, so `import` feeds the shared pipeline directly (`normalize_text` → `redact::scrub` → `Store::ingest_turns`) without touching `TranscriptSupport`.
- **Identity is the content, not the file.** `import_id` is a v5 uuid over `(scope, agent, role, created_at, text)`, so every dedupe requirement falls out of `INSERT OR IGNORE`: re-importing inserts 0, thirteen byte-identical copies of one file import once, and the archive holding two concatenated copies of itself (residue of the old appending `save-chat`) collapses to one set. No separate dedupe pass exists, deliberately.
- **Three formats, sniffed by content not extension.** engram Texinfo (both dialects — current `@chapter`, legacy `@section` — one heading grammar covers all 7,163 messages in the real corpus), Opencode Markdown, and Claude Code scrollback. A real `chat/` dir held a standalone HTML palette editor; extension-matching would have ingested it. Source directories merely *named* `chat` (Kotlin, TypeScript, Rust) are skipped the same way. Unrecognised files are reported in `skipped` **with a reason** — the difference between "found nothing" and "could not read nine files".
- **A structural line is never message content.** Escaping doubles every literal `@`, so any line starting with a single `@` is markup. Without that filter the trailing `@c Signed by:` / `@chapter Chat history…` of one document became the tail of the previous message's body — which is precisely why the double-appended archive failed to deduplicate at first: the last message of each copy differed by the *next* copy's header.
- **`--input-format`, not `--format`.** `--format` is the global output-format flag; a subcommand reusing the name makes clap panic on the duplicate argument id (`Mismatch between definition and access`), not shadow it.
- **Canonicalize before resolving scope.** `import ./chat` resolves its parent to `.`, whose basename is empty, and the scope silently became `default` — one relative path from filing a whole corpus under the wrong name.
- **A `chat/` or `chats/` directory is a container, not a project.** Outside a git tree the cascade's last step names the export's own directory, so every non-git project's archives landed in one scope called `chat` (three projects on the author's machine). `import_scope` resolves from the parent of the nearest chat-named ancestor (so `--recursive` into `chat/2026/` still names the project) — only when the cascade fell through to `cwd`, so a repository genuinely named `chat` keeps its name. Two clones that are each their own repo with the same basename (`a/c1`, `b/c1`) still collide by the git-root rule; pass `--scope` per run.
- **Roles are not binary.** The corpus held `assistant` 6395, `user` 632, **`note` 136**. The third is carried through, not coerced.
- **Missing timestamps are synthesised in order, never from the clock.** Markdown and scrollback record no per-message time. Each message is offset one second from a file-level anchor (the export's recorded session time, else the file's mtime); `approximate_times` is reported per file. Stamping `now()` would collapse a conversation into one instant and destroy reading order — the same failure `transcript` refuses a wall-clock fallback to avoid.
- **The walker must not honour `.gitignore`.** engram itself adds `chat/` to a project's `.gitignore` on first `save-chat`, so every archive it has written is ignored by definition; `fd`, `rg` and `git ls-files` all find zero of them by default. `std::fs` ignores ignore-rules, which is the only reason this command works.
- **Known unhandled variants**, both real and both reported as skips: older Claude Code scrollback with no `❯` prompt marker (`--input-format claude-scrollback` recovers the `●` assistant turns only), and Goose terminal output (`> ` marks the user).

## Harness command delivery (`engram install`)

`src/install.rs` + `plugins/engram/`. Engram was already an MCP server in every harness on a typical machine; what was missing was a *command surface*.

- **`plugins/engram/` is the single source of truth.** `install.rs` embeds the command bodies with `include_str!`, so the plugin directory and the installed files cannot drift and the compiler enforces the files exist. Exactly two substitutions, via `str::replace`, no template engine: `{{DB}}` and `{{HARNESS}}`.
- **`{{DB}}` is load-bearing.** The path is discovered from the harness's *own* MCP registration (`harness::registered_db`) — on a typical host all writable harnesses point at one shared store (here `~/.local/share/engram/engram.db`) — but see the drift note below: what they registered *yesterday* is not necessarily what a previously-generated command still pins. A generated command that omitted `--db` would fall back to clap's relative `engram.db` default and quietly write to a different store than the agents read. Config formats are scanned narrowly rather than deserialized: JSON (`mcpServers`, or Opencode's `mcp`), **JSONC** (comment-stripped by a string-aware pass — a `//` inside `"https://…"` must survive), and TOML (line-scanned, so engram needs no TOML dependency). Engram **reads** JSONC and never rewrites it; a serde round-trip would delete the user's comments.
- **9 of 21 harnesses can host something.** Claude Code, **OpenClaude**, and Opencode have writable command dirs. **Codex 0.149 removed `~/.codex/prompts/`** — the binary contains no such string — and moved to skills at `~/.codex/skills/<name>/SKILL.md`, discovered automatically with nothing to register; engram writes there now. It wrote prompt files nobody read for a release, which is exactly what a harness table drifting from reality looks like. **Antigravity has no slash-command directory at all** — its extension surface is skills, packaged in plugins, and `agy plugin validate` reports a plugin's `commands/` as "2 processed (converted to skills)", so a command there is a skill either way. Engram writes it a plugin (`~/.gemini/config/plugins/engram/`: `plugin.json` + one `skills/engram-<name>/SKILL.md` per command). **Kimi** and **Qwen** take skills in their own config roots (`~/.kimi-code/skills`, `~/.qwen/skills`) — Qwen's was verified against its own bundled `docs/features/skills.md`, having previously been dismissed as "format unverified". Goose and Copilot CLI have nothing engram can write and each says so **in its own words** — one shared sentence described none of them accurately.
- **A skill description is YAML, so engram quotes it.** `description: Save this
  conversation: capture the transcript ...` emitted bare is invalid YAML
  (`mapping values are not allowed in this context`) and the **whole skill
  silently fails to load** — Antigravity offered two of engram's three commands
  for exactly this reason, with no error anywhere. `yaml_quote` emits a
  double-quoted scalar, the form that survives colons, `#`, and the apostrophe
  in "engram's" alike.
- **VS Code and Cursor, both first-party-verified.** VS Code takes a reusable
  prompt file, `~/.config/Code/User/prompts/engram-<name>.prompt.md` — Microsoft
  documents the `.prompt.md` extension and VS Code itself creates the profile
  folder — and its `mcp.json` keys servers under `servers`, not `mcpServers`,
  which `json_engram_args` now accepts. Cursor takes a skill at
  `~/.cursor/skills/<name>/SKILL.md`: both that path and `SKILL.md` appear
  inside the cursor-agent binary. `~/.cursor/skills-cursor` is the vendor's own
  bundle and is *not* a user surface — Grok's compatibility scanner filters
  those same vendor defaults out.
- **A shared skills directory duplicates commands, and engram says so.**
  `also_scans` records the directories a harness *loads* from but engram never
  writes. On a machine where `~/.claude/skills` and `~/.codex/skills` both
  resolve to one library (a normal way to keep a single skill set), the
  commands engram writes for Codex are also loaded by Claude Code, which then
  offers every engram command twice. Engram cannot fix this by writing
  differently — both targets are correct for their own harness — so `install`
  reports the overlap and names the harness whose commands are being doubled.
- **Grok needs no command *surface*, and writing one would duplicate its commands.** (It does have a table entry now — recording what it stores is not the same as writing to it.)
  Grok reads other vendors' directories on purpose: `[compat.claude]` in
  `~/.grok/config.toml` defaults every cell to `true`, so `~/.claude/commands/`
  and `~/.claude/skills/` are scanned as user-tier sources, as are
  `~/.cursor/skills/` and `.agents/`. Verified with `grok inspect`, which lists
  `engram-context`, `engram-ingest` and `engram-save-chat` as `user [claude]`
  alongside `engram (stdio)` under MCP Servers --- engram's Claude Code install
  already serves Grok. Its own `~/.grok/skills` is a home-manager symlink into
  the store here anyway. Grok dedups by name, so a second copy would be
  shadowed rather than useful.
- **Copilot CLI takes plugins, not files.** `copilot plugin install` accepts a
  marketplace, a GitHub repository, or a git URL; there is no directory engram
  can drop a command into. The `~/.copilot/skills` symlink on this machine
  belongs to the user's own skills bundle, not to Copilot --- do not read it as
  evidence of a writable surface.
- **Kimi's configuration and its sessions live in different roots.** `~/.kimi-code` holds config and MCP registration; `~/.kimi` still holds `sessions/<project>/<session>/context.jsonl` and carries a `.migrated-to-kimi-code` marker. Both are probed, so a user on either side of that migration is detected. The transcript is line-oriented and readable, but the project directory is a hash with no published mapping back to a working directory — which is why the reader is `NotImplemented` with that stated, rather than guessed at.
- **OpenClaude is a Claude Code fork** (`@gitlawb/openclaude`) with its own config root. Its MCP registration lives in `~/.openclaude.json` — the `~/.claude.json` analogue — **not** `~/.openclaude/settings.json`, which holds env/model/hooks and no servers block. Its transcripts are Claude Code's format down to the record keys, so `ReaderKind::ClaudeCode` serves both; the fork-only record types (`mode`, `file-history-snapshot`, `last-prompt`) are already in the non-message allowlist and must stay there, since a fork tripping `unknown_record` every run would train the reader to ignore its own drift alarm.
- **`CommandSurface` is an enum, not a bool.** `Markdown { dir, file, frontmatter }`, `Skill { dir }` (a bare skills root, scanned directly — Codex), `Plugin { dir }` (a plugin wrapping skills — Antigravity), `None { detail }`. Antigravity broke the old `command_frontmatter: bool` because the *shape* of the artifact differs, not just its header — and `None` carries a per-harness reason.
- **Frontmatter is per-surface.** `Markdown { frontmatter: false }` exists for a harness whose command files are plain markdown and would otherwise render the YAML block as literal text; no shipped harness uses it since Codex moved to skills, and it stays because the next one may. A `Skill` or `Plugin` skill has a *different* contract again — `name` + `description`, no `argument-hint`, no `allowed-tools` — and lifts its description from the shared template so the two surfaces cannot describe the same command differently.
- **The banner carries no version** (`<!-- Generated by \`engram install\`. Edits are overwritten. -->`). Putting one there would make every release rewrite every installed file, turning `install` from idempotent into perpetually-updating.
- **Nix, and the corrected skill rule.** Engram installs into whatever surface a harness makes *writable*, and never into the Nix store. The older rule — "engram never ships a skill" — was written for `~/.claude/skills`, a read-only symlink into the store; it does not generalise. Antigravity's `~/.gemini/config/skills` is store-managed too, but its sibling `~/.gemini/config/plugins` is writable, and a plugin may contain skills — so that is where engram writes. `is_nix_managed` warns when a target resolves into the store, since the next `home-manager switch` would clobber the write; those users reference `plugins/` declaratively instead.
- **The pinned database is checked against the registered one.** `install` reads the `--db` already baked into a generated command and, when it differs from what the harness now registers, reports the drift on the file *and* the harness before correcting it. This is not hypothetical: on the author's machine every harness moved to `~/.local/share/engram/engram.db` after `install` had pinned `~/.gemini/engram.db`, so the slash commands and the MCP tools read different stores for weeks with nothing to say so. Every response also carries `db_origin` (`override` / `registered` / `env` / `default`), because `default` is a *relative* `engram.db` that resolves against whatever directory the command runs in.
- **`install` copies, never symlinks.** A symlink breaks when the repo moves and would hand `${CLAUDE_PLUGIN_ROOT}` semantics to a non-plugin context where it is undefined.
- **`--hooks` is opt-in twice over.** It merges a `SessionEnd` entry into `~/.claude/settings.json` (Claude Code is the only harness here with a hook system engram can write). The hook runs **`ingest`, never `save-chat`** — capturing into the database is invisible and reversible; writing a `.texi` into someone's repo at every session end, unasked, is not. Three properties matter: a **timestamped backup** is written before any change; **other people's `SessionEnd` hooks are left alone** (the field is an array, and several hooks on one event is legitimate, not a conflict); and a settings file that does not parse is **refused, never overwritten**. `serde_json` is compiled with `preserve_order` specifically so the merge does not alphabetize a config engram does not own — there is a test asserting key order survives.
- **CLI-only, and there must never be an HTTP route.** `POST /v1/rules/sync` already lets any local process rewrite a project's `AGENTS.md`; an HTTP `install` would extend that to `$HOME` — and, once hooks land, to code executed at every session end, on an unauthenticated port.

## What's not yet implemented

Landed in 0.2.0 (no longer gaps): `--format jsonl|csv`, `remember --dry-run`, real status codes on **all** HTTP routes (a breaking change — see the HTTP notes above), packaging manifests (`packaging/`), the Texinfo manual skeleton (`doc/engram.texi`), `CREDITS.md`, CI, and tests over the memory surfaces.

Still missing:

