// SPDX-FileCopyrightText: 2026 Mohamed Hammad & Spacecraft Software
// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for the engram CLI surface.
//!
//! The test harness's stdout is never a TTY, so the output-mode cascade lands
//! on machine (json) mode by default; the human/TTY modes are unreachable
//! here and are deliberately not asserted. Every test scrubs the agent/CI
//! environment variables and points `--db` at a per-test temporary file so
//! the host environment cannot leak into the assertions.

use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::Value;
use std::path::Path;
use tempfile::TempDir;

/// Env vars that would leak the host's agent/CI context into the mode
/// cascade, scope resolution, agent defaults, or `metadata.tool_agent`.
const HERMETIC_VARS: [&str; 16] = [
    "AI_AGENT",
    "AGENT",
    "CI",
    // Every harness path derives from `harness::home_dir`, which reads $HOME
    // and nothing else. Scrubbing it here means a test that does not set a
    // fake HOME cannot accidentally read the developer's real transcripts.
    "HOME",
    // `save-chat --model` falls back to these; an unscrubbed MODEL on the
    // developer's machine would leak into `signed_by`.
    "MODEL",
    "LLM_MODEL",
    "NO_COLOR",
    "SPACECRAFT_A11Y",
    "ENGRAM_DB",
    "ENGRAM_SCOPE",
    "ENGRAM_AGENT",
    "ENGRAM_MODEL",
    "CLAUDECODE",
    // `ingest` resolves "latest" to this exact session when set; a test run
    // from inside Claude Code would otherwise go looking for the developer's
    // own session in the fake home.
    "CLAUDE_CODE_SESSION_ID",
    "CURSOR_AGENT",
    "GEMINI_CLI",
];

/// A hermetic `engram` invocation against the given database file.
fn engram(db: &Path) -> Command {
    let mut cmd = Command::cargo_bin("engram").expect("engram binary builds");
    for var in HERMETIC_VARS {
        cmd.env_remove(var);
    }
    // Point the model cascade's XDG fallback at a directory that has no
    // engram/model in it, so a Model2Vec model installed on the developer's
    // machine (~/.local/share/engram/model) can never leak into a
    // vector-feature test run and silently flip search to hybrid.
    cmd.env(
        "XDG_DATA_HOME",
        db.parent().expect("db lives in a tempdir").join("xdg-data"),
    );
    // `--db` is a top-level (non-global) flag, so it must precede the
    // subcommand; the helper adds it first, callers append the rest.
    cmd.arg("--db").arg(db);
    cmd
}

fn parse_json(bytes: &[u8]) -> Value {
    let text = std::str::from_utf8(bytes).expect("output is UTF-8");
    serde_json::from_str(text.trim())
        .unwrap_or_else(|e| panic!("output is not valid JSON ({e}): {text}"))
}

/// Asserts the bytes are exactly one non-empty line and parses it as JSON.
fn parse_single_line_json(bytes: &[u8]) -> Value {
    let text = std::str::from_utf8(bytes).expect("output is UTF-8");
    let trimmed = text.trim_end_matches('\n');
    assert!(
        !trimmed.is_empty(),
        "expected one line of JSON, got nothing"
    );
    assert!(
        !trimmed.contains('\n'),
        "expected a single line of JSON, got multiple: {text}"
    );
    serde_json::from_str(trimmed)
        .unwrap_or_else(|e| panic!("line is not valid JSON ({e}): {trimmed}"))
}

/// Stores one memory and returns the parsed response envelope.
fn remember(db: &Path, agent: &str, scope: &str, content: &str) -> Value {
    let assert = engram(db)
        .args(["remember", "--agent", agent, "--scope", scope, content])
        .assert()
        .success();
    parse_single_line_json(&assert.get_output().stdout)
}

/// Recalls a scope and returns the `data` array from the envelope.
fn recall_data(db: &Path, scope: &str) -> Vec<Value> {
    let assert = engram(db)
        .args(["recall", "--scope", scope])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    envelope["data"]
        .as_array()
        .expect("recall data is an array")
        .clone()
}

#[cfg(feature = "tui")]
#[test]
fn explore_fallback_does_not_log_private_arguments() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let private_query = "private-query-f63e9201";
    let assert = engram(&db)
        .args(["--format", "explore", "search", private_query])
        .assert()
        .success();
    let output = assert.get_output();
    let diagnostic = parse_single_line_json(&output.stderr);
    assert_eq!(diagnostic["diagnostic"]["code"], "TUI_FALLBACK");
    assert!(diagnostic["diagnostic"]["command"].is_string());
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains(private_query),
        "fallback diagnostics must not copy private arguments"
    );
    assert!(parse_single_line_json(&output.stdout)["data"].is_array());
}

#[test]
fn remember_json_happy_path() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");

    let assert = engram(&db)
        .args([
            "--json",
            "remember",
            "--agent",
            "claude-code",
            "--scope",
            "happy-path",
            "Decided: X stays synchronous.",
        ])
        .assert()
        .success();

    let envelope = parse_single_line_json(&assert.get_output().stdout);

    let metadata = &envelope["metadata"];
    assert_eq!(metadata["tool"], "engram");
    assert_eq!(metadata["command"], "engram memory remember");
    assert!(
        !metadata["version"]
            .as_str()
            .expect("version is a string")
            .is_empty(),
        "metadata.version must be non-empty"
    );

    let data = &envelope["data"];
    assert!(
        !data["id"].as_str().expect("data.id is a string").is_empty(),
        "data.id must be non-empty"
    );
    assert_eq!(data["agent"], "claude-code");
    assert_eq!(data["scope"], "happy-path");
    assert_eq!(data["role"], "note", "role defaults to note");
    assert_eq!(data["content"], "Decided: X stays synchronous.");
    let created_at = data["created_at"].as_str().expect("created_at is a string");
    assert!(
        created_at.ends_with('Z'),
        "created_at must be ISO 8601 UTC ending in Z, got {created_at}"
    );
}

#[test]
fn remember_reads_stdin_when_no_positional_content() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");

    let assert = engram(&db)
        .args(["remember", "--agent", "kimi", "--scope", "stdin-scope"])
        .write_stdin("piped through stdin")
        .assert()
        .success();

    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(envelope["data"]["content"], "piped through stdin");
    assert_eq!(envelope["data"]["agent"], "kimi");

    // The write is real: recall sees it.
    let data = recall_data(&db, "stdin-scope");
    assert_eq!(data.len(), 1);
    assert_eq!(data[0]["content"], "piped through stdin");
}

#[test]
fn remember_without_content_or_stdin_is_invalid_argument() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");

    let assert = engram(&db)
        .args(["remember", "--agent", "a", "--scope", "s"])
        .assert()
        .failure()
        .code(2);

    let err = parse_single_line_json(&assert.get_output().stderr);
    assert_eq!(err["error"]["code"], "INVALID_ARGUMENT");
    assert_eq!(err["error"]["exit_code"], 2);
    let hint = err["error"]["hint"]
        .as_str()
        .expect("error.hint is a string");
    assert!(!hint.is_empty(), "error.hint must be non-empty");
    let timestamp = err["error"]["timestamp"]
        .as_str()
        .expect("error.timestamp is a string");
    assert!(
        timestamp.ends_with('Z'),
        "error timestamp must be UTC, got {timestamp}"
    );
}

#[test]
fn remember_dry_run_validates_but_stores_nothing() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");

    let assert = engram(&db)
        .args([
            "remember",
            "--agent",
            "claude-code",
            "--scope",
            "dry-scope",
            "--dry-run",
            "would be stored",
        ])
        .assert()
        .success();

    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(envelope["metadata"]["dry_run"], true);
    let actions = envelope["data"]["actions"]
        .as_array()
        .expect("dry-run data.actions is an array");
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["action"], "remember");
    assert_eq!(actions[0]["scope"], "dry-scope");
    assert_eq!(actions[0]["content"], "would be stored");

    // Nothing reached the database.
    let data = recall_data(&db, "dry-scope");
    assert!(
        data.is_empty(),
        "dry run must not store anything, got {data:?}"
    );
}

#[test]
fn recall_is_chronological_and_honors_limit() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "chronology";

    remember(&db, "a", scope, "first");
    remember(&db, "a", scope, "second");
    remember(&db, "a", scope, "third");

    let data = recall_data(&db, scope);
    let contents: Vec<&str> = data
        .iter()
        .map(|m| m["content"].as_str().unwrap())
        .collect();
    assert_eq!(contents, ["first", "second", "third"]);

    let assert = engram(&db)
        .args(["recall", "--scope", scope, "--limit", "2"])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    let limited: Vec<&str> = envelope["data"]
        .as_array()
        .expect("recall data is an array")
        .iter()
        .map(|m| m["content"].as_str().unwrap())
        .collect();
    assert_eq!(
        limited,
        ["second", "third"],
        "--limit 2 keeps the most recent two, oldest first"
    );
}

#[test]
fn search_finds_matches_and_survives_operator_laden_queries() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "search-scope";

    remember(&db, "a", scope, "the reactor core is stable");
    remember(&db, "a", scope, "coolant pressure nominal");

    let assert = engram(&db)
        .args(["search", "reactor", "--scope", scope])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    let hits = envelope["data"]
        .as_array()
        .expect("search data is an array");
    assert_eq!(hits.len(), 1, "exactly one memory mentions the reactor");
    assert_eq!(hits[0]["content"], "the reactor core is stable");

    // FTS5 operator syntax must be neutralized by sanitization, not raise a
    // syntax error. "-x" needs the `--` escape so clap treats it as a
    // positional rather than a flag.
    for query in ["foo AND bar", "a:b", "core NEAR stable", "\"unbalanced"] {
        let assert = engram(&db).args(["search", query]).assert().success();
        let envelope = parse_single_line_json(&assert.get_output().stdout);
        assert!(
            envelope["data"].is_array(),
            "operator-laden query {query:?} must still yield a data array"
        );
    }
    let assert = engram(&db).args(["search", "--", "-x"]).assert().success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert!(envelope["data"].is_array());
}

#[test]
fn recall_format_jsonl_streams_metadata_then_records() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "jsonl-scope";

    remember(&db, "a", scope, "alpha");
    remember(&db, "a", scope, "beta");
    remember(&db, "a", scope, "gamma");

    let assert = engram(&db)
        .args(["--format", "jsonl", "recall", "--scope", scope])
        .assert()
        .success();

    let stdout = String::from_utf8(assert.get_output().stdout.clone()).expect("UTF-8");
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 4, "one metadata line plus one line per memory");

    let head: Value = serde_json::from_str(lines[0]).expect("first jsonl line is JSON");
    assert!(
        head["metadata"].is_object(),
        "first line carries the metadata envelope"
    );
    assert!(head["data"].is_null(), "first line has data: null");

    let expected = ["alpha", "beta", "gamma"];
    for (line, want) in lines[1..].iter().zip(expected) {
        let record: Value = serde_json::from_str(line).expect("record line is JSON");
        assert!(
            record.is_object(),
            "each subsequent line is one JSON object"
        );
        assert_eq!(record["content"], want);
        assert_eq!(record["scope"], scope);
    }
}

#[test]
fn recall_format_yaml_matches_the_json_envelope() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "yaml-scope";
    remember(&db, "a", scope, "Decided: yes\n- not a list\nkey: value");

    let run = |format: &str| {
        let output = engram(&db)
            .args(["--format", format, "recall", "--scope", scope])
            .assert()
            .success()
            .get_output()
            .clone();
        String::from_utf8(output.stdout).expect("UTF-8")
    };
    let yaml = run("yaml");
    let json: Value = serde_json::from_str(&run("json")).expect("json output");

    let docs = yaml_rust2::YamlLoader::load_from_str(&yaml)
        .unwrap_or_else(|e| panic!("--format yaml is not YAML ({e}):\n{yaml}"));
    let doc = &docs[0];
    let record = &doc["data"][0];
    assert_eq!(
        record["content"].as_str(),
        json["data"][0]["content"].as_str(),
        "content survives verbatim:\n{yaml}"
    );
    assert_eq!(record["id"].as_str(), json["data"][0]["id"].as_str());
    assert_eq!(doc["metadata"]["tool"].as_str(), Some("engram"));
}

#[test]
fn fields_keeps_only_the_listed_keys_in_every_format() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "fields-scope";
    remember(&db, "a", scope, "kept content");

    let json_out = engram(&db)
        .args([
            "--json",
            "--fields",
            "content,id",
            "recall",
            "--scope",
            scope,
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let json: Value = serde_json::from_slice(&json_out).expect("json");
    let record = json["data"][0].as_object().expect("record");
    let keys: Vec<&String> = record.keys().collect();
    assert_eq!(
        keys,
        ["content", "id"],
        "only the listed keys, in that order"
    );
    assert_eq!(record["content"], "kept content");
    assert_eq!(
        json["metadata"]["fields"],
        serde_json::json!(["content", "id"])
    );

    let csv_out = engram(&db)
        .args([
            "--format",
            "csv",
            "--fields",
            "content,id",
            "recall",
            "--scope",
            scope,
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let csv = String::from_utf8(csv_out).expect("UTF-8");
    assert_eq!(
        csv.lines().next(),
        Some("content,id"),
        "csv columns follow --fields"
    );

    // A listed field the first record lacks still gets its column.
    let csv_out = engram(&db)
        .args([
            "--format",
            "csv",
            "--fields",
            "id,superseded_by",
            "recall",
            "--scope",
            scope,
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let csv = String::from_utf8(csv_out).expect("UTF-8");
    assert_eq!(csv.lines().next(), Some("id,superseded_by"));
    assert!(
        csv.lines().nth(1).is_some_and(|row| row.ends_with(',')),
        "empty cell: {csv}"
    );

    engram(&db)
        .args([
            "--json",
            "--fields",
            "id,,content",
            "recall",
            "--scope",
            scope,
        ])
        .assert()
        .code(2);
}

#[test]
fn recall_format_csv_puts_rows_on_stdout_and_metadata_on_stderr() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "csv-scope";

    remember(&db, "a", scope, "row one");
    remember(&db, "a", scope, "row two");

    let assert = engram(&db)
        .args(["--format", "csv", "recall", "--scope", scope])
        .assert()
        .success();
    let output = assert.get_output();

    let stdout = String::from_utf8(output.stdout.clone()).expect("UTF-8");
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 3, "header plus one row per memory");

    let header: Vec<&str> = lines[0].split(',').collect();
    assert!(
        header.contains(&"id"),
        "csv header names the id column: {}",
        lines[0]
    );
    assert!(
        header.contains(&"content"),
        "csv header names the content column: {}",
        lines[0]
    );

    let metadata_line = parse_single_line_json(&output.stderr);
    assert!(
        metadata_line["metadata"].is_object(),
        "stderr carries the metadata envelope as one JSON line"
    );
    assert_eq!(metadata_line["metadata"]["tool"], "engram");
}

#[test]
fn rule_add_list_retire_round_trip() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "rules-e2e";

    // Add.
    let assert = engram(&db)
        .args([
            "rule",
            "add",
            "--id",
            "no-unwrap",
            "--scope",
            scope,
            "--agent",
            "tester",
            "Library code must not call unwrap.",
        ])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(envelope["data"]["created"], true);
    assert_eq!(envelope["data"]["rule"]["rule_id"], "no-unwrap");
    assert_eq!(envelope["data"]["rule"]["scope"], scope);
    assert_eq!(envelope["data"]["scope_origin"], "explicit");

    // List shows it active.
    let assert = engram(&db)
        .args(["rule", "list", "--scope", scope])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(envelope["data"]["count"], 1);
    assert_eq!(envelope["data"]["rules"][0]["rule_id"], "no-unwrap");
    assert_eq!(envelope["data"]["rules"][0]["retired"], false);

    // Retire tombstones it.
    let assert = engram(&db)
        .args(["rule", "retire", "--id", "no-unwrap", "--scope", scope])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(envelope["data"]["outcome"], "retired");

    // Gone from the default listing.
    let assert = engram(&db)
        .args(["rule", "list", "--scope", scope])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(envelope["data"]["count"], 0);

    // Retiring an unknown id is a real error: exit 3, NOT_FOUND.
    let assert = engram(&db)
        .args(["rule", "retire", "--id", "no-such-rule", "--scope", scope])
        .assert()
        .failure()
        .code(3);
    let err = parse_single_line_json(&assert.get_output().stderr);
    assert_eq!(err["error"]["code"], "NOT_FOUND");
    assert_eq!(err["error"]["exit_code"], 3);
}

#[test]
fn rule_sync_dry_run_writes_no_files() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "sync-scope";

    engram(&db)
        .args([
            "rule",
            "add",
            "--id",
            "keep-it-simple",
            "--scope",
            scope,
            "--agent",
            "tester",
            "Prefer the simple design.",
        ])
        .assert()
        .success();

    // Run from the temp dir: it has no .git, so the project root — and the
    // default AGENTS.md target — resolves there.
    let assert = engram(&db)
        .current_dir(tmp.path())
        .args(["rule", "sync", "--scope", scope, "--dry-run"])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(
        envelope["metadata"]["dry_run"], true,
        "envelope contract is uniform with remember --dry-run"
    );
    assert_eq!(envelope["data"]["dry_run"], true);
    assert_eq!(envelope["data"]["rule_count"], 1);
    let files = envelope["data"]["files"]
        .as_array()
        .expect("data.files is an array");
    assert_eq!(
        files.len(),
        1,
        "AGENTS.md is the sole default target (Standard §5.7); CLAUDE.md \
         receives the block through its @AGENTS.md import, so writing both \
         would deliver it twice and create two copies that can disagree"
    );
    assert_eq!(
        files[0]["path"].as_str().expect("file path is a string"),
        tmp.path().join("AGENTS.md").to_string_lossy(),
        "the default target is AGENTS.md, not CLAUDE.md"
    );
    for file in files {
        assert_eq!(file["dry_run"], true);
    }

    let missing = predicate::path::missing();
    assert!(
        missing.eval(&tmp.path().join("AGENTS.md")),
        "dry run must not create AGENTS.md"
    );
    assert!(
        missing.eval(&tmp.path().join("CLAUDE.md")),
        "CLAUDE.md is not a sync target at all (§5.7), dry run or not"
    );
}

#[test]
fn recall_budget_tokens_drops_the_oldest_and_reports_it() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "budget-scope";

    // Each 4-char memory estimates to 1 token (ceil(chars/4)).
    remember(&db, "a", scope, "aaaa");
    remember(&db, "a", scope, "bbbb");
    remember(&db, "a", scope, "cccc");

    let assert = engram(&db)
        .args(["recall", "--scope", scope, "--budget-tokens", "2"])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);

    let contents: Vec<&str> = envelope["data"]
        .as_array()
        .expect("recall data is an array")
        .iter()
        .map(|m| m["content"].as_str().unwrap())
        .collect();
    assert_eq!(
        contents,
        ["bbbb", "cccc"],
        "a 2-token budget keeps the newest two, still chronological"
    );

    let budget = &envelope["metadata"]["budget"];
    assert_eq!(budget["estimator"], "chars-div-4");
    assert_eq!(budget["included"], 2);
    assert_eq!(budget["dropped"], 1);
    assert!(
        !budget["dropped_ids"]
            .as_array()
            .expect("dropped_ids is an array")
            .is_empty(),
        "the dropped memory is named"
    );

    // Without --budget-tokens the envelope is byte-identical to before:
    // no budget field at all.
    let assert = engram(&db)
        .args(["recall", "--scope", scope])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert!(
        envelope["metadata"]["budget"].is_null(),
        "no budget requested, so none serialized"
    );
}

#[test]
fn context_assembles_rules_then_memories_with_a_budget_report() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "context-scope";

    engram(&db)
        .args([
            "rule",
            "add",
            "--id",
            "context-first",
            "--scope",
            scope,
            "--agent",
            "tester",
            "Load context at session start.",
        ])
        .assert()
        .success();
    remember(&db, "a", scope, "the reactor stays at 80 percent");
    remember(&db, "a", scope, "coolant loop two is offline");

    let assert = engram(&db)
        .args(["context", "--scope", scope])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);

    assert_eq!(envelope["metadata"]["command"], "engram context");
    assert!(
        envelope["metadata"]["budget"].is_object(),
        "metadata carries the budget report"
    );

    let data = &envelope["data"];
    assert_eq!(data["scope"], scope);
    assert_eq!(data["scope_origin"], "explicit");
    let rules = data["rules"].as_array().expect("data.rules is an array");
    assert_eq!(rules.len(), 1, "the recorded rule leads the block");
    assert_eq!(rules[0]["rule_id"], "context-first");
    let memories = data["memories"]
        .as_array()
        .expect("data.memories is an array");
    assert_eq!(memories.len(), 2, "both memories fit the default budget");
    assert_eq!(
        memories[0]["content"], "the reactor stays at 80 percent",
        "memories are presented chronologically"
    );
    assert!(data["budget"].is_object(), "data carries the report too");
}

#[test]
fn schema_and_describe_are_valid_json() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");

    let assert = engram(&db).arg("schema").assert().success();
    let schema = parse_json(&assert.get_output().stdout);
    assert!(
        schema["Memory"].is_object(),
        "schema exposes the Memory type"
    );
    assert!(schema["Rule"].is_object(), "schema exposes the Rule type");

    let assert = engram(&db).arg("describe").assert().success();
    let manifest = parse_json(&assert.get_output().stdout);
    assert_eq!(manifest["tool"], "engram");
    let formats = manifest["output"]["formats"]
        .as_array()
        .expect("describe .output.formats is an array");
    assert!(
        formats.iter().any(|f| f == "jsonl"),
        "describe must advertise jsonl, got {formats:?}"
    );
}

// --- M2: bi-temporal supersession ---------------------------------------

#[test]
fn supersede_round_trip_and_time_filters() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");

    let out = engram(&db)
        .args(["remember", "--agent", "a", "--scope", "s", "old truth"])
        .assert()
        .success();
    let a_id = parse_single_line_json(&out.get_output().stdout)["data"]["id"]
        .as_str()
        .expect("id")
        .to_string();

    // Supersede it.
    let out = engram(&db)
        .args([
            "remember",
            "--agent",
            "b",
            "--scope",
            "s",
            "--supersedes",
            &a_id,
            "new truth",
        ])
        .assert()
        .success();
    let env = parse_single_line_json(&out.get_output().stdout);
    assert_eq!(env["data"]["outcome"], "superseded");
    assert_eq!(env["data"]["superseded_id"], a_id.as_str());
    let b_id = env["data"]["memory"]["id"]
        .as_str()
        .expect("new id")
        .to_string();

    // Default recall: only the replacement.
    let out = engram(&db)
        .args(["recall", "--scope", "s"])
        .assert()
        .success();
    let mems = parse_single_line_json(&out.get_output().stdout)["data"].clone();
    let ids: Vec<&str> = mems
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![b_id.as_str()]);

    // Full history via --include-superseded; the old row carries the chain.
    let out = engram(&db)
        .args(["recall", "--scope", "s", "--include-superseded"])
        .assert()
        .success();
    let mems = parse_single_line_json(&out.get_output().stdout)["data"].clone();
    assert_eq!(mems.as_array().unwrap().len(), 2);
    let old = mems
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == a_id.as_str())
        .expect("old row");
    assert_eq!(old["superseded_by"], b_id.as_str());
    assert!(old["valid_to"].is_string());

    // Double supersede: conflict, exit 5.
    let out = engram(&db)
        .args([
            "remember",
            "--agent",
            "c",
            "--scope",
            "s",
            "--supersedes",
            &a_id,
            "competing",
        ])
        .assert()
        .failure()
        .code(5);
    let err = parse_single_line_json(&out.get_output().stderr);
    assert_eq!(err["error"]["code"], "CONFLICT");
    assert_eq!(err["error"]["exit_code"], 5);

    // Unknown target: exit 3.
    let out = engram(&db)
        .args([
            "remember",
            "--agent",
            "c",
            "--scope",
            "s",
            "--supersedes",
            "nope",
            "x",
        ])
        .assert()
        .failure()
        .code(3);
    let err = parse_single_line_json(&out.get_output().stderr);
    assert_eq!(err["error"]["code"], "NOT_FOUND");
}

#[test]
fn as_of_validates_and_conflicts_with_include_superseded() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");

    // Malformed timestamp: structured exit 2.
    let out = engram(&db)
        .args(["recall", "--scope", "s", "--as-of", "yesterday"])
        .assert()
        .failure()
        .code(2);
    let err = parse_single_line_json(&out.get_output().stderr);
    assert_eq!(err["error"]["code"], "INVALID_ARGUMENT");

    // clap enforces mutual exclusion (usage error, exit 2).
    engram(&db)
        .args([
            "recall",
            "--scope",
            "s",
            "--as-of",
            "2026-08-01T00:00:00Z",
            "--include-superseded",
        ])
        .assert()
        .failure()
        .code(2);
}

// --- M3: vector feature gates -------------------------------------------

/// `engram index` always parses, and always refuses with a structured exit-2
/// error when it cannot run: in a default build because the vector feature
/// is compiled out, in a vector build because this hermetic environment
/// resolves no model. Either way the refusal is INVALID_ARGUMENT with a
/// non-empty hint — never a panic, never a silent success.
#[test]
fn index_without_a_usable_model_is_invalid_argument() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");

    let assert = engram(&db).arg("index").assert().failure().code(2);
    let err = parse_single_line_json(&assert.get_output().stderr);
    assert_eq!(err["error"]["code"], "INVALID_ARGUMENT");
    let hint = err["error"]["hint"].as_str().expect("hint is a string");
    assert!(!hint.is_empty(), "the refusal explains the next step");
    if cfg!(feature = "vector") {
        assert!(
            hint.contains("--model-path") && hint.contains("ENGRAM_MODEL"),
            "the vector build explains the model cascade: {hint}"
        );
    } else {
        assert!(
            hint.contains("--features vector"),
            "the default build names the missing feature: {hint}"
        );
    }
}

/// `--mode fts` always works; `--mode hybrid` without its prerequisites is a
/// structured exit-2 error in every build (missing feature, missing model,
/// or nothing indexed — this hermetic environment guarantees at least one).
#[test]
fn search_mode_flag_gates_hybrid_and_keeps_fts_available() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    remember(&db, "a", "mode-scope", "the antenna is aligned");

    let assert = engram(&db)
        .args([
            "search",
            "antenna",
            "--scope",
            "mode-scope",
            "--mode",
            "fts",
        ])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(envelope["data"].as_array().map(Vec::len), Some(1));

    let assert = engram(&db)
        .args(["search", "antenna", "--mode", "hybrid"])
        .assert()
        .failure()
        .code(2);
    let err = parse_single_line_json(&assert.get_output().stderr);
    assert_eq!(err["error"]["code"], "INVALID_ARGUMENT");
    assert!(
        !err["error"]["hint"].as_str().expect("hint").is_empty(),
        "the refusal explains what is missing"
    );
}

/// The capability manifest advertises the index command and the vector
/// posture, including whether this binary was built with the feature.
#[test]
fn describe_advertises_index_and_the_vector_posture() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let assert = engram(&db).arg("describe").assert().success();
    let manifest = parse_json(&assert.get_output().stdout);
    let commands = manifest["commands"]
        .as_array()
        .expect("describe .commands is an array");
    assert!(
        commands.iter().any(|c| c == "index"),
        "describe must advertise index, got {commands:?}"
    );
    assert_eq!(
        manifest["vector"]["feature_enabled"],
        cfg!(feature = "vector"),
        "feature_enabled reflects the build"
    );
    assert!(
        manifest["vector"]["model_cascade"].is_array(),
        "the model cascade is machine-readable"
    );
}

/// Full local end-to-end: index a scope with a real Model2Vec model, then
/// search it in hybrid mode. Needs a model on disk, which CI runners and
/// most dev machines do not have — run explicitly with
/// `ENGRAM_TEST_MODEL=/path/to/model cargo test --features vector -- --ignored`.
#[cfg(feature = "vector")]
#[test]
#[ignore = "needs a local model2vec model (set ENGRAM_TEST_MODEL to its directory)"]
fn index_then_hybrid_search_with_a_real_model() {
    let model = std::env::var("ENGRAM_TEST_MODEL")
        .expect("set ENGRAM_TEST_MODEL to a Model2Vec model directory");
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "e2e-hybrid";

    remember(&db, "a", scope, "the launch window opens at dawn");
    remember(&db, "a", scope, "liftoff begins when the sun rises");

    let assert = engram(&db)
        .args(["--model-path", &model, "index", "--scope", scope])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(envelope["data"]["indexed"], 2);
    assert_eq!(envelope["data"]["remaining"], 0);
    assert!(envelope["data"]["dim"].as_u64().is_some_and(|d| d > 0));

    let assert = engram(&db)
        .args([
            "--model-path",
            &model,
            "search",
            "launch",
            "--scope",
            scope,
            "--mode",
            "hybrid",
        ])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    let hits = envelope["data"].as_array().expect("data is an array");
    assert!(
        !hits.is_empty(),
        "hybrid search returns results: {envelope}"
    );
}

#[test]
fn rule_purge_deletes_tombstones_only_and_needs_consent() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "purge-scope";

    engram(&db)
        .args([
            "rule",
            "add",
            "--id",
            "doomed",
            "--scope",
            scope,
            "Temporary policy.",
        ])
        .assert()
        .success();

    // Active rule: refused.
    engram(&db)
        .args(["rule", "purge", "--id", "doomed", "--scope", scope, "--yes"])
        .assert()
        .failure()
        .code(2);

    engram(&db)
        .args(["rule", "retire", "--id", "doomed", "--scope", scope])
        .assert()
        .success();

    // No --yes: refused with the full invocation in the hint.
    let out = engram(&db)
        .args(["rule", "purge", "--id", "doomed", "--scope", scope])
        .assert()
        .failure()
        .code(2);
    let err = parse_single_line_json(&out.get_output().stderr);
    assert!(err["error"]["hint"].as_str().unwrap().contains("--yes"));

    // Dry run: previewed, not deleted.
    let out = engram(&db)
        .args([
            "rule",
            "purge",
            "--id",
            "doomed",
            "--scope",
            scope,
            "--dry-run",
        ])
        .assert()
        .success();
    let env = parse_single_line_json(&out.get_output().stdout);
    assert_eq!(env["metadata"]["dry_run"], true);
    assert_eq!(env["data"]["actions"][0]["action"], "purge-rule");

    // Real purge.
    let out = engram(&db)
        .args(["rule", "purge", "--id", "doomed", "--scope", scope, "--yes"])
        .assert()
        .success();
    assert_eq!(
        parse_single_line_json(&out.get_output().stdout)["data"]["outcome"],
        "purged"
    );

    // Gone even from the tombstone view; unknown id now exits 3.
    let out = engram(&db)
        .args(["rule", "list", "--scope", scope, "--include-retired"])
        .assert()
        .success();
    assert_eq!(
        parse_single_line_json(&out.get_output().stdout)["data"]["count"],
        0
    );
    engram(&db)
        .args(["rule", "purge", "--id", "doomed", "--scope", scope, "--yes"])
        .assert()
        .failure()
        .code(3);
}

// --- M4: extracted-fact index --------------------------------------------

/// `consolidate` with no phase flag is a structured refusal, not a no-op:
/// the hint names every available phase.
#[test]
fn consolidate_without_a_phase_flag_is_invalid_argument() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");

    let assert = engram(&db).arg("consolidate").assert().failure().code(2);
    let err = parse_single_line_json(&assert.get_output().stderr);
    assert_eq!(err["error"]["code"], "INVALID_ARGUMENT");
    assert_eq!(err["error"]["exit_code"], 2);
    let hint = err["error"]["hint"].as_str().expect("hint is a string");
    for phase in ["--extract", "--dedup", "--report"] {
        assert!(hint.contains(phase), "the hint names phase {phase}: {hint}");
    }
}

/// `--dry-run` reports the full extraction outcome without persisting it:
/// the subsequent real run writes exactly what the dry run predicted.
#[test]
fn consolidate_extract_dry_run_counts_without_writing() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "facts-dry";

    remember(
        &db,
        "a",
        scope,
        "Decided: the flange protocol stays synchronous.",
    );
    remember(&db, "a", scope, "plain chatter with no marker anywhere");

    let assert = engram(&db)
        .args(["consolidate", "--extract", "--scope", scope, "--dry-run"])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(envelope["metadata"]["dry_run"], true);
    let extract = &envelope["data"]["extract"];
    assert_eq!(extract["scanned"], 2);
    assert_eq!(extract["memories_with_facts"], 1);
    assert_eq!(extract["facts_written"], 1);
    assert!(
        envelope["data"]["dedup"].is_null() && envelope["data"]["report"].is_null(),
        "phases that did not run are absent from the data"
    );

    // Nothing was persisted: the real run still writes the same count (a
    // fact already on disk would have been an upsert either way, but the
    // channel proves absence below too).
    let assert = engram(&db)
        .args(["consolidate", "--extract", "--scope", scope])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert!(
        envelope["metadata"]["dry_run"].is_null(),
        "no dry_run marker on a real run"
    );
    assert_eq!(envelope["data"]["extract"]["facts_written"], 1);
}

/// Deterministic ids make re-extraction an upsert: the same report on every
/// run, and no growth in what retrieval sees.
#[test]
fn consolidate_extract_is_idempotent() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "facts-idem";

    remember(
        &db,
        "a",
        scope,
        "Decided: use the zeta coupling.\nTODO inspect the zeta coupling weld",
    );
    remember(&db, "a", scope, "no markers in this one");

    let run = |db: &Path| -> Value {
        let assert = engram(db)
            .args(["consolidate", "--extract", "--scope", scope])
            .assert()
            .success();
        parse_single_line_json(&assert.get_output().stdout)["data"]["extract"].clone()
    };
    let first = run(&db);
    assert_eq!(first["scanned"], 2);
    assert_eq!(first["memories_with_facts"], 1);
    assert_eq!(first["facts_written"], 2);

    let second = run(&db);
    assert_eq!(
        second["facts_written"], first["facts_written"],
        "re-extraction rewrites the same rows, it does not accumulate"
    );
    assert_eq!(second["scanned"], first["scanned"]);
}

/// After extraction, a `context --query` in marker phrasing surfaces the
/// decision memory and reports the facts channel in the budget metadata.
#[test]
fn context_query_surfaces_the_facts_channel_after_extraction() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "facts-ctx";

    remember(
        &db,
        "a",
        scope,
        "Decided: adopt the flange protocol for docking.",
    );
    remember(&db, "a", scope, "ordinary chatter about the weather");

    // Before extraction the channel exists but is empty.
    let assert = engram(&db)
        .args(["context", "--scope", scope, "--query", "flange protocol"])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(envelope["metadata"]["budget"]["channels"]["facts"], 0);

    engram(&db)
        .args(["consolidate", "--extract", "--scope", scope])
        .assert()
        .success();

    let assert = engram(&db)
        .args(["context", "--scope", scope, "--query", "flange protocol"])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(
        envelope["metadata"]["budget"]["channels"]["facts"], 1,
        "the extracted fact's parent is a facts-channel candidate"
    );
    let memories = envelope["data"]["memories"]
        .as_array()
        .expect("data.memories is an array");
    assert!(
        memories
            .iter()
            .any(|m| m["content"] == "Decided: adopt the flange protocol for docking."),
        "the decision memory is in the assembled context: {memories:?}"
    );
}

// --- M5: idle consolidation + decay ---------------------------------------

/// `--dedup` without `--yes` names the duplicate group but changes nothing;
/// `--dedup --yes` supersedes the older copies (never deletes), and a second
/// run finds nothing — the losers are no longer Current.
#[test]
fn consolidate_dedup_reports_then_supersedes_with_yes_idempotently() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "dedup-cli";

    // Two copies distinct only in case/whitespace, plus a bystander.
    let older = remember(
        &db,
        "a",
        scope,
        "Decided: torque stays at five newton meters.",
    );
    let older_id = older["data"]["id"].as_str().expect("id").to_string();
    let newer = remember(
        &db,
        "a",
        scope,
        "  decided:   TORQUE stays at five newton meters.  ",
    );
    let newer_id = newer["data"]["id"].as_str().expect("id").to_string();
    remember(&db, "a", scope, "unrelated bystander memory");

    // Report-only: the group is named; every row stays Current.
    let assert = engram(&db)
        .args(["consolidate", "--dedup", "--scope", scope])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    let dedup = &envelope["data"]["dedup"];
    assert_eq!(dedup["applied"], false);
    assert_eq!(dedup["superseded"], 0);
    let groups = dedup["groups"].as_array().expect("groups is an array");
    assert_eq!(groups.len(), 1);
    assert_eq!(
        groups[0]["winner"],
        newer_id.as_str(),
        "the newest row wins"
    );
    assert_eq!(groups[0]["losers"][0], older_id.as_str());
    assert_eq!(
        recall_data(&db, scope).len(),
        3,
        "report-only leaves every row Current"
    );

    // --yes: the loser is superseded by the winner. Never deleted.
    let assert = engram(&db)
        .args(["consolidate", "--dedup", "--scope", scope, "--yes"])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(envelope["data"]["dedup"]["applied"], true);
    assert_eq!(envelope["data"]["dedup"]["superseded"], 1);
    let current = recall_data(&db, scope);
    assert_eq!(current.len(), 2, "the loser left the Current view");
    assert!(current.iter().all(|m| m["id"] != older_id.as_str()));

    // The full history keeps the loser, chained to the winner.
    let assert = engram(&db)
        .args(["recall", "--scope", scope, "--include-superseded"])
        .assert()
        .success();
    let all = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    let loser_row = all
        .as_array()
        .expect("array")
        .iter()
        .find(|m| m["id"] == older_id.as_str())
        .expect("the superseded row survives")
        .clone();
    assert_eq!(loser_row["superseded_by"], newer_id.as_str());
    assert!(loser_row["valid_to"].is_string());

    // Idempotent: nothing left to find.
    let assert = engram(&db)
        .args(["consolidate", "--dedup", "--scope", scope, "--yes"])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(
        envelope["data"]["dedup"]["groups"].as_array().map(Vec::len),
        Some(0),
        "a second run finds nothing"
    );
    assert_eq!(envelope["data"]["dedup"]["superseded"], 0);
}

/// `--report` returns both sections — contradiction pairs and decay
/// candidates — and is always read-only.
#[test]
fn consolidate_report_returns_contradictions_and_decay() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "report-cli";

    remember(
        &db,
        "a",
        scope,
        "the deploy pipeline uses docker for builds",
    );
    let negated = remember(
        &db,
        "a",
        scope,
        "the deploy pipeline does not use docker for builds",
    );
    let negated_id = negated["data"]["id"].as_str().expect("id");

    let assert = engram(&db)
        .args(["consolidate", "--report", "--scope", scope])
        .assert()
        .success();
    let envelope = parse_single_line_json(&assert.get_output().stdout);
    let report = &envelope["data"]["report"];

    let contradictions = report["contradictions"]
        .as_array()
        .expect("contradictions is an array");
    assert_eq!(contradictions.len(), 1, "{contradictions:?}");
    assert_eq!(contradictions[0]["negated"], negated_id);
    assert!(contradictions[0]["jaccard"].as_f64().expect("jaccard") >= 0.5);

    let decay = report["decay"].as_array().expect("decay is an array");
    assert_eq!(decay.len(), 2, "both memories are scored");
    for candidate in decay {
        assert!(candidate["staleness"].is_number());
        assert!(candidate["access_count"].is_number());
        assert!(candidate["age_days"].is_number());
    }
    // The report itself is read-only: both rows are still Current.
    assert_eq!(recall_data(&db, scope).len(), 2);
}

/// `--no-track` keeps reads from bumping access counters; a tracked read
/// bumps them — observable through the decay report's `access_count`. The
/// serialized memories never carry the access columns either way.
#[test]
fn no_track_recall_leaves_access_counts_untouched() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let scope = "no-track-cli";

    remember(&db, "a", scope, "the audited memory");

    // Audited read: no bump.
    let assert = engram(&db)
        .args(["--no-track", "recall", "--scope", scope])
        .assert()
        .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    let row = &data.as_array().expect("array")[0];
    assert!(
        row.get("access_count").is_none() && row.get("last_accessed_at").is_none(),
        "access columns are internal and never serialized: {row}"
    );

    let access_count = |db: &Path| -> i64 {
        let assert = engram(db)
            .args(["consolidate", "--report", "--scope", scope])
            .assert()
            .success();
        parse_single_line_json(&assert.get_output().stdout)["data"]["report"]["decay"][0]
            ["access_count"]
            .as_i64()
            .expect("access_count")
    };
    assert_eq!(access_count(&db), 0, "--no-track left the counter at 0");

    // Tracked read: bumps once. (consolidate --report itself never tracks —
    // it is analysis, not retrieval — so the counter is stable across the
    // probe calls.)
    engram(&db)
        .args(["recall", "--scope", scope])
        .assert()
        .success();
    assert_eq!(access_count(&db), 1, "a tracked recall bumps once");
}

/// The capability manifest advertises the consolidate phases and the
/// access-tracking posture.
#[test]
fn describe_advertises_consolidate_phases_and_access_tracking() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let assert = engram(&db).arg("describe").assert().success();
    let manifest = parse_json(&assert.get_output().stdout);

    let phases = manifest["consolidate"]["phases"]
        .as_array()
        .expect("consolidate.phases is an array");
    for phase in ["extract", "dedup", "report"] {
        assert!(
            phases.iter().any(|p| p == phase),
            "phases must include {phase}: {phases:?}"
        );
    }
    assert_eq!(manifest["consolidate"]["cli_only"], true);

    let tracking = &manifest["access_tracking"];
    let columns = tracking["columns"]
        .as_array()
        .expect("access_tracking.columns is an array");
    assert!(columns.iter().any(|c| c == "access_count"));
    assert!(columns.iter().any(|c| c == "last_accessed_at"));
    assert_eq!(tracking["opt_out"], "--no-track (CLI)");
}

// ---------------------------------------------------------------- save-chat

/// Creates a project directory that is its own git root.
///
/// Pinning the root is not decoration. `find_git_root` walks *up* from the
/// project, so without a marker a test's "project root" is whatever ancestor of
/// the tempdir happens to contain a `.git`. On a machine with an empty
/// `/tmp/.git`, that root is `/tmp` — and the suite then writes `chat/` and
/// edits `.gitignore` there instead of inside its own tempdir. A test must not
/// depend on whether the developer's `/tmp` looks like a repository.
fn pinned_project(tmp: &TempDir) -> std::path::PathBuf {
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&project).expect("create project dir");
    std::fs::write(project.join(".git"), "gitdir: elsewhere\n").expect("pin the git root");
    project
}

/// A `save-chat` invocation rooted at `project`, so scope resolution walks up
/// from a scratch directory instead of the crate's own git tree — the command
/// writes `chat/` and `.gitignore` at whatever root it resolves.
fn save_chat(db: &Path, project: &Path, args: &[&str]) -> Command {
    let mut cmd = engram(db);
    cmd.current_dir(project);
    cmd.arg("save-chat");
    cmd.args(args);
    cmd
}

/// The defect this rewrite exists to fix: `save-chat` used to append by
/// stripping the trailing `@bye` and re-emitting the entire history, so every
/// re-run duplicated every message and grew the file without bound.
#[test]
fn save_chat_twice_is_byte_identical() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let project = pinned_project(&tmp);
    let scope = "archive-idempotent";

    remember(&db, "a", scope, "the first message");
    remember(&db, "b", scope, "the second message");

    let first = save_chat(
        &db,
        &project,
        &[
            "--scope",
            scope,
            "--file",
            "archive.texi",
            "--model",
            "opus-5",
        ],
    )
    .assert()
    .success();
    let first_json = parse_single_line_json(&first.get_output().stdout);
    assert_eq!(first_json["data"]["file"]["outcome"], "created");
    assert_eq!(first_json["data"]["messages_saved"], 2);
    assert_eq!(first_json["metadata"]["command"], "engram save-chat");

    let path = project.join("archive.texi");
    let after_first = std::fs::read(&path).expect("archive written");

    let second = save_chat(
        &db,
        &project,
        &[
            "--scope",
            scope,
            "--file",
            "archive.texi",
            "--model",
            "opus-5",
        ],
    )
    .assert()
    .success();
    let second_json = parse_single_line_json(&second.get_output().stdout);
    assert_eq!(
        second_json["data"]["file"]["outcome"], "unchanged",
        "an unchanged scope must not rewrite the archive"
    );

    let after_second = std::fs::read(&path).expect("archive still there");
    assert_eq!(
        after_first, after_second,
        "re-running save-chat must be byte-identical"
    );

    let text = String::from_utf8(after_second).expect("archive is UTF-8");
    assert_eq!(
        text.matches("the first message").count(),
        1,
        "message duplicated across runs: {text}"
    );
    assert_eq!(text.matches("@bye").count(), 1);
    assert!(text.contains("@documentencoding UTF-8"));
}

/// An archive is a transcript. Rules travel through `rule sync`, and used to
/// leak in because `save-chat` read through `recall`, which returns them.
#[test]
fn save_chat_excludes_rule_rows() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let project = pinned_project(&tmp);
    let scope = "archive-rules";

    remember(&db, "a", scope, "an ordinary message");
    engram(&db)
        .args([
            "rule",
            "add",
            "--id",
            "never-archive-me",
            "--scope",
            scope,
            "--agent",
            "test",
            "this rule text must not reach the archive",
        ])
        .assert()
        .success();

    let assert = save_chat(&db, &project, &["--scope", scope, "--file", "archive.texi"])
        .assert()
        .success();
    assert_eq!(
        parse_single_line_json(&assert.get_output().stdout)["data"]["messages_saved"],
        1
    );

    let text = std::fs::read_to_string(project.join("archive.texi")).expect("archive written");
    assert!(text.contains("an ordinary message"));
    assert!(
        !text.contains("this rule text must not reach the archive"),
        "rule row leaked into the archive: {text}"
    );
}

/// Archiving is not reading. Exporting through `recall` used to bump every
/// exported row's counter, making the whole scope look freshly used to the
/// decay report.
#[test]
fn save_chat_does_not_bump_access_counts() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let project = pinned_project(&tmp);
    let scope = "archive-untracked";

    remember(&db, "a", scope, "the archived memory");

    let access_count = || -> i64 {
        let assert = engram(&db)
            .args(["consolidate", "--report", "--scope", scope])
            .assert()
            .success();
        parse_single_line_json(&assert.get_output().stdout)["data"]["report"]["decay"][0]
            ["access_count"]
            .as_i64()
            .expect("access_count")
    };
    assert_eq!(access_count(), 0);

    save_chat(&db, &project, &["--scope", scope, "--file", "archive.texi"])
        .assert()
        .success();

    assert_eq!(
        access_count(),
        0,
        "exporting must not touch the decay signal"
    );
}

#[test]
fn save_chat_dry_run_writes_no_files() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let project = pinned_project(&tmp);
    let scope = "archive-dry-run";

    remember(&db, "a", scope, "a message");

    let assert = save_chat(
        &db,
        &project,
        &["--scope", scope, "--file", "archive.texi", "--dry-run"],
    )
    .assert()
    .success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(json["data"]["file"]["outcome"], "created");
    assert_eq!(json["data"]["file"]["dry_run"], true);
    assert_eq!(json["metadata"]["dry_run"], true);

    assert!(predicate::path::missing().eval(&project.join("archive.texi")));
    assert!(predicate::path::missing().eval(&project.join(".gitignore")));
}

/// `--file` is relative to the resolved project root, not the process cwd, so
/// the same command from a subdirectory targets the same file.
#[test]
fn save_chat_resolves_relative_file_against_the_project_root() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let project = tmp.path().join("project");
    let nested = project.join("deep").join("nested");
    std::fs::create_dir_all(&nested).expect("create nested dir");
    // A `.git` marker makes `project` the resolved root from anywhere below.
    std::fs::write(project.join(".git"), "gitdir: elsewhere\n").expect("write .git marker");
    let scope = "archive-root";

    remember(&db, "a", scope, "a message");

    let assert = save_chat(&db, &nested, &["--scope", scope, "--file", "archive.texi"])
        .assert()
        .success();
    let json = parse_single_line_json(&assert.get_output().stdout);

    assert_eq!(
        json["data"]["root"].as_str().expect("root"),
        project.to_string_lossy()
    );
    assert!(
        project.join("archive.texi").exists(),
        "archive must land at the project root, not the cwd"
    );
    assert!(predicate::path::missing().eval(&nested.join("archive.texi")));

    // `chat/` is gitignored at the root, once, and reported rather than
    // written silently. The report names engram as the actor and the file as
    // the object: a bare `gitignore_updated: false` read as a failure.
    let gi = &json["data"]["gitignore"];
    assert_eq!(gi["action"], "added");
    assert_eq!(gi["entry"], "chat/");
    assert_eq!(
        gi["path"].as_str().expect("path"),
        project.join(".gitignore").to_string_lossy()
    );
    let detail = gi["detail"].as_str().expect("detail");
    assert!(detail.starts_with("engram "), "{detail}");
    assert!(detail.contains(".gitignore"), "{detail}");
    let ignored = std::fs::read_to_string(project.join(".gitignore")).expect("gitignore written");
    assert_eq!(ignored.matches("chat/").count(), 1);
}

/// The three `.gitignore` outcomes are distinguishable, and only one of them
/// writes. The replaced boolean reported `true` for a dry run, claiming an
/// update that never happened, and `false` for "already ignored", which read
/// as a failure rather than as the no-op it is.
#[test]
fn save_chat_reports_each_gitignore_outcome_distinctly() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let project = pinned_project(&tmp);
    std::fs::write(project.join(".git"), "gitdir: elsewhere\n").expect("write .git marker");
    let scope = "gitignore-outcomes";
    remember(&db, "a", scope, "a message");

    let action = |args: &[&str]| -> (String, String) {
        let assert = save_chat(&db, &project, args).assert().success();
        let json = parse_single_line_json(&assert.get_output().stdout);
        let gi = &json["data"]["gitignore"];
        (
            gi["action"].as_str().expect("action").to_string(),
            gi["detail"].as_str().expect("detail").to_string(),
        )
    };

    // Dry run: reported as would-add, and nothing is written.
    let (act, detail) = action(&["--scope", scope, "--file", "a.texi", "--dry-run"]);
    assert_eq!(act, "would-add");
    assert!(detail.contains("dry run"), "{detail}");
    assert!(predicate::path::missing().eval(&project.join(".gitignore")));

    // First real run: added.
    let (act, detail) = action(&["--scope", scope, "--file", "a.texi"]);
    assert_eq!(act, "added");
    assert!(detail.starts_with("engram added"), "{detail}");

    // Second run: already ignored, no second entry.
    let (act, detail) = action(&["--scope", scope, "--file", "a.texi"]);
    assert_eq!(act, "already-ignored");
    assert!(detail.contains("already ignored"), "{detail}");
    let ignored = std::fs::read_to_string(project.join(".gitignore")).expect("read");
    assert_eq!(ignored.matches("chat/").count(), 1);
}

/// The archive must be a *valid* Texinfo document, not merely Texinfo-shaped.
/// Skipped when `makeinfo` is not installed; the render-level invariants are
/// covered unconditionally by the unit tests in `main.rs`.
#[test]
fn save_chat_output_compiles_under_makeinfo() {
    let Ok(makeinfo) = which_makeinfo() else {
        eprintln!("skipping: makeinfo not on PATH");
        return;
    };

    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let project = pinned_project(&tmp);
    let scope = "archive-makeinfo";

    // Exercise the escaping and the encoding declaration together: markup
    // characters and non-ASCII are exactly what a real transcript carries.
    remember(&db, "a", scope, "braces {here}, an @ sign, café, 日本語");
    remember(&db, "b", scope, "a second message");

    save_chat(&db, &project, &["--scope", scope, "--file", "archive.texi"])
        .assert()
        .success();

    let out = std::process::Command::new(makeinfo)
        .arg("--no-split")
        .arg("-o")
        .arg(project.join("archive.info"))
        .arg(project.join("archive.texi"))
        .output()
        .expect("run makeinfo");

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "makeinfo rejected the archive:\n{stderr}"
    );
    assert!(
        stderr.trim().is_empty(),
        "makeinfo emitted warnings:\n{stderr}"
    );
}

fn which_makeinfo() -> Result<std::path::PathBuf, ()> {
    let path = std::env::var_os("PATH").ok_or(())?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("makeinfo"))
        .find(|candidate| candidate.is_file())
        .ok_or(())
}

// ------------------------------------------------------------------- ingest

/// Plants the synthetic Claude Code fixture where the reader will look for a
/// session belonging to `project`, inside a fake `$HOME`.
///
/// The directory name is produced by mangling `project` forward — `/` becomes
/// `-`, case preserved — exactly as the reader does. Nothing here reverses a
/// mangled name, because that mapping does not exist.
/// Mangles a path the way the harness does, for planting a fake transcript.
///
/// This must mirror `transcript::mangle_cwd` exactly: every character outside
/// `[A-Za-z0-9_-]` becomes `-`. Replacing only `/` is not equivalent, and the
/// difference bites here in particular — a `TempDir` path contains `.tmpXXXX`,
/// so a test that planted with the old rule would write a directory the reader
/// no longer looks in, and every ingest test would fail for a reason that has
/// nothing to do with what it is testing.
fn mangle_like_the_harness(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

fn plant_claude_transcript(home: &Path, project: &Path, session_id: &str) -> std::path::PathBuf {
    let mangled = mangle_like_the_harness(project);
    let dir = home.join(".claude").join("projects").join(mangled);
    std::fs::create_dir_all(&dir).expect("create fake projects dir");
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/transcripts/claude-code/session-basic.jsonl");
    let dest = dir.join(format!("{session_id}.jsonl"));
    std::fs::copy(&src, &dest).expect("copy fixture into the fake home");
    dest
}

/// An `engram ingest` invocation against a fake `$HOME` and project root.
fn ingest(db: &Path, home: &Path, project: &Path, args: &[&str]) -> Command {
    let mut cmd = engram(db);
    cmd.env("HOME", home);
    cmd.current_dir(project);
    cmd.arg("ingest");
    cmd.args(args);
    cmd
}

/// Builds a fake home + project pair inside one tempdir.
fn ingest_fixture(tmp: &TempDir) -> (std::path::PathBuf, std::path::PathBuf) {
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home");
    (home, pinned_project(tmp))
}

#[test]
fn ingest_dry_run_reports_the_filter_histogram_and_writes_nothing() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_claude_transcript(&home, &project, "session-basic");

    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "claude-code", "--scope", "ing", "--dry-run"],
    )
    .assert()
    .success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    let data = &json["data"];

    assert_eq!(json["metadata"]["command"], "engram ingest");
    assert_eq!(json["metadata"]["dry_run"], true);
    assert_eq!(data["harness"], "claude-code");

    // Four real turns survive: two user messages and two assistant replies.
    // Everything else in the fixture is machinery.
    assert_eq!(data["inserted"], 4, "unexpected turn count: {data}");

    let filtered = &data["filtered"];
    assert_eq!(filtered["thinking"], 1);
    assert_eq!(filtered["tool_use"], 1);
    assert_eq!(filtered["tool_result"], 1);
    assert_eq!(filtered["meta"], 1);
    assert_eq!(filtered["sidechain"], 1);
    assert_eq!(filtered["command_synthetic"], 2);
    // Recognized machinery, counted rather than mistaken for conversation.
    // Pinned because the number is what distinguishes "engram knows this
    // record and skipped it" from "engram has never seen it": a type that
    // falls out of the allowlist moves from here into `unknown_record`, and
    // only a count catches that.
    assert_eq!(filtered["non_message"], 7);
    // The early-warning signal for a transcript-format change. Exactly one —
    // the fixture's deliberately-unknown record. `atis-latch` and `cost-state`
    // are in the fixture too and must *not* land here; they did, 189 times, in
    // a real session before they were allowlisted.
    assert_eq!(filtered["unknown_record"], 1);

    // Nothing was stored.
    let assert = engram(&db)
        .args(["recall", "--scope", "ing"])
        .assert()
        .success();
    let rows = parse_single_line_json(&assert.get_output().stdout)["data"]
        .as_array()
        .expect("array")
        .len();
    assert_eq!(rows, 0, "--dry-run must not write");
}

#[test]
fn ingest_stores_turns_and_is_idempotent() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_claude_transcript(&home, &project, "session-basic");

    let args = ["--harness", "claude-code", "--scope", "ing"];
    let assert = ingest(&db, &home, &project, &args).assert().success();
    let first = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(first["data"]["inserted"], 4);
    assert_eq!(first["data"]["skipped_existing"], 0);

    // Re-ingesting the same session inserts nothing: the id is a pure
    // function of (harness, session, record).
    let assert = ingest(&db, &home, &project, &args).assert().success();
    let second = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(second["data"]["inserted"], 0, "re-ingest must be a no-op");
    assert_eq!(second["data"]["skipped_existing"], 4);

    let rows = recall_data(&db, "ing");
    assert_eq!(rows.len(), 4, "still four rows after two ingests");

    // Roles the schema has always declared and nothing ever wrote until now.
    let roles: Vec<&str> = rows
        .iter()
        .map(|r| r["role"].as_str().expect("role"))
        .collect();
    assert_eq!(roles, ["user", "assistant", "user", "assistant"]);
    assert!(rows.iter().all(|r| r["agent"] == "claude-code"));

    // Chronological, from the transcript's own timestamps — not the wall
    // clock, which would collapse the conversation into one instant.
    let times: Vec<&str> = rows
        .iter()
        .map(|r| r["created_at"].as_str().expect("created_at"))
        .collect();
    assert_eq!(times[0], "2026-08-01T10:01:00Z");
    assert_eq!(times[3], "2026-08-01T10:05:00Z");
    let mut sorted = times.clone();
    sorted.sort_unstable();
    assert_eq!(times, sorted, "turns must be stored in reading order");
}

/// The two exclusions that make ingest safe to point at a shared database.
#[test]
fn ingest_excludes_tool_payloads_and_redacts_credentials() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_claude_transcript(&home, &project, "session-basic");

    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "claude-code", "--scope", "ing"],
    )
    .assert()
    .success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(json["data"]["redactions"]["github-token"], 1);

    let all: String = recall_data(&db, "ing")
        .iter()
        .map(|r| r["content"].as_str().expect("content").to_string())
        .collect::<Vec<_>>()
        .join("\n");

    // Tool payloads never enter: that is where file contents and command
    // output live.
    assert!(!all.contains("hunter2"), "tool payload leaked: {all}");
    assert!(
        !all.contains("AWS_SECRET_ACCESS_KEY"),
        "tool payload leaked: {all}"
    );
    // Thinking never enters by default.
    assert!(
        !all.contains("internal deliberation"),
        "thinking leaked: {all}"
    );
    // Credentials in prose are replaced.
    assert!(!all.contains("ghp_AAAA"), "credential leaked: {all}");
    assert!(all.contains("[redacted:github-token]"));
    // Injected harness context is not a participant's words.
    assert!(
        !all.contains("injected context"),
        "system-reminder leaked: {all}"
    );
    // ANSI escapes are stripped but the surrounding words survive.
    assert!(
        all.contains("Should the reader stream line by line?"),
        "got: {all}"
    );
    // Real prose is intact.
    assert!(all.contains("Decided: stream the reader and cap it with --max-bytes."));
}

/// Ingested turns are ordinary memories, so the rest of engram sees them.
#[test]
fn ingested_turns_are_searchable_and_archivable() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_claude_transcript(&home, &project, "session-basic");

    ingest(
        &db,
        &home,
        &project,
        &["--harness", "claude-code", "--scope", "ing"],
    )
    .assert()
    .success();

    let assert = engram(&db)
        .args(["search", "append-only", "--scope", "ing"])
        .assert()
        .success();
    let hits = parse_single_line_json(&assert.get_output().stdout)["data"]
        .as_array()
        .expect("array")
        .len();
    assert!(hits >= 1, "ingested turns must be full-text searchable");

    // And the full round trip the whole subsystem exists for.
    let assert = save_chat(&db, &project, &["--scope", "ing", "--file", "archive.texi"])
        .assert()
        .success();
    assert_eq!(
        parse_single_line_json(&assert.get_output().stdout)["data"]["messages_saved"],
        4
    );
    let archive = std::fs::read_to_string(project.join("archive.texi")).expect("archive");
    assert!(archive.contains("Should the reader stream line by line?"));
    assert!(!archive.contains("internal deliberation"));
}

/// The contract that must never regress: a harness engram cannot read is an
/// error, never an empty success. Asserted partly as an *absence* — stdout
/// must be empty, because a `{"data": {"sessions": []}}` on stdout would read
/// to a caller as "there is nothing here".
#[test]
fn ingest_from_a_readerless_harness_is_exit_2_with_a_fallback() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);

    // Harnesses that genuinely still have no reader. The list shrinks as
    // readers land, which is the point — it must never be padded with a
    // harness engram can now read, or the test would assert a refusal that
    // should no longer happen.
    for harness in ["cursor", "vscode"] {
        let assert = ingest(&db, &home, &project, &["--harness", harness, "--list"])
            .assert()
            .failure()
            .code(2);

        assert!(
            assert.get_output().stdout.is_empty(),
            "{harness}: an unreadable harness must produce no stdout at all"
        );
        let err = parse_single_line_json(&assert.get_output().stderr);
        assert_eq!(err["error"]["code"], "INVALID_ARGUMENT");
        let message = err["error"]["message"].as_str().expect("message");
        assert!(message.contains(harness), "{harness}: {message}");
        // The hint must name the way forward, not just the refusal — and which
        // way forward depends on the harness. One that exports its own
        // conversation is told to export and `engram import` the file, which is
        // a far better answer than re-running the work through `remember`; one
        // that cannot is told the notes path. Asserting only the notes path
        // would forbid the better hint.
        let hint = err["error"]["hint"].as_str().expect("hint");
        let notes_path = hint.contains("remember") && hint.contains("save-chat");
        let export_path = hint.contains("engram import");
        assert!(
            notes_path || export_path,
            "{harness} hint lacks a fallback: {hint}"
        );
    }
}

/// A bare name (`antigravity-cli`) is a `~/.gemini` root; a dotted
/// home-relative path (`.config/orca/agy-sessions/<hash>`) is taken as-is.
fn antigravity_root(home: &Path, root: &str) -> std::path::PathBuf {
    if root.starts_with('.') {
        home.join(root)
    } else {
        home.join(".gemini").join(root)
    }
}

/// Synthetic brain logs only: no developer transcript or summaries DB is copied.
fn plant_antigravity(home: &Path, root: &str, id: &str, text: &str) -> std::path::PathBuf {
    let path = antigravity_root(home, root)
        .join("brain")
        .join(id)
        .join(".system_generated/logs/transcript.jsonl");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("logs");
    std::fs::write(&path, text).expect("transcript");
    path
}

fn antigravity_summary(home: &Path, root: &str, id: &str, uris: &str, parent: &str, depth: i64) {
    let path = antigravity_root(home, root).join("conversation_summaries.db");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("root");
    let conn = rusqlite::Connection::open(path).expect("summaries");
    conn.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS conversation_summaries (
        conversation_id TEXT PRIMARY KEY, workspace_uris TEXT, parent_conversation_id TEXT, nesting_depth INTEGER);")
        .expect("schema");
    conn.execute(
        "INSERT INTO conversation_summaries VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![id, uris, parent, depth],
    )
    .expect("summary row");
}

fn antigravity_line(step: i64, status: &str, text: &str) -> String {
    serde_json::json!({"step_index": step, "type": "PLANNER_RESPONSE", "source": "synthetic",
        "status": status, "created_at": "2026-10-01T12:00:00Z", "content": text})
    .to_string()
}

#[test]
fn antigravity_lists_exact_workspaces_and_finds_unattributed_sessions_by_id() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    let line = antigravity_line(0, "DONE", "synthetic reply");
    let uri = format!("file://{}", project.display());
    for (root, id, uris) in [
        (
            "antigravity-cli",
            "cli-id",
            serde_json::json!([uri]).to_string(),
        ),
        (
            "antigravity",
            "legacy-id",
            serde_json::json!([format!("{uri}/project.code-workspace")]).to_string(),
        ),
        ("antigravity-cli", "empty-id", "[]".to_string()),
        ("antigravity-cli", "blank-id", "".to_string()),
        ("antigravity-cli", "invalid-id", "not JSON".to_string()),
    ] {
        plant_antigravity(&home, root, id, &line);
        antigravity_summary(&home, root, id, &uris, "", 0);
    }
    plant_antigravity(&home, "antigravity-ide", "ide-id", &line);
    plant_antigravity(&home, "antigravity-cli", "no-row-id", &line);
    plant_antigravity(&home, "antigravity-cli-backup", "backup-id", &line);
    antigravity_summary(
        &home,
        "antigravity-cli-backup",
        "backup-id",
        &serde_json::json!([uri]).to_string(),
        "",
        0,
    );
    antigravity_summary(
        &home,
        "antigravity-cli",
        "no-file-id",
        &serde_json::json!([uri]).to_string(),
        "",
        0,
    );
    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "antigravity", "--list"],
    )
    .assert()
    .success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    let sessions = json["data"]["sessions"].as_array().expect("sessions");
    assert_eq!(sessions.len(), 2, "{json}");
    for id in ["cli-id", "legacy-id"] {
        assert!(sessions.iter().any(|s| s["session_id"] == id), "{json}");
    }
    let child = project.join("child");
    std::fs::create_dir_all(&child).expect("child");
    let assert = ingest(&db, &home, &child, &["--harness", "antigravity", "--list"])
        .assert()
        .success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(json["data"]["sessions"], serde_json::json!([]));
    let assert = ingest(
        &db,
        &home,
        &project,
        &[
            "--harness",
            "antigravity",
            "--session",
            "ide-id",
            "--scope",
            "ag",
        ],
    )
    .assert()
    .success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(json["data"]["inserted"], 1, "{json}");
    for invalid in ["../ide-id", "id/other", ".."] {
        ingest(
            &db,
            &home,
            &project,
            &["--harness", "antigravity", "--session", invalid],
        )
        .assert()
        .code(3);
    }
}

/// Orca IDE hosts Antigravity with one root per Orca session, outside
/// `~/.gemini`. Each carries its own summaries DB; a session there must list
/// and ingest from its workspace exactly like a standalone one.
#[test]
fn antigravity_hosted_by_orca_lists_and_ingests_from_its_own_root() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    let uri = serde_json::json!([format!("file://{}", project.display())]).to_string();
    let line = antigravity_line(0, "DONE", "orca reply");
    for (hash, id) in [("aaaa", "orca-old"), ("bbbb", "orca-new")] {
        let root = format!(".config/orca/agy-sessions/{hash}");
        plant_antigravity(&home, &root, id, &line);
        antigravity_summary(&home, &root, id, &uri, "", 0);
    }
    // Orca copies the CLI summaries into each root; a row with no brain
    // directory beside it must not surface as a session.
    antigravity_summary(
        &home,
        ".config/orca/agy-sessions/bbbb",
        "copied-row",
        &uri,
        "",
        0,
    );
    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "antigravity", "--list"],
    )
    .assert()
    .success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    let sessions = json["data"]["sessions"].as_array().expect("sessions");
    assert_eq!(sessions.len(), 2, "{json}");
    // Detection alone (no `--harness`) must find Orca-only installs too.
    let assert = ingest(&db, &home, &project, &["--list"]).assert().success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    let row = json["data"]["harnesses"]
        .as_array()
        .expect("harnesses")
        .iter()
        .find(|h| h["name"] == "antigravity")
        .cloned()
        .expect("antigravity row");
    assert_eq!(row["present"], true, "{row}");
    let assert = ingest(
        &db,
        &home,
        &project,
        &[
            "--harness",
            "antigravity",
            "--session",
            "orca-new",
            "--scope",
            "orca",
        ],
    )
    .assert()
    .success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(json["data"]["inserted"], 1, "{json}");
}

#[test]
fn antigravity_pending_then_done_ingestion_is_idempotent_and_keeps_source_order() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    let pending = antigravity_line(8, "RUNNING", "first");
    let done = antigravity_line(8, "DONE", "first");
    let path = plant_antigravity(&home, "antigravity-cli", "live-id", &pending);
    antigravity_summary(
        &home,
        "antigravity-cli",
        "live-id",
        &serde_json::json!([format!("file://{}", project.display())]).to_string(),
        "",
        0,
    );
    let args = [
        "--harness",
        "antigravity",
        "--session",
        "live-id",
        "--scope",
        "ag",
    ];
    let assert = ingest(&db, &home, &project, &args).assert().success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(json["data"]["inserted"], 0);
    assert_eq!(json["data"]["filtered"]["pending"], 1);
    let second = antigravity_line(9, "DONE", "second");
    let restarted = antigravity_line(0, "DONE", "third");
    std::fs::write(
        &path,
        format!("{done}\n{second}\n{done}\n{restarted}\n{{torn\n"),
    )
    .expect("complete");
    let assert = ingest(&db, &home, &project, &args).assert().success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(json["data"]["inserted"], 3, "{json}");
    assert_eq!(json["data"]["filtered"]["non_message"], 1);
    assert_eq!(json["data"]["filtered"]["torn_line"], 1);
    let assert = ingest(&db, &home, &project, &args).assert().success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(json["data"]["inserted"], 0, "{json}");
    let assert = engram(&db)
        .args(["recall", "--scope", "ag"])
        .assert()
        .success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    let rows = json["data"].as_array().expect("memories");
    for (index, text) in ["first", "second", "third"].iter().enumerate() {
        assert_eq!(rows[index]["content"], *text);
        assert_eq!(
            rows[index]["created_at"],
            format!("2026-10-01T12:00:00.{index:03}Z")
        );
    }
}

#[test]
fn antigravity_nested_sessions_are_filtered_unless_requested() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    let line = antigravity_line(0, "DONE", "nested reply");
    let uri = serde_json::json!([format!("file://{}", project.display())]).to_string();
    for (id, parent, depth) in [("parent-id", "outer", 0), ("depth-id", "", 1)] {
        plant_antigravity(&home, "antigravity-cli", id, &line);
        antigravity_summary(&home, "antigravity-cli", id, &uri, parent, depth);
    }
    let args = [
        "--harness",
        "antigravity",
        "--session",
        "all",
        "--scope",
        "ag",
    ];
    let assert = ingest(&db, &home, &project, &args).assert().success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(json["data"]["inserted"], 0, "{json}");
    assert_eq!(json["data"]["filtered"]["sidechain"], 2, "{json}");
    let assert = ingest(&db, &home, &project, &args)
        .arg("--include-sidechains")
        .assert()
        .success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(json["data"]["inserted"], 2, "{json}");
}

#[test]
fn antigravity_broken_summaries_db_errors_name_the_file() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_antigravity(
        &home,
        "antigravity-cli",
        "id",
        &antigravity_line(0, "DONE", "reply"),
    );
    let path = home.join(".gemini/antigravity-cli/conversation_summaries.db");
    let conn = rusqlite::Connection::open(&path).expect("DB");
    conn.execute_batch("CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY)")
        .expect("bad schema");
    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "antigravity", "--list"],
    )
    .assert()
    .failure();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr);
    assert!(stderr.contains(path.to_str().expect("path")), "{stderr}");
    assert!(stderr.contains("workspace_uris"), "{stderr}");
    assert!(assert.get_output().stdout.is_empty());
}

#[test]
fn antigravity_cli_flags_keep_only_safe_prose_and_tool_summaries() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    let mut planner: Value =
        serde_json::from_str(&antigravity_line(1, "DONE", "reply")).expect("JSON");
    planner["thinking"] = serde_json::json!("optional reasoning");
    planner["tool_calls"] =
        serde_json::json!([{"name": "read_file", "arguments": "private arguments"}]);
    let user = serde_json::json!({"type": "USER_INPUT", "status": "DONE", "step_index": 0,
        "created_at": "2026-10-01T12:00:00Z", "source": "user",
        "content": "<USER_REQUEST>hello ghp_abcdefghijklmnopqrstuvwxyz1234567890</USER_REQUEST><USER_SETTINGS_CHANGE>private settings</USER_SETTINGS_CHANGE>"});
    let tool = serde_json::json!({"type": "RUN_COMMAND", "status": "ERROR", "step_index": 2,
        "created_at": "2026-10-01T12:00:00Z", "source": "tool", "content": "private tool payload"});
    let path = plant_antigravity(
        &home,
        "antigravity-ide",
        "safe-id",
        &format!("{user}\n{planner}\n{tool}\n"),
    );
    let base = [
        "--harness",
        "antigravity",
        "--session",
        "safe-id",
        "--scope",
        "ag",
    ];
    ingest(&db, &home, &project, &base)
        .args(["--include-tools", "--include-thinking"])
        .assert()
        .success();
    let assert = engram(&db)
        .args(["recall", "--scope", "ag"])
        .assert()
        .success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    let rows = json["data"].as_array().expect("rows");
    assert_eq!(rows.len(), 3);
    let output = json.to_string();
    for excluded in [
        "private arguments",
        "private tool payload",
        "private settings",
        "ghp_",
    ] {
        assert!(!output.contains(excluded), "{output}");
    }
    assert_eq!(
        rows[1]["content"],
        "optional reasoning\nreply\n[tool_use: read_file]"
    );
    assert_eq!(rows[2]["content"], "[RUN_COMMAND: 20 bytes]");
    // Invalid source time is an error at the command surface as well.
    planner["created_at"] = serde_json::json!("bad time");
    std::fs::write(path, planner.to_string()).expect("write");
    let assert = ingest(&db, &home, &project, &base).assert().failure();
    assert!(String::from_utf8_lossy(&assert.get_output().stderr).contains("bad time"));
}

#[test]
fn antigravity_locked_or_unopenable_summaries_are_errors() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_antigravity(
        &home,
        "antigravity-cli",
        "id",
        &antigravity_line(0, "DONE", "reply"),
    );
    let path = home.join(".gemini/antigravity-cli/conversation_summaries.db");
    let conn = rusqlite::Connection::open(&path).expect("DB");
    conn.execute_batch(
        "CREATE TABLE conversation_summaries (conversation_id TEXT, workspace_uris TEXT,
        parent_conversation_id TEXT, nesting_depth INTEGER); BEGIN EXCLUSIVE;",
    )
    .expect("lock DB");
    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "antigravity", "--list"],
    )
    .assert()
    .failure();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr);
    assert!(stderr.contains(path.to_str().expect("path")), "{stderr}");
    assert!(stderr.contains("locked"), "{stderr}");
    drop(conn);
    std::fs::remove_file(&path).expect("remove temporary DB");
    std::fs::create_dir(&path).expect("unopenable DB path");
    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "antigravity", "--list"],
    )
    .assert()
    .failure();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr);
    assert!(stderr.contains(path.to_str().expect("path")), "{stderr}");
}

#[test]
fn ingest_list_reports_sessions_and_the_harness_table_without_writing() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_claude_transcript(&home, &project, "session-basic");

    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "claude-code", "--list"],
    )
    .assert()
    .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();

    let sessions = data["sessions"].as_array().expect("sessions array");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["session_id"], "session-basic");
    assert!(sessions[0]["bytes"].as_u64().expect("bytes") > 0);

    // The table lets a user tell "no sessions here" from "cannot read this
    // harness" without a second command.
    let harnesses = data["harnesses"].as_array().expect("harnesses array");
    let unreadable: Vec<_> = harnesses.iter().filter(|h| h["reader"].is_null()).collect();
    assert!(!unreadable.is_empty());
    for h in unreadable {
        assert!(
            h["reader_detail"].as_str().is_some_and(|d| !d.is_empty()),
            "a harness without a reader must say why: {h}"
        );
    }
}

#[test]
fn ingest_of_an_unknown_session_id_is_not_found() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_claude_transcript(&home, &project, "session-basic");

    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "claude-code", "--session", "no-such-session"],
    )
    .assert()
    .failure()
    .code(3);
    let err = parse_single_line_json(&assert.get_output().stderr);
    assert_eq!(err["error"]["code"], "NOT_FOUND");
}

#[test]
fn ingest_include_flags_widen_what_is_captured() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_claude_transcript(&home, &project, "session-basic");

    let assert = ingest(
        &db,
        &home,
        &project,
        &[
            "--harness",
            "claude-code",
            "--scope",
            "ing",
            "--include-thinking",
            "--include-tools",
            "--include-sidechains",
        ],
    )
    .assert()
    .success();
    let inserted = parse_single_line_json(&assert.get_output().stdout)["data"]["inserted"]
        .as_u64()
        .expect("inserted");
    assert!(inserted > 4, "opting in must capture more, got {inserted}");

    let all: String = recall_data(&db, "ing")
        .iter()
        .map(|r| r["content"].as_str().expect("content").to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        all.contains("internal deliberation"),
        "thinking was requested"
    );
    assert!(
        all.contains("[tool_use: Bash]"),
        "tool calls were requested"
    );
    // Even opted in, the payload is summarized to a size — never inlined.
    assert!(all.contains("[tool_result:"));
    assert!(
        !all.contains("hunter2"),
        "payload leaked even with --include-tools: {all}"
    );
}

// ------------------------------------------------------------------ install

/// An `engram install` invocation against a fake `$HOME`.
fn install(db: &Path, home: &Path, args: &[&str]) -> Command {
    let mut cmd = engram(db);
    cmd.env("HOME", home);
    cmd.arg("install");
    cmd.args(args);
    cmd
}

/// Marks a harness as installed by creating the path engram probes for.
fn pretend_installed(home: &Path, relative: &str) {
    let path = home.join(relative);
    std::fs::create_dir_all(&path).expect("create fake harness home");
}

#[test]
fn install_list_reports_every_harness_and_writes_nothing() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home");
    pretend_installed(&home, ".claude");

    let assert = install(&db, &home, &["--list"]).assert().success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();

    let harnesses = data["harnesses"].as_array().expect("harnesses");
    assert_eq!(harnesses.len(), 21, "every known harness must be reported");

    let claude = harnesses
        .iter()
        .find(|h| h["name"] == "claude-code")
        .expect("claude-code listed");
    assert_eq!(claude["present"], true);
    assert!(claude["commands_dir"]
        .as_str()
        .expect("commands_dir")
        .ends_with(".claude/commands"));

    // The fork is listed with its own config root, not Claude Code's.
    let openclaude = harnesses
        .iter()
        .find(|h| h["name"] == "openclaude")
        .expect("openclaude listed");
    assert!(openclaude["commands_dir"]
        .as_str()
        .expect("commands_dir")
        .ends_with(".openclaude/commands"));

    // Antigravity has no *command* directory, but it does have a plugin root,
    // so it reports a writable location rather than a null.
    let antigravity = harnesses
        .iter()
        .find(|h| h["name"] == "antigravity")
        .expect("antigravity listed");
    assert!(antigravity["commands_dir"]
        .as_str()
        .expect("plugin root")
        .ends_with(".gemini/config/plugins"));

    // Harnesses with nothing engram can write still say so with a null rather
    // than being quietly omitted.
    let goose = harnesses
        .iter()
        .find(|h| h["name"] == "goose")
        .expect("goose listed");
    assert!(goose["commands_dir"].is_null());

    // Nothing was created, not even for the harness that is "installed".
    assert!(predicate::path::missing().eval(&home.join(".claude/commands")));
}

#[test]
fn install_writes_commands_and_is_idempotent() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home");
    pretend_installed(&home, ".claude");

    let assert = install(&db, &home, &["--db-path", "/shared/engram.db"])
        .assert()
        .success();
    let first = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(first["metadata"]["command"], "engram install");
    assert_eq!(first["data"]["installed"], 3);

    let dir = home.join(".claude/commands");
    for name in ["save-chat", "ingest", "context"] {
        let path = dir.join(format!("engram-{name}.md"));
        assert!(path.exists(), "{name} command not written");
        let text = std::fs::read_to_string(&path).expect("read command");
        // Frontmatter opens the file — a banner above it would demote the
        // block to prose and the harness would advertise the banner as the
        // command's description. The banner follows it.
        assert!(text.starts_with("---\n"), "{name}: {text}");
        assert!(
            text.contains("<!-- Generated by `engram install`"),
            "{name}: unbannered"
        );
        assert!(text.contains("\ndescription: "), "{name}: no description");
        // The database must be pinned: without it the command would fall back
        // to clap's relative default and write to a different store.
        assert!(text.contains("--db /shared/engram.db"), "{name}: {text}");
        assert!(!text.contains("{{DB}}"), "{name} left a placeholder");
        assert!(!text.contains("{{HARNESS}}"), "{name} left a placeholder");
    }

    let before: Vec<_> = ["save-chat", "ingest", "context"]
        .iter()
        .map(|n| {
            std::fs::metadata(dir.join(format!("engram-{n}.md")))
                .expect("stat")
                .modified()
                .expect("mtime")
        })
        .collect();

    let assert = install(&db, &home, &["--db-path", "/shared/engram.db"])
        .assert()
        .success();
    let second = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(
        second["data"]["installed"], 0,
        "second run must write nothing"
    );
    for file in second["data"]["harnesses"][0]["files"]
        .as_array()
        .expect("files")
    {
        assert_eq!(file["outcome"], "unchanged");
    }

    let after: Vec<_> = ["save-chat", "ingest", "context"]
        .iter()
        .map(|n| {
            std::fs::metadata(dir.join(format!("engram-{n}.md")))
                .expect("stat")
                .modified()
                .expect("mtime")
        })
        .collect();
    assert_eq!(before, after, "an unchanged install must not touch mtimes");
}

#[test]
fn install_dry_run_creates_no_files() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home");
    pretend_installed(&home, ".claude");

    let assert = install(&db, &home, &["--dry-run"]).assert().success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(json["metadata"]["dry_run"], true);
    assert_eq!(
        json["data"]["installed"], 3,
        "the plan still reports the work"
    );

    assert!(predicate::path::missing().eval(&home.join(".claude/commands")));
}

/// Engram writes into `$HOME`; it must not invent a home for software the
/// user has not installed.
#[test]
fn install_refuses_to_create_a_home_for_an_absent_harness() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home (empty)");

    let assert = install(&db, &home, &[]).assert().success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(json["data"]["installed"], 0);

    for entry in json["data"]["harnesses"].as_array().expect("harnesses") {
        assert_eq!(entry["present"], false, "{entry}");
        assert!(entry["files"].as_array().expect("files").is_empty());
    }
    assert!(predicate::path::missing().eval(&home.join(".claude")));
    assert!(predicate::path::missing().eval(&home.join(".codex")));
}

/// A command file engram did not write belongs to the user.
#[test]
fn install_skips_files_it_did_not_write_unless_forced() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home");
    pretend_installed(&home, ".claude");

    let dir = home.join(".claude/commands");
    std::fs::create_dir_all(&dir).expect("create commands dir");
    let hand_written = dir.join("engram-context.md");
    std::fs::write(&hand_written, "my own command, please do not clobber\n").expect("write");

    let assert = install(&db, &home, &[]).assert().success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(json["data"]["skipped"], 1);
    assert_eq!(
        std::fs::read_to_string(&hand_written).expect("still there"),
        "my own command, please do not clobber\n"
    );

    let skipped = json["data"]["harnesses"][0]["files"]
        .as_array()
        .expect("files")
        .iter()
        .find(|f| {
            f["path"]
                .as_str()
                .expect("path")
                .ends_with("engram-context.md")
        })
        .expect("the skipped file is reported");
    assert!(skipped["reason"]
        .as_str()
        .expect("reason")
        .contains("--force"));

    // With --force it is replaced.
    install(&db, &home, &["--force"]).assert().success();
    let text = std::fs::read_to_string(&hand_written).expect("read");
    assert!(text.starts_with("---\n"), "{text}");
    assert!(text.contains("<!-- Generated by `engram install`"));
}

/// Codex reads plain markdown prompts; frontmatter would render as literal
/// Codex 0.149 removed `~/.codex/prompts/` and moved to skills, so engram
/// writes it a skill directory rather than a prompt file. Claude Code still
/// takes a markdown command with frontmatter — the two surfaces differ in the
/// *shape* of the artifact, not merely in whether a header is read.
#[test]
fn install_writes_codex_a_skill_and_claude_code_a_command() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home");
    pretend_installed(&home, ".codex");
    pretend_installed(&home, ".claude");

    install(&db, &home, &["--db-path", "/shared/engram.db"])
        .assert()
        .success();

    // Codex: one directory per skill, holding SKILL.md.
    let codex = std::fs::read_to_string(home.join(".codex/skills/engram-save-chat/SKILL.md"))
        .expect("codex skill written");
    assert!(codex.starts_with("---\n"), "{codex}");
    assert!(codex.contains("name: engram-save-chat"));
    assert!(codex.contains("description: "));
    // Skill frontmatter, not command frontmatter.
    assert!(codex.contains("--db /shared/engram.db"));
    assert!(codex.contains("--harness codex"));

    // The directory Codex abandoned must not be written to any more.
    assert!(predicate::path::missing().eval(&home.join(".codex/prompts")));

    // Claude Code is unchanged: a markdown command that keeps its frontmatter.
    let claude = std::fs::read_to_string(home.join(".claude/commands/engram-save-chat.md"))
        .expect("claude command written");
    assert!(
        claude.contains("argument-hint:"),
        "claude code reads command frontmatter"
    );
    assert!(claude.contains("--harness claude-code"));
}

/// The database is discovered from the harness's own MCP registration, which
/// is the store its agents actually share.
#[test]
fn install_discovers_the_database_from_the_harness_mcp_config() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home");
    pretend_installed(&home, ".claude");
    std::fs::write(
        home.join(".claude.json"),
        r#"{"mcpServers":{"engram":{"type":"stdio","command":"engram",
            "args":["--db","/home/someone/.gemini/engram.db","mcp"]}}}"#,
    )
    .expect("write mcp config");

    let assert = install(&db, &home, &[]).assert().success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(
        json["data"]["harnesses"][0]["db"],
        "/home/someone/.gemini/engram.db"
    );

    let text = std::fs::read_to_string(home.join(".claude/commands/engram-ingest.md"))
        .expect("command written");
    assert!(
        text.contains("--db /home/someone/.gemini/engram.db"),
        "{text}"
    );
}

/// Antigravity has no slash-command directory, but it does have a writable
/// plugin root, and a skill there expands the way a command does. Engram writes
/// a plugin: a manifest plus one skill directory per command.
#[test]
fn install_writes_an_antigravity_plugin_rather_than_commands() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home");
    pretend_installed(&home, ".gemini/antigravity");

    install(&db, &home, &["--harness", "antigravity"])
        .assert()
        .success();

    let plugin = home.join(".gemini/config/plugins/engram");
    let manifest = std::fs::read_to_string(plugin.join("plugin.json")).expect("manifest written");
    let value: Value = serde_json::from_str(&manifest).expect("manifest is JSON");
    assert_eq!(value["name"], "engram");

    for name in ["save-chat", "ingest", "context"] {
        // A skill is a *directory* holding SKILL.md; the loader discovers it by
        // that shape, so a flat file would never be seen.
        let skill = plugin.join(format!("skills/engram-{name}/SKILL.md"));
        let text = std::fs::read_to_string(&skill).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(text.starts_with("---\n"), "{name}: {text}");
        assert!(text.contains(&format!("name: engram-{name}")), "{name}");
        assert!(text.contains("description: "), "{name}");
        // Gemini skill frontmatter, not Claude command frontmatter.
        assert!(!text.contains("argument-hint:"), "{name}");
        assert!(!text.contains("allowed-tools:"), "{name}");
        assert!(!text.contains("{{DB}}"), "{name}: placeholder left");
    }

    // Idempotent, like every other surface.
    let assert = install(&db, &home, &["--harness", "antigravity"])
        .assert()
        .success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(json["data"]["installed"], 0);
}

/// A harness with genuinely no surface says which one it is and why, in its own
/// words. One sentence shared by four harnesses described none of them.
#[test]
fn install_reports_harnesses_with_no_command_surface() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home");
    pretend_installed(&home, ".config/goose");

    let assert = install(&db, &home, &["--harness", "goose"])
        .assert()
        .success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    let entry = &json["data"]["harnesses"][0];
    assert_eq!(entry["harness"], "goose");
    assert!(entry["files"].as_array().expect("files").is_empty());
    let note = entry["note"].as_str().expect("a reason, not a null");
    assert!(
        note.contains("goose"),
        "the reason names the harness: {note}"
    );
}

#[test]
fn describe_advertises_install_and_ingest() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");

    let assert = engram(&db).arg("describe").assert().success();
    let manifest = parse_json(&assert.get_output().stdout);
    let commands = manifest["commands"].as_array().expect("commands");
    assert!(commands.iter().any(|c| c == "ingest"));
    assert!(commands.iter().any(|c| c == "save-chat"));

    let ingest = &manifest["ingest"];
    assert_eq!(ingest["cli_only"], true);
    let excluded = ingest["excluded_by_default"].as_array().expect("array");
    assert!(excluded.iter().any(|e| e == "tool_result"));
    assert!(excluded.iter().any(|e| e == "thinking"));
}

// ------------------------------------------------------------- codex ingest

/// Plants the synthetic Codex rollout inside a fake `$HOME`.
///
/// Codex matches a session to a project by the `cwd` recorded in
/// `session_meta`, not by a mangled directory name, so the fixture's
/// `{{CWD}}` placeholder is substituted with the real temporary project path.
fn plant_codex_rollout(home: &Path, project: &Path) -> std::path::PathBuf {
    // The YYYY/MM/DD tree encodes the date, not the project.
    let dir = home.join(".codex/sessions/2026/06/25");
    std::fs::create_dir_all(&dir).expect("create fake codex sessions dir");
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/transcripts/codex/rollout-basic.jsonl");
    let body = std::fs::read_to_string(&src)
        .expect("read fixture")
        .replace("{{CWD}}", &project.to_string_lossy());
    let dest = dir.join("rollout-2026-06-25T18-23-58-019eff61-7a56-7da1-b0ce-308ec7793715.jsonl");
    std::fs::write(&dest, body).expect("write rollout");
    dest
}

#[test]
fn codex_sessions_are_matched_by_recorded_cwd_not_by_a_mangled_name() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_codex_rollout(&home, &project);

    let assert = ingest(&db, &home, &project, &["--harness", "codex", "--list"])
        .assert()
        .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    let sessions = data["sessions"].as_array().expect("sessions");
    assert_eq!(sessions.len(), 1);
    // The id is per-rollout (file name), not per-conversation: Codex reuses
    // `session_meta.session_id` across resumed sessions.
    assert_eq!(
        sessions[0]["session_id"],
        "2026-06-25T18-23-58-019eff61-7a56-7da1-b0ce-308ec7793715"
    );

    // A different project must not match the same rollout.
    let other = tmp.path().join("other-project");
    std::fs::create_dir_all(&other).expect("create other project");
    let assert = ingest(&db, &home, &other, &["--harness", "codex", "--list"])
        .assert()
        .success();
    let sessions = parse_single_line_json(&assert.get_output().stdout)["data"]["sessions"]
        .as_array()
        .expect("sessions")
        .len();
    assert_eq!(sessions, 0, "cwd matching must not be fuzzy");
}

#[test]
fn codex_ingest_prefers_the_display_channel_and_is_idempotent() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_codex_rollout(&home, &project);

    let args = ["--harness", "codex", "--scope", "cx"];
    let assert = ingest(&db, &home, &project, &args).assert().success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();

    // Four turns: two user messages, two agent messages. The response_item
    // duplicates and the injected <environment_context> must not appear.
    assert_eq!(data["inserted"], 4, "unexpected turn count: {data}");
    assert_eq!(data["filtered"]["thinking"], 1);
    assert_eq!(data["filtered"]["tool_use"], 1);
    assert_eq!(
        data["filtered"]["tool_result"], 2,
        "function output + patch_apply_end"
    );
    assert_eq!(
        data["filtered"]["unknown_record"], 1,
        "the unknown event is counted"
    );

    let rows = recall_data(&db, "cx");
    let all: String = rows
        .iter()
        .map(|r| r["content"].as_str().expect("content").to_string())
        .collect::<Vec<_>>()
        .join("\n");

    // The reason event_msg is the primary channel: the raw channel carries an
    // injected block that nobody said.
    assert!(
        !all.contains("<environment_context>"),
        "injected block stored: {all}"
    );
    assert!(
        !all.contains("developer instructions"),
        "developer message stored: {all}"
    );
    // Each real message appears exactly once despite being in both channels.
    assert_eq!(
        all.matches("Decided: stream the rollout").count(),
        1,
        "message duplicated across channels: {all}"
    );
    // Both agent_message phases are kept.
    assert!(
        all.contains("Checking the rollout sizes first."),
        "commentary dropped"
    );
    assert!(
        all.contains("Decided: stream the rollout"),
        "final_answer dropped"
    );
    // Thinking, tool payloads, and credentials never land.
    assert!(
        !all.contains("internal deliberation"),
        "thinking stored: {all}"
    );
    assert!(!all.contains("hunter2"), "tool payload stored: {all}");
    assert!(!all.contains("ghp_AAAA"), "credential stored: {all}");
    assert!(all.contains("[redacted:github-token]"));

    assert!(rows.iter().all(|r| r["agent"] == "codex"));
    let roles: Vec<&str> = rows
        .iter()
        .map(|r| r["role"].as_str().expect("role"))
        .collect();
    assert_eq!(roles, ["user", "assistant", "user", "assistant"]);

    // Re-ingesting inserts nothing: ids are content-and-position derived.
    let assert = ingest(&db, &home, &project, &args).assert().success();
    let second = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(second["inserted"], 0);
    assert_eq!(second["skipped_existing"], 4);
}

/// Rollouts of 114 MB exist in the wild; the ceiling must refuse rather than
/// read one by surprise, and say how to override.
#[test]
fn codex_refuses_a_transcript_above_the_byte_ceiling() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_codex_rollout(&home, &project);

    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "codex", "--scope", "cx", "--max-bytes", "10"],
    )
    .assert()
    .failure()
    .code(2);

    assert!(assert.get_output().stdout.is_empty());
    let err = parse_single_line_json(&assert.get_output().stderr);
    assert_eq!(err["error"]["code"], "INVALID_ARGUMENT");
    assert!(err["error"]["message"]
        .as_str()
        .expect("message")
        .contains("ceiling"));
    assert!(err["error"]["hint"]
        .as_str()
        .expect("hint")
        .contains("--max-bytes"));
}

/// Both readers must land in one scope without either taking over.
#[test]
fn codex_and_claude_code_transcripts_coexist_in_one_scope() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_claude_transcript(&home, &project, "session-basic");
    plant_codex_rollout(&home, &project);

    // With two readable harnesses installed, engram must refuse to guess.
    let assert = ingest(&db, &home, &project, &["--scope", "both"])
        .assert()
        .failure()
        .code(2);
    let err = parse_single_line_json(&assert.get_output().stderr);
    assert!(err["error"]["message"]
        .as_str()
        .expect("message")
        .contains("will not guess"));

    ingest(
        &db,
        &home,
        &project,
        &["--harness", "claude-code", "--scope", "both"],
    )
    .assert()
    .success();
    ingest(
        &db,
        &home,
        &project,
        &["--harness", "codex", "--scope", "both"],
    )
    .assert()
    .success();

    let rows = recall_data(&db, "both");
    assert_eq!(rows.len(), 8, "four turns from each harness");
    let agents: std::collections::BTreeSet<&str> = rows
        .iter()
        .map(|r| r["agent"].as_str().expect("agent"))
        .collect();
    assert_eq!(
        agents,
        ["claude-code", "codex"].into_iter().collect(),
        "each turn is attributed to the harness it came from"
    );
}

/// Codex reuses `session_meta.session_id` when a conversation is resumed:
/// three rollout files sharing one id were observed on a real machine. If
/// engram keyed turns on that id, a turn at the same line index in the second
/// rollout would derive the same id as one in the first, and `INSERT OR
/// IGNORE` would drop it without a word.
#[test]
fn codex_resumed_sessions_do_not_swallow_each_others_turns() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);

    // Two rollouts, same session_id inside, different file names — exactly
    // what resuming produces.
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/transcripts/codex/rollout-basic.jsonl");
    let body = std::fs::read_to_string(&src)
        .expect("read fixture")
        .replace("{{CWD}}", &project.to_string_lossy());
    let dir = home.join(".codex/sessions/2026/06/25");
    std::fs::create_dir_all(&dir).expect("create sessions dir");
    for stamp in ["2026-06-25T18-23-58", "2026-06-25T19-40-02"] {
        let name = format!("rollout-{stamp}-019eff61-7a56-7da1-b0ce-308ec7793715.jsonl");
        std::fs::write(dir.join(name), &body).expect("write rollout");
    }

    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "codex", "--session", "all", "--scope", "cx"],
    )
    .assert()
    .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();

    assert_eq!(
        data["sessions"].as_array().expect("sessions").len(),
        2,
        "both rollouts must be listed separately"
    );
    assert_eq!(
        data["inserted"], 8,
        "each rollout contributes its own four turns: {data}"
    );
    assert_eq!(data["skipped_existing"], 0, "no turn may be swallowed");
    assert_eq!(recall_data(&db, "cx").len(), 8);
}

// -------------------------------------------------------------------- hooks

#[test]
fn install_hooks_merges_without_disturbing_the_rest_of_settings() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".claude")).expect("create fake home");

    // A settings file the user hand-wrote, with a deliberately non-alphabetical
    // key order and a SessionEnd hook that is not engram's.
    let original = r#"{
  "theme": "auto",
  "model": "opus",
  "permissions": {
    "defaultMode": "auto"
  },
  "hooks": {
    "SessionEnd": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "notify-send 'session over'"
          }
        ]
      }
    ]
  },
  "aardvark": true
}
"#;
    let settings = home.join(".claude/settings.json");
    std::fs::write(&settings, original).expect("write settings");

    let assert = install(&db, &home, &["--hooks", "--db-path", "/shared/engram.db"])
        .assert()
        .success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    let hook = &json["data"]["hooks"][0];
    assert_eq!(hook["harness"], "claude-code");
    assert_eq!(hook["outcome"], "updated");
    assert!(hook["backup"]
        .as_str()
        .is_some_and(|b| b.contains("engram-backup")));

    let updated: Value =
        serde_json::from_str(&std::fs::read_to_string(&settings).expect("read")).expect("json");

    // Sibling keys survive, values and all.
    assert_eq!(updated["theme"], "auto");
    assert_eq!(updated["model"], "opus");
    assert_eq!(updated["permissions"]["defaultMode"], "auto");
    assert_eq!(updated["aardvark"], true);

    // Key order survives — the whole reason serde_json is built with
    // preserve_order. Alphabetizing someone's config as a side effect of
    // adding one hook would be engram reformatting a file it does not own.
    let keys: Vec<&str> = updated
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["theme", "model", "permissions", "hooks", "aardvark"]);

    // The user's own SessionEnd hook is untouched, and engram's was appended.
    let entries = updated["hooks"]["SessionEnd"].as_array().expect("array");
    assert_eq!(
        entries.len(),
        2,
        "the foreign hook must survive: {entries:?}"
    );
    assert_eq!(
        entries[0]["hooks"][0]["command"],
        "notify-send 'session over'"
    );
    let ours = entries[1]["hooks"][0]["command"].as_str().expect("command");
    assert!(ours.contains("--db /shared/engram.db"), "{ours}");
    // Capture only. Writing an archive into someone's repo unasked is exactly
    // the automatic behavior that was ruled out.
    assert!(ours.contains("ingest"), "{ours}");
    assert!(
        !ours.contains("save-chat"),
        "a hook must never archive: {ours}"
    );

    // The backup holds the original, byte for byte.
    let backup = hook["backup"].as_str().expect("backup path");
    assert_eq!(
        std::fs::read_to_string(backup).expect("read backup"),
        original
    );
}

#[test]
fn install_hooks_is_idempotent_and_creates_missing_settings() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".claude")).expect("create fake home");
    let settings = home.join(".claude/settings.json");

    let assert = install(&db, &home, &["--hooks"]).assert().success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(json["data"]["hooks"][0]["outcome"], "created");
    assert!(settings.exists());

    let after_first = std::fs::read_to_string(&settings).expect("read");

    let assert = install(&db, &home, &["--hooks"]).assert().success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(
        json["data"]["hooks"][0]["outcome"], "unchanged",
        "re-running must not re-append the hook"
    );
    assert_eq!(
        std::fs::read_to_string(&settings).expect("read"),
        after_first
    );

    let entries: Value = serde_json::from_str(&after_first).expect("json");
    assert_eq!(
        entries["hooks"]["SessionEnd"]
            .as_array()
            .expect("array")
            .len(),
        1,
        "exactly one engram hook, however many times install runs"
    );
}

#[test]
fn install_hooks_dry_run_shows_the_fragment_and_writes_nothing() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".claude")).expect("create fake home");

    let assert = install(&db, &home, &["--hooks", "--dry-run"])
        .assert()
        .success();
    let hook = parse_single_line_json(&assert.get_output().stdout)["data"]["hooks"][0].clone();
    assert_eq!(hook["outcome"], "created");
    assert_eq!(hook["dry_run"], true);

    // The exact fragment is shown, not described — this is a settings file
    // engram does not own.
    let command = hook["fragment"]["hooks"][0]["command"]
        .as_str()
        .expect("fragment command");
    assert!(command.starts_with("engram "), "{command}");
    assert!(command.contains("ingest"));
    assert_eq!(hook["fragment"]["hooks"][0]["timeout"], 30);

    assert!(predicate::path::missing().eval(&home.join(".claude/settings.json")));
}

/// Engram must not overwrite a settings file it could not parse — that would
/// destroy a config while trying to add one line to it.
#[test]
fn install_hooks_refuses_a_malformed_settings_file() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".claude")).expect("create fake home");
    let settings = home.join(".claude/settings.json");
    let broken = "{ this is not json at all\n";
    std::fs::write(&settings, broken).expect("write");

    let assert = install(&db, &home, &["--hooks"]).assert().failure().code(1);
    let err = parse_single_line_json(&assert.get_output().stderr);
    assert!(err["error"]["message"]
        .as_str()
        .expect("message")
        .contains("not valid JSON"));

    assert_eq!(
        std::fs::read_to_string(&settings).expect("read"),
        broken,
        "a file engram cannot parse must be left exactly as it was"
    );
}

/// Only Claude Code has a hook system engram can write; the rest say so.
#[test]
fn install_hooks_reports_harnesses_with_no_hook_system() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".codex")).expect("create fake home");

    let assert = install(&db, &home, &["--harness", "codex", "--hooks"])
        .assert()
        .success();
    let hook = &parse_single_line_json(&assert.get_output().stdout)["data"]["hooks"][0];
    assert_eq!(hook["harness"], "codex");
    assert_eq!(
        hook["note"],
        "this harness has no hook system engram can write"
    );
    assert!(predicate::path::missing().eval(&home.join(".codex/settings.json")));
}

/// Without `--hooks`, no settings file is touched or even considered.
#[test]
fn install_without_hooks_never_touches_settings() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".claude")).expect("create fake home");

    let assert = install(&db, &home, &[]).assert().success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    assert!(
        json["data"].get("hooks").is_none(),
        "the hooks key must be absent, not empty: {}",
        json["data"]
    );
    assert!(predicate::path::missing().eval(&home.join(".claude/settings.json")));
}

/// The MCP ledger is stated in four places — the manual, `CLAUDE.md`, the
/// module doc, and `describe`. This pins the machine-readable one so a
/// forgotten eleventh tool fails a test rather than quietly doubling every
/// conversation's schema cost.
#[test]
fn describe_pins_the_mcp_tool_ceiling() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");

    let assert = engram(&db).arg("describe").assert().success();
    let manifest = parse_json(&assert.get_output().stdout);
    let mcp = &manifest["mcp"];

    let tools = mcp["tools"].as_array().expect("tools array");
    assert_eq!(
        tools.len(),
        10,
        "the tool surface is capped at ten; an eleventh must displace an existing one \
         and be argued in doc/engram.texi"
    );
    assert_eq!(mcp["ceiling"], 10);
    assert_eq!(mcp["ceiling_reached"], true);
    assert!(tools.iter().any(|t| t == "save_chat"));

    // Commands that must stay off the agent-invocable surface.
    let cli_only = mcp["cli_only"].as_array().expect("cli_only array");
    for command in ["install", "ingest", "consolidate", "index", "rule purge"] {
        assert!(
            cli_only.iter().any(|c| c == command),
            "{command} must remain CLI-only"
        );
    }
}

/// Every `!`-prefixed shell line in an *installed* command file must actually
/// run — with no arguments supplied, which is how a slash command is usually
/// invoked.
///
/// This is the test that was missing. `install` was verified to write correct
/// *files*, and the CLI was verified to accept correct *flags*, but nothing
/// executed what the files contained. The gap let `save-chat --scope $1` ship:
/// with no argument the flag arrived without a value and clap rejected it
/// before engram's scope cascade was ever reached.
#[test]
fn installed_command_shell_lines_run_with_no_arguments() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".claude")).expect("create fake home");

    // A scope must exist for save-chat to have anything to archive. The scope
    // name must match what the cascade resolves to inside `tmp`, since the
    // whole point is that the command line supplies no scope of its own.
    let scope = tmp
        .path()
        .file_name()
        .expect("tempdir basename")
        .to_string_lossy()
        .into_owned();
    remember(&db, "t", &scope, "a decision");
    install(&db, &home, &[]).assert().success();

    let exe = env!("CARGO_BIN_EXE_engram");
    let dir = home.join(".claude/commands");
    for name in ["save-chat", "ingest", "context"] {
        let text =
            std::fs::read_to_string(dir.join(format!("engram-{name}.md"))).expect("read command");
        for line in text.lines() {
            let trimmed = line.trim_start();
            let Some(rest) = trimmed.strip_prefix("!`") else {
                continue;
            };
            let Some(cmd) = rest.strip_suffix('`') else {
                continue;
            };
            // How a harness expands a command invoked bare.
            let expanded = cmd.replace("$1", "").replace("$ARGUMENTS", "");
            // Never mutate the real filesystem or a live session from a test.
            if expanded.contains("ingest") && !expanded.contains("--list") {
                continue;
            }
            let argv = shell_words(&expanded);
            assert_eq!(argv.first().map(String::as_str), Some("engram"), "{cmd}");

            let out = std::process::Command::new(exe)
                .args(&argv[1..])
                .current_dir(tmp.path())
                .env("HOME", &home)
                .output()
                .expect("run command line");
            let stderr = String::from_utf8_lossy(&out.stderr);
            // `ingest --list` in a bare tempdir legitimately finds no session;
            // what must never happen is an argument-parsing failure.
            assert!(
                !stderr.contains("a value is required")
                    && !stderr.contains("unexpected argument")
                    && !stderr.contains("required arguments were not provided"),
                "{name}: installed command line fails to parse: `{cmd}`\n{stderr}"
            );
        }
    }
}

/// Splits a command line on whitespace, honouring double quotes. Enough for
/// the shapes engram's own templates use.
fn shell_words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    for ch in line.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// A command file pinned to a database the harness no longer registers must be
/// reported, not silently corrected.
///
/// This is what happened on the author's machine: `install` ran, then every
/// harness's MCP registration moved to a different store. The generated
/// commands kept pointing at the old one, so `/engram-*` and engram's MCP tools
/// read different databases for two weeks and nothing said so. Correcting the
/// pin without a word would have erased the only evidence.
#[test]
fn install_reports_a_database_pin_that_drifted() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".claude")).expect("create fake home");

    // The harness registers one database...
    let registered = tmp.path().join("registered.db");
    std::fs::write(
        home.join(".claude.json"),
        serde_json::json!({
            "mcpServers": {
                "engram": {
                    "type": "stdio",
                    "command": "engram",
                    "args": ["--db", registered.to_string_lossy(), "mcp"],
                }
            }
        })
        .to_string(),
    )
    .expect("write registration");

    // ...but an earlier install pinned another.
    install(&db, &home, &["--db-path", "/stale/engram.db"])
        .assert()
        .success();
    let cmd = home.join(".claude/commands/engram-context.md");
    assert!(
        std::fs::read_to_string(&cmd)
            .expect("read")
            .contains("--db /stale/engram.db"),
        "precondition: the stale pin is in place"
    );

    // A plain re-install notices, says so, and corrects it.
    let assert = install(&db, &home, &[]).assert().success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    let harness = json["data"]["harnesses"]
        .as_array()
        .expect("harnesses")
        .iter()
        .find(|h| h["harness"] == "claude-code")
        .expect("claude-code")
        .clone();

    assert_eq!(harness["db_origin"], "registered");
    assert_eq!(
        harness["db"].as_str().expect("db"),
        registered.to_string_lossy()
    );
    let warning = harness["warning"].as_str().expect("drift warning");
    assert!(warning.contains("/stale/engram.db"), "{warning}");
    assert!(warning.contains("different databases"), "{warning}");
    assert!(
        harness["files"][0]["reason"]
            .as_str()
            .expect("per-file reason")
            .contains("re-pinned"),
        "the file itself carries the reason too"
    );

    let after = std::fs::read_to_string(&cmd).expect("read");
    assert!(after.contains(&format!("--db {}", registered.to_string_lossy())));
    assert!(!after.contains("/stale/engram.db"));

    // Settled: a third run is quiet.
    let assert = install(&db, &home, &[]).assert().success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    let harness = json["data"]["harnesses"]
        .as_array()
        .expect("harnesses")
        .iter()
        .find(|h| h["harness"] == "claude-code")
        .expect("claude-code")
        .clone();
    assert!(
        harness["warning"].is_null(),
        "a settled pin must not keep warning: {harness:?}"
    );
}

/// `db_origin` names the fallback that silently writes to a relative path.
#[test]
fn install_reports_the_dangerous_default_database_origin() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".claude")).expect("create fake home");
    // No registration, and ENGRAM_DB is stripped by the hermetic env.
    let assert = install(&db, &home, &[]).assert().success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    let harness = json["data"]["harnesses"]
        .as_array()
        .expect("harnesses")
        .iter()
        .find(|h| h["harness"] == "claude-code")
        .expect("claude-code")
        .clone();
    assert_eq!(harness["db_origin"], "default");
    assert_eq!(harness["db"], "engram.db");
}

/// Plants an OpenClaude transcript in the fork's own config root.
fn plant_openclaude_transcript(
    home: &Path,
    project: &Path,
    session_id: &str,
) -> std::path::PathBuf {
    let mangled = mangle_like_the_harness(project);
    let dir = home.join(".openclaude").join("projects").join(mangled);
    std::fs::create_dir_all(&dir).expect("create fake projects dir");
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/transcripts/openclaude/session-basic.jsonl");
    let dest = dir.join(format!("{session_id}.jsonl"));
    std::fs::copy(&src, &dest).expect("copy fixture into the fake home");
    dest
}

/// OpenClaude is a Claude Code fork, so the existing reader serves it. The
/// records that differ (`mode`, `file-history-snapshot`, `last-prompt`) are
/// already in the non-message allowlist and must be counted there rather than
/// as `unknown_record` — an unknown-record count is the signal that a harness
/// changed its format, and a fork tripping it every run would train the reader
/// to ignore it.
#[test]
fn ingest_reads_an_openclaude_transcript_with_the_claude_code_reader() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_openclaude_transcript(&home, &project, "11111111-2222-3333-4444-555555555555");

    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "openclaude", "--scope", "oc"],
    )
    .assert()
    .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();

    assert_eq!(data["harness"], "openclaude");
    assert_eq!(data["inserted"], 2, "one user turn and one assistant turn");
    assert_eq!(
        data["filtered"]["unknown_record"], 0,
        "fork-specific record types must be recognised, not reported as drift"
    );
    assert_eq!(data["filtered"]["non_message"], 4);

    // Idempotent, exactly as for Claude Code.
    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "openclaude", "--scope", "oc"],
    )
    .assert()
    .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["inserted"], 0);
    assert_eq!(data["skipped_existing"], 2);

    // The turns are ordinary memories.
    let mems = recall_data(&db, "oc");
    assert_eq!(mems.len(), 2);
    assert_eq!(mems[0]["role"], "user");
    assert_eq!(mems[1]["role"], "assistant");
}

/// OpenClaude has its own writable command directory, and its MCP registration
/// lives in `~/.openclaude.json` — not in `~/.openclaude/settings.json`, which
/// holds env/model/hooks and no servers block.
#[test]
fn install_writes_openclaude_commands_and_reads_its_registration() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".openclaude")).expect("create fake home");
    // A settings.json with no mcpServers must not be mistaken for the config.
    std::fs::write(
        home.join(".openclaude/settings.json"),
        r#"{"model":"x","hooks":{}}"#,
    )
    .expect("write settings");
    std::fs::write(
        home.join(".openclaude.json"),
        r#"{"mcpServers":{"engram":{"command":"engram","args":["--db","/shared/oc.db","mcp"]}}}"#,
    )
    .expect("write registration");

    let assert = install(&db, &home, &[]).assert().success();
    let json = parse_single_line_json(&assert.get_output().stdout);
    let harness = json["data"]["harnesses"]
        .as_array()
        .expect("harnesses")
        .iter()
        .find(|h| h["harness"] == "openclaude")
        .expect("openclaude is a known harness")
        .clone();

    assert_eq!(harness["present"], true);
    assert_eq!(harness["db"], "/shared/oc.db");
    assert_eq!(harness["db_origin"], "registered");

    for name in ["save-chat", "ingest", "context"] {
        let path = home.join(format!(".openclaude/commands/engram-{name}.md"));
        assert!(
            path.exists(),
            "{name} not written to the fork's command dir"
        );
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.starts_with("---\n"), "frontmatter must open the file");
        assert!(text.contains("--db /shared/oc.db"));
    }
}

/// A target that cannot be written is reported per file and the run continues.
///
/// Codex's skills root is a symlink chain into the Nix store on the author's
/// machine, so the write fails with EROFS. Before this, that error propagated
/// and aborted the whole `install` — one immutable harness stopped every later
/// harness from being installed at all.
#[test]
fn install_skips_an_unwritable_target_and_keeps_going() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home");
    pretend_installed(&home, ".codex");
    pretend_installed(&home, ".claude");

    // Make Codex's skills root exist but be unwritable.
    let skills = home.join(".codex/skills");
    std::fs::create_dir_all(&skills).expect("create skills dir");
    let mut perms = std::fs::metadata(&skills).expect("stat").permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o555);
    std::fs::set_permissions(&skills, perms).expect("chmod read-only");

    let assert = install(&db, &home, &["--db-path", "/shared/engram.db"])
        .assert()
        .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();

    let codex = data["harnesses"]
        .as_array()
        .expect("harnesses")
        .iter()
        .find(|h| h["harness"] == "codex")
        .expect("codex reported")
        .clone();
    let reason = codex["files"][0]["reason"]
        .as_str()
        .expect("a reason, not a hard error");
    assert!(reason.contains("not writable"), "{reason}");

    // Crucially: Claude Code was still installed.
    assert!(
        home.join(".claude/commands/engram-save-chat.md").exists(),
        "an unwritable harness must not stop the others"
    );

    // Restore permissions so the tempdir can be cleaned up.
    let mut perms = std::fs::metadata(&skills).expect("stat").permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    std::fs::set_permissions(&skills, perms).ok();
}

/// Kimi and Qwen both take skills, in their own config roots.
///
/// Qwen was previously reported as having no surface at all ("command format
/// unverified"); its own bundled `docs/features/skills.md` documents
/// `~/.qwen/skills/<name>/SKILL.md`, so the claim was simply stale. Kimi's
/// configuration moved to `~/.kimi-code` while its sessions stayed in
/// `~/.kimi`, which is why both are probed.
#[test]
fn install_writes_kimi_and_qwen_skills() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home");
    pretend_installed(&home, ".kimi-code");
    pretend_installed(&home, ".qwen");

    install(&db, &home, &["--db-path", "/shared/engram.db"])
        .assert()
        .success();

    for (harness, path) in [
        ("kimi", ".kimi-code/skills/engram-save-chat/SKILL.md"),
        ("qwen", ".qwen/skills/engram-save-chat/SKILL.md"),
    ] {
        let text = std::fs::read_to_string(home.join(path))
            .unwrap_or_else(|e| panic!("{harness}: {path}: {e}"));
        assert!(text.starts_with("---\n"), "{harness}: {text}");
        assert!(text.contains("name: engram-save-chat"), "{harness}");
        assert!(text.contains("--db /shared/engram.db"), "{harness}");
        assert!(text.contains(&format!("--harness {harness}")), "{harness}");
    }
}

/// A skill description containing a colon must survive as valid YAML.
///
/// `Save this conversation: capture the transcript ...` emitted bare makes the
/// frontmatter `mapping values are not allowed in this context`, and the whole
/// skill silently fails to load — Antigravity offered two of engram's three
/// commands for exactly this reason, with no error anywhere.
#[test]
fn install_quotes_skill_descriptions_containing_a_colon() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home");
    pretend_installed(&home, ".qwen");

    install(&db, &home, &["--db-path", "/shared/engram.db"])
        .assert()
        .success();

    let text = std::fs::read_to_string(home.join(".qwen/skills/engram-save-chat/SKILL.md"))
        .expect("skill written");
    let description = text
        .lines()
        .find(|l| l.starts_with("description:"))
        .expect("a description line");
    assert!(
        description.starts_with("description: \"") && description.ends_with('"'),
        "description must be a quoted scalar: {description}"
    );
    // The colon that broke it is still present — quoted, not stripped.
    assert!(description.contains("conversation:"), "{description}");
}

/// VS Code takes a `.prompt.md` reusable prompt; Cursor takes a skill.
///
/// Both are first-party-verified: Microsoft documents the `.prompt.md`
/// extension and VS Code itself creates the profile `prompts` folder, while
/// `.cursor/skills` and `SKILL.md` both appear inside the cursor-agent binary.
#[test]
fn install_writes_vscode_prompts_and_cursor_skills() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home");
    pretend_installed(&home, ".config/Code");
    pretend_installed(&home, ".cursor");

    install(&db, &home, &["--db-path", "/shared/engram.db"])
        .assert()
        .success();

    let vscode =
        std::fs::read_to_string(home.join(".config/Code/User/prompts/engram-save-chat.prompt.md"))
            .expect("vscode prompt written");
    assert!(vscode.contains("--db /shared/engram.db"), "{vscode}");
    assert!(vscode.contains("--harness vscode"), "{vscode}");

    let cursor = std::fs::read_to_string(home.join(".cursor/skills/engram-save-chat/SKILL.md"))
        .expect("cursor skill written");
    assert!(cursor.starts_with("---\n"), "{cursor}");
    assert!(cursor.contains("name: engram-save-chat"), "{cursor}");
    assert!(cursor.contains("--harness cursor"), "{cursor}");
}

/// A shared skills directory makes one harness list another's commands.
///
/// `~/.claude/skills` and `~/.codex/skills` both pointing at one library is a
/// normal way to keep a single set of skills, and the consequence is that the
/// commands engram writes for Codex are also loaded by Claude Code, which then
/// offers every engram command twice. Engram cannot fix it by writing
/// differently — both targets are right for their own harness — so it says so.
#[test]
fn install_warns_when_two_harnesses_share_a_skills_directory() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home");
    pretend_installed(&home, ".claude");
    pretend_installed(&home, ".codex");

    // One shared library, reached from both harnesses.
    let shared = home.join(".agents/skills");
    std::fs::create_dir_all(&shared).expect("shared skills dir");
    std::os::unix::fs::symlink(&shared, home.join(".codex/skills")).expect("codex link");
    std::os::unix::fs::symlink(&shared, home.join(".claude/skills")).expect("claude link");

    let assert = install(&db, &home, &["--db-path", "/shared/engram.db"])
        .assert()
        .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();

    let claude = data["harnesses"]
        .as_array()
        .expect("harnesses")
        .iter()
        .find(|h| h["harness"] == "claude-code")
        .expect("claude-code reported")
        .clone();
    let warning = claude["warning"]
        .as_str()
        .expect("claude-code must warn about the shared directory");
    assert!(warning.contains("codex"), "{warning}");
    assert!(warning.contains("twice"), "{warning}");

    // Codex itself has nothing to warn about: it reads only what it was given.
    let codex = data["harnesses"]
        .as_array()
        .expect("harnesses")
        .iter()
        .find(|h| h["harness"] == "codex")
        .expect("codex reported")
        .clone();
    assert!(codex["warning"].is_null(), "codex: {:?}", codex["warning"]);
}

/// A project under a dotted directory is reachable.
///
/// `mangle_cwd` replaced only `/`, so `.claude/worktrees/x` was looked for as
/// `-…-.claude-worktrees-x` while the harness had written
/// `-…--claude-worktrees-x`. Ingest reported `NOT_FOUND` — indistinguishable
/// from "that session does not exist" — and every worktree Claude Code creates
/// lives under exactly that path, so the blind spot grew with use.
#[test]
fn ingest_reads_a_project_under_a_dotted_directory() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home");

    // The shape Claude Code creates for a worktree.
    let project = tmp.path().join(".claude/worktrees/peaceful-jones");
    std::fs::create_dir_all(&project).expect("create worktree dir");
    std::fs::write(project.join(".git"), "gitdir: elsewhere\n").expect("pin the git root");
    plant_claude_transcript(&home, &project, "sess-dotted");

    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "claude-code", "--session", "all"],
    )
    .assert()
    .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();

    assert_eq!(data["sessions"].as_array().expect("sessions").len(), 1);
    assert!(
        data["inserted"].as_u64().expect("inserted") > 0,
        "a dotted path must not read as an empty harness: {data}"
    );
}

/// `--cwd` names the project, so it must name the scope too.
///
/// Reading another project's transcripts while filing them under the caller's
/// own scope is silent mis-filing: the response said `scope_origin: "git-root"`
/// and looked entirely correct. Importing many projects from one terminal put
/// all of them in one scope.
#[test]
fn ingest_cwd_sets_the_scope_and_explicit_scope_still_wins() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create fake home");

    // Two projects: one we stand in, one we point at.
    let here = pinned_project(&tmp);
    let elsewhere = tmp.path().join("other-project");
    std::fs::create_dir_all(&elsewhere).expect("create other project");
    std::fs::write(elsewhere.join(".git"), "gitdir: elsewhere\n").expect("pin the git root");
    plant_claude_transcript(&home, &elsewhere, "sess-elsewhere");

    let cwd = elsewhere.to_string_lossy().into_owned();
    let assert = ingest(
        &db,
        &home,
        &here,
        &[
            "--harness",
            "claude-code",
            "--cwd",
            &cwd,
            "--session",
            "all",
            "--dry-run",
        ],
    )
    .assert()
    .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["scope"], "other-project", "scope must follow --cwd");
    assert_eq!(data["scope_origin"], "git-root");

    // An explicit scope still beats the inferred one.
    let assert = ingest(
        &db,
        &home,
        &here,
        &[
            "--harness",
            "claude-code",
            "--cwd",
            &cwd,
            "--scope",
            "pinned",
            "--session",
            "all",
            "--dry-run",
        ],
    )
    .assert()
    .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["scope"], "pinned");
    assert_eq!(data["scope_origin"], "explicit");
}

/// An `engram import` invocation against a project directory.
fn import(db: &Path, project: &Path, args: &[&str]) -> Command {
    let mut cmd = engram(db);
    cmd.current_dir(project);
    cmd.arg("import");
    cmd.args(args);
    cmd
}

/// Writes a small engram archive into `<project>/chat/`.
fn plant_archive(project: &Path, name: &str, body: &str) -> std::path::PathBuf {
    let dir = project.join("chat");
    std::fs::create_dir_all(&dir).expect("create chat dir");
    let path = dir.join(name);
    std::fs::write(&path, body).expect("write archive");
    path
}

const ARCHIVE: &str = "\\input texinfo @c -*-texinfo-*-\n\
     @documentencoding UTF-8\n\
     @settitle Chat history for scope: whatever\n\n\
     @c Generated by `engram save-chat`. Edits are overwritten.\n\
     @node Top\n\
     @top Chat history for scope: whatever\n\n\
     @chapter Message by claude-code (user) at 2026-07-26T00:04:16.394Z\n\
     please fix the flag\n\n\
     @chapter Message by claude-code (assistant) at 2026-07-26T00:05:38.892Z\n\
     Renamed it and re-ran the gate.\n\n\
     @chapter Message by test-model (note) at 2026-07-26T00:06:00.000Z\n\
     archived for later\n\
     @bye\n";

/// Round-trips what `save-chat` writes, which engram could not read back.
///
/// The scope comes from the directory the archive sits in, not from the
/// `@settitle` line — recorded scopes in the real corpus are inconsistent
/// (bare names, paths, absolute paths, branch names), so the containing
/// project is the reliable signal.
#[test]
fn import_reads_an_engram_archive_and_is_idempotent() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let project = pinned_project(&tmp);
    plant_archive(&project, "2026-07-26T00-00-00Z.texi", ARCHIVE);

    let assert = import(&db, &project, &["chat"]).assert().success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["inserted"], 3);
    assert_eq!(
        data["scopes"][0], "project",
        "scope is the containing project"
    );
    assert_eq!(data["files"][0]["format"], "engram-texinfo");
    assert_eq!(data["files"][0]["approximate_times"], false);

    // The third role survives rather than being coerced.
    let assert = engram(&db)
        .args(["recall", "--scope", "project", "--limit", "10"])
        .assert()
        .success();
    let roles: Vec<String> = parse_single_line_json(&assert.get_output().stdout)["data"]
        .as_array()
        .expect("memories")
        .iter()
        .map(|m| m["role"].as_str().unwrap_or_default().to_string())
        .collect();
    assert!(roles.contains(&"note".to_string()), "roles: {roles:?}");
    assert!(roles.contains(&"user".to_string()));
    assert!(roles.contains(&"assistant".to_string()));

    // Identity is the content, so a second run writes nothing.
    let assert = import(&db, &project, &["chat"]).assert().success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["inserted"], 0);
    assert_eq!(data["skipped_existing"], 3);
}

/// A file that is not a transcript is skipped with a reason, not an error.
///
/// A `chat/` directory accumulates whatever was dropped in it — the real one
/// held a standalone HTML palette editor alongside real archives. Sniffing
/// content rather than extension is what keeps that out, and reporting the
/// skip is what distinguishes "found nothing" from "could not read nine
/// files".
#[test]
fn import_skips_what_it_cannot_recognise_and_says_so() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let project = pinned_project(&tmp);
    plant_archive(&project, "real.texi", ARCHIVE);
    plant_archive(
        &project,
        "palette.html",
        "<!doctype html>\n<title>Palette Lab</title>\n<style>:root{}</style>\n",
    );

    let assert = import(&db, &project, &["chat"]).assert().success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();

    assert_eq!(data["files"].as_array().expect("files").len(), 1);
    let skipped = data["skipped"].as_array().expect("skipped");
    assert_eq!(skipped.len(), 1);
    assert!(
        skipped[0]["path"]
            .as_str()
            .expect("path")
            .ends_with(".html"),
        "{skipped:?}"
    );
    assert!(
        skipped[0]["reason"]
            .as_str()
            .expect("reason")
            .contains("no known export format"),
        "{skipped:?}"
    );
}

/// One run over several projects files each into its own scope.
#[test]
fn import_files_each_project_into_its_own_scope() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");

    for name in ["alpha", "beta"] {
        let project = tmp.path().join(name);
        std::fs::create_dir_all(&project).expect("create project");
        std::fs::write(project.join(".git"), "gitdir: elsewhere\n").expect("pin git root");
        plant_archive(&project, "a.texi", ARCHIVE);
    }

    let here = pinned_project(&tmp);
    let alpha = tmp.path().join("alpha").to_string_lossy().into_owned();
    let beta = tmp.path().join("beta").to_string_lossy().into_owned();
    let assert = import(&db, &here, &[&alpha, &beta, "--recursive"])
        .assert()
        .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();

    let mut scopes: Vec<String> = data["scopes"]
        .as_array()
        .expect("scopes")
        .iter()
        .map(|s| s.as_str().unwrap_or_default().to_string())
        .collect();
    scopes.sort();
    assert_eq!(scopes, vec!["alpha".to_string(), "beta".to_string()]);
}

/// Timestamp-less exports are ordered, flagged, and still importable.
#[test]
fn import_synthesises_ordered_times_for_a_markdown_export() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let project = pinned_project(&tmp);
    plant_archive(
        &project,
        "session.md",
        "# Project\n\n**Session ID:** ses_x\n**Created:** 7/7/2026, 9:39:41 PM\n\n---\n\n\
         ## User\n\nfix the build\n\n---\n\n\
         ## Assistant (Build · Model · 4.7s)\n\n\
         ## Root Cause Analysis\n\nthe flag moved\n\n---\n",
    );

    let assert = import(&db, &project, &["chat"]).assert().success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["files"][0]["format"], "opencode-markdown");
    assert_eq!(data["files"][0]["approximate_times"], true);
    assert_eq!(
        data["inserted"], 2,
        "a heading inside a reply is not a turn"
    );

    // Order is exact even though the absolute times are not.
    let assert = engram(&db)
        .args(["recall", "--scope", "project"])
        .assert()
        .success();
    let mems = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    let times: Vec<&str> = mems
        .as_array()
        .expect("memories")
        .iter()
        .map(|m| m["created_at"].as_str().unwrap_or_default())
        .collect();
    assert!(times[0] < times[1], "{times:?}");
    assert!(times[0].starts_with("2026-07-07T21:39:41"), "{times:?}");
}

/// A dry run must report what the real run will, which means consulting the
/// store. It used to claim every turn was new: one preview said `inserted:
/// 403, skipped_existing: 0` seconds before the real run inserted 5.
#[test]
fn ingest_dry_run_counts_turns_already_stored() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_claude_transcript(&home, &project, "session-basic");

    let args = ["--harness", "claude-code", "--scope", "ing"];
    ingest(&db, &home, &project, &args).assert().success();

    let assert = ingest(&db, &home, &project, &[&args[..], &["--dry-run"]].concat())
        .assert()
        .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["inserted"], 0, "a stored session is not new: {data}");
    assert_eq!(data["skipped_existing"], 4);
    assert!(
        data.get("existing_in_other_scopes").is_none(),
        "same scope is not 'elsewhere': {data}"
    );
}

/// Re-capturing under a new scope moves nothing, because a turn's id does not
/// include its scope. Both the preview and the real run must say where the
/// turns actually are, or a re-scope attempt reads as a success.
#[test]
fn ingest_reports_turns_stored_under_another_scope() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_claude_transcript(&home, &project, "session-basic");

    ingest(
        &db,
        &home,
        &project,
        &["--harness", "claude-code", "--scope", "lamprey"],
    )
    .assert()
    .success();

    for extra in [&["--dry-run"][..], &[][..]] {
        let args = [
            &["--harness", "claude-code", "--scope", "bravais"][..],
            extra,
        ]
        .concat();
        let assert = ingest(&db, &home, &project, &args).assert().success();
        let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
        assert_eq!(data["inserted"], 0, "{extra:?}: {data}");
        assert_eq!(data["skipped_existing"], 4);
        assert_eq!(data["existing_in_other_scopes"]["lamprey"], 4, "{data}");
    }
    assert!(recall_data(&db, "bravais").is_empty());
}

/// `import --dry-run` previews duplicates across files the way the real run
/// stores them: once.
#[test]
fn import_dry_run_counts_stored_and_repeated_messages() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let project = pinned_project(&tmp);
    plant_archive(&project, "a.texi", ARCHIVE);
    plant_archive(&project, "b.texi", ARCHIVE);

    let assert = import(&db, &project, &["chat", "--dry-run"])
        .assert()
        .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["inserted"], 3, "two copies of one archive: {data}");
    assert_eq!(data["skipped_existing"], 3);

    import(&db, &project, &["chat"]).assert().success();
    let assert = import(&db, &project, &["chat", "--dry-run"])
        .assert()
        .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["inserted"], 0, "{data}");
    assert_eq!(data["skipped_existing"], 6);
}

/// Claude Code files a session under the directory it *started* in. A
/// session launched at the umbrella and then working in a sub-project could
/// not be found from the sub-project: `NOT_FOUND` for `latest`. The harness
/// names its own session, so engram looks it up by id, anywhere.
#[test]
fn ingest_finds_its_own_session_filed_under_another_directory() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    let launched_at = tmp.path().join("umbrella");
    std::fs::create_dir_all(&launched_at).expect("create launch dir");
    let planted = plant_claude_transcript(&home, &launched_at, "sess-mine");

    // Without the id, the project directory genuinely has nothing.
    ingest(
        &db,
        &home,
        &project,
        &["--harness", "claude-code", "--dry-run"],
    )
    .assert()
    .code(3);

    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "claude-code", "--dry-run"],
    )
    .env("CLAUDE_CODE_SESSION_ID", "sess-mine")
    .assert()
    .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["sessions"][0]["session_id"], "sess-mine");
    assert_eq!(
        data["sessions"][0]["path"],
        planted.to_string_lossy().as_ref()
    );
    assert_eq!(
        data["scope"], "project",
        "scope still follows where the work is happening"
    );

    // An explicit id is found the same way, with or without the variable.
    ingest(
        &db,
        &home,
        &project,
        &[
            "--harness",
            "claude-code",
            "--session",
            "sess-mine",
            "--dry-run",
        ],
    )
    .assert()
    .success();
}

/// The newest transcript in a directory is not necessarily this session's —
/// two sessions can share a project. The id wins over recency.
#[test]
fn ingest_prefers_its_own_session_over_the_newest() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    let mine = plant_claude_transcript(&home, &project, "sess-mine");
    let other = plant_claude_transcript(&home, &project, "sess-other");
    // Make the other session unambiguously the newest file.
    let older = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(&mine)
        .and_then(|f| f.set_modified(older))
        .expect("age my transcript");
    drop(other);

    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "claude-code", "--dry-run"],
    )
    .env("CLAUDE_CODE_SESSION_ID", "sess-mine")
    .assert()
    .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["sessions"][0]["session_id"], "sess-mine", "{data}");
}

/// A named session with no transcript is an error naming the session — never
/// a silent fall back to some other session's transcript.
#[test]
fn ingest_with_an_unknown_own_session_fails_without_guessing() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_claude_transcript(&home, &project, "sess-other");

    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "claude-code", "--json"],
    )
    .env("CLAUDE_CODE_SESSION_ID", "sess-gone")
    .assert()
    .code(3);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).into_owned();
    assert!(stderr.contains("sess-gone"), "{stderr}");
    assert!(recall_data(&db, "project").is_empty(), "nothing guessed");

    // A traversal-shaped id finds nothing rather than escaping the tree.
    ingest(
        &db,
        &home,
        &project,
        &["--harness", "claude-code", "--dry-run"],
    )
    .env("CLAUDE_CODE_SESSION_ID", "../../etc/passwd")
    .assert()
    .code(3);
}

/// `--cwd` reads another project, whose latest session is not ours.
#[test]
fn ingest_cwd_ignores_the_own_session_variable() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    let elsewhere = tmp.path().join("other-project");
    std::fs::create_dir_all(&elsewhere).expect("create other project");
    plant_claude_transcript(&home, &elsewhere, "sess-elsewhere");
    let cwd = elsewhere.to_string_lossy().into_owned();

    let assert = ingest(
        &db,
        &home,
        &project,
        &["--harness", "claude-code", "--cwd", &cwd, "--dry-run"],
    )
    .env("CLAUDE_CODE_SESSION_ID", "sess-mine")
    .assert()
    .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["sessions"][0]["session_id"], "sess-elsewhere");
}

/// A linked worktree files under its repository's name, not its own
/// throwaway directory name; `rule sync` still writes into the worktree.
#[test]
fn a_linked_worktree_takes_its_repository_scope() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let main = tmp.path().join("bravais");
    std::fs::create_dir_all(main.join(".git")).expect("create .git");
    std::fs::write(main.join(".git/HEAD"), "ref: refs/heads/main\n").expect("HEAD");
    let gitdir = main.join(".git/worktrees/lamprey");
    std::fs::create_dir_all(&gitdir).expect("create worktree gitdir");
    std::fs::write(gitdir.join("commondir"), "../..\n").expect("commondir");
    let worktree = main.join(".claude/worktrees/lamprey");
    std::fs::create_dir_all(&worktree).expect("create worktree");
    std::fs::write(
        worktree.join(".git"),
        format!("gitdir: {}\n", gitdir.display()),
    )
    .expect("pointer");

    engram(&db)
        .current_dir(&worktree)
        .args([
            "rule",
            "add",
            "--id",
            "wt-rule",
            "--agent",
            "t",
            "Always test.",
        ])
        .assert()
        .success();
    let assert = engram(&db)
        .current_dir(&worktree)
        .args(["rule", "sync", "--json"])
        .assert()
        .success();
    let out = parse_single_line_json(&assert.get_output().stdout);
    assert_eq!(out["data"]["scope"], "bravais", "{out}");
    assert_eq!(out["data"]["scope_origin"], "git-worktree");
    assert!(
        worktree.join("AGENTS.md").exists(),
        "sync writes into the worktree, not the main checkout"
    );
    assert!(!main.join("AGENTS.md").exists());
}

fn remember_in(db: &Path, scope: &str, text: &str) {
    engram(db)
        .args(["remember", "--agent", "t", "--scope", scope, text])
        .assert()
        .success();
}

fn rule_in(db: &Path, scope: &str, id: &str, text: &str) {
    engram(db)
        .args([
            "rule", "add", "--id", id, "--scope", scope, "--agent", "t", text,
        ])
        .assert()
        .success();
}

fn rule_count(db: &Path, scope: &str) -> u64 {
    let assert = engram(db)
        .args(["rule", "list", "--scope", scope])
        .assert()
        .success();
    parse_single_line_json(&assert.get_output().stdout)["data"]["count"]
        .as_u64()
        .expect("count")
}

fn notes(db: &Path, scope: &str) -> usize {
    recall_data(db, scope)
        .iter()
        .filter(|m| m["role"] != "rule")
        .count()
}

fn rescope(db: &Path, args: &[&str]) -> Command {
    let mut cmd = engram(db);
    cmd.arg("rescope");
    cmd.args(args);
    cmd
}

/// The whole scope moves — memories, rules, and the facts extracted from
/// them — but only with `--yes`. Until this existed the only way to fix a
/// mis-filed scope was a hand-written `UPDATE`.
#[test]
fn rescope_moves_a_scope_only_with_consent() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    remember_in(&db, "lamprey", "Decided: the sync stays synchronous.");
    remember_in(&db, "lamprey", "an ordinary note");
    rule_in(&db, "lamprey", "no-unwrap", "Never unwrap in library code.");
    engram(&db)
        .args(["consolidate", "--extract", "--scope", "lamprey"])
        .assert()
        .success();

    let assert = rescope(&db, &["--from", "lamprey", "--to", "bravais"])
        .assert()
        .success();
    let out = parse_single_line_json(&assert.get_output().stdout);
    let data = &out["data"];
    assert_eq!(data["memories"], 2, "{out}");
    assert_eq!(data["rules"], 1);
    assert_eq!(data["facts"], 1);
    assert_eq!(data["applied"], false);
    assert_eq!(notes(&db, "lamprey"), 2, "a report must not move anything");

    // --dry-run wins over --yes.
    rescope(
        &db,
        &["--from", "lamprey", "--to", "bravais", "--yes", "--dry-run"],
    )
    .assert()
    .success();
    assert_eq!(notes(&db, "lamprey"), 2);

    let assert = rescope(&db, &["--from", "lamprey", "--to", "bravais", "--yes"])
        .assert()
        .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["applied"], true);
    assert!(
        data["next_step"]
            .as_str()
            .unwrap_or_default()
            .contains("rule sync"),
        "moved rules need a sync: {data}"
    );
    assert_eq!(notes(&db, "lamprey"), 0);
    assert_eq!(notes(&db, "bravais"), 2);
    assert_eq!(rule_count(&db, "bravais"), 1);

    // The facts followed their parents: a preview of the reverse move sees them.
    let assert = rescope(&db, &["--from", "bravais", "--to", "elsewhere"])
        .assert()
        .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["facts"], 1, "{data}");

    // And search still finds the moved text under its new scope.
    let assert = engram(&db)
        .args(["search", "synchronous", "--scope", "bravais"])
        .assert()
        .success();
    let hits = parse_single_line_json(&assert.get_output().stdout)["data"]
        .as_array()
        .expect("hits")
        .len();
    assert_eq!(hits, 1);
}

/// Rule ids are unique per scope. A clash refuses the whole move — moving
/// the memories and leaving the rules behind would split one scope's policy.
#[test]
fn rescope_refuses_a_rule_id_present_in_both_scopes() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    remember_in(&db, "lamprey", "a note");
    rule_in(&db, "lamprey", "shared-id", "One version.");
    rule_in(&db, "bravais", "shared-id", "Another version.");

    let assert = rescope(&db, &["--from", "lamprey", "--to", "bravais"])
        .assert()
        .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(
        data["conflicts"][0], "shared-id",
        "the report names it: {data}"
    );

    let assert = rescope(
        &db,
        &["--from", "lamprey", "--to", "bravais", "--yes", "--json"],
    )
    .assert()
    .code(5);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).into_owned();
    assert!(stderr.contains("shared-id"), "{stderr}");
    assert_eq!(notes(&db, "lamprey"), 1, "nothing moved");
    assert_eq!(rule_count(&db, "lamprey"), 1);
}

/// A mistyped scope is an error, not a successful move of nothing.
#[test]
fn rescope_rejects_an_empty_or_identical_scope() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    remember_in(&db, "lamprey", "a note");

    rescope(&db, &["--from", "lampery", "--to", "bravais", "--yes"])
        .assert()
        .code(3);
    rescope(&db, &["--from", "lamprey", "--to", "lamprey"])
        .assert()
        .code(2);
    rescope(&db, &["--from", "lamprey", "--to", "  "])
        .assert()
        .code(2);
}

/// `--session` moves one captured conversation and nothing else in the scope.
/// No column records a memory's session; the turn ids are re-derived from the
/// transcript, exactly as `ingest` derived them.
#[test]
fn rescope_session_moves_only_that_sessions_turns() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_claude_transcript(&home, &project, "sess-a");
    ingest(
        &db,
        &home,
        &project,
        &["--harness", "claude-code", "--scope", "lamprey"],
    )
    .assert()
    .success();
    remember_in(&db, "lamprey", "a note that belongs here");
    rule_in(
        &db,
        "lamprey",
        "stays-put",
        "Rules never move with a session.",
    );

    let assert = rescope(
        &db,
        &[
            "--from",
            "lamprey",
            "--to",
            "bravais",
            "--session",
            "sess-a",
            "--harness",
            "claude-code",
            "--yes",
        ],
    )
    .env("HOME", &home)
    .current_dir(&project)
    .assert()
    .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["memories"], 4, "{data}");
    assert_eq!(data["rules"], 0);
    assert_eq!(data["session"]["id"], "sess-a");
    assert_eq!(notes(&db, "bravais"), 4);
    assert_eq!(notes(&db, "lamprey"), 1, "the unrelated note stays");
    assert_eq!(rule_count(&db, "lamprey"), 1, "the rule stays");

    // A session that cannot be found names where to look.
    let assert = rescope(
        &db,
        &[
            "--from",
            "lamprey",
            "--to",
            "bravais",
            "--session",
            "sess-missing",
            "--harness",
            "claude-code",
            "--json",
        ],
    )
    .env("HOME", &home)
    .current_dir(&project)
    .assert()
    .code(3);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).into_owned();
    assert!(stderr.contains("--cwd"), "{stderr}");
}

/// Session-only flags are refused without `--session`, rather than silently
/// ignored — a caller that passed `--cwd` believed it was doing something.
#[test]
fn rescope_session_flags_require_a_session() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    remember_in(&db, "lamprey", "a note");
    rescope(
        &db,
        &["--from", "lamprey", "--to", "bravais", "--cwd", "/tmp"],
    )
    .assert()
    .code(2);
    assert_eq!(notes(&db, "lamprey"), 1);
}

/// A Claude Code session is filed under the directory it *started* in. Since
/// `rescope --session` uses the same id lookup as `ingest`, it finds such a
/// session from anywhere — the pathfinder case — without `--cwd`.
#[test]
fn rescope_session_finds_a_session_filed_under_another_directory() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    let launched_at = tmp.path().join("umbrella");
    std::fs::create_dir_all(&launched_at).expect("create launch dir");
    plant_claude_transcript(&home, &launched_at, "sess-moved");
    let cwd = launched_at.to_string_lossy().into_owned();
    ingest(
        &db,
        &home,
        &project,
        &[
            "--harness",
            "claude-code",
            "--cwd",
            &cwd,
            "--session",
            "sess-moved",
            "--scope",
            "umbrella",
        ],
    )
    .assert()
    .success();

    let assert = rescope(
        &db,
        &[
            "--from",
            "umbrella",
            "--to",
            "project",
            "--session",
            "sess-moved",
            "--harness",
            "claude-code",
            "--yes",
        ],
    )
    .env("HOME", &home)
    .current_dir(&project)
    .assert()
    .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["memories"], 4, "{data}");
    assert_eq!(notes(&db, "project"), 4);
}

/// Outside a git tree a project's archives sit in `<project>/chat/`, and the
/// scope cascade's last step names the directory — so every such project was
/// filed under one scope called `chat`. The chat directory's parent is the
/// project. `chats/` is the same container under another name.
#[test]
fn import_files_a_non_git_chat_dir_under_its_parent() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    // Deliberately no `pinned_project`: the case under test is the absence of
    // any git tree. That depends on the host — a `/tmp/.git` with a `HEAD`
    // puts the temp dir inside a working tree, where the cascade correctly
    // names that repository instead. The path logic itself is unit-tested
    // host-independently in `main.rs`; here, skip loudly rather than fail on
    // host state.
    if let Some(repo) = tmp.path().ancestors().find(|a| {
        let git = a.join(".git");
        git.is_file() || git.join("HEAD").exists()
    }) {
        eprintln!(
            "skipping: temp dir is inside the git tree at {}",
            repo.display()
        );
        return;
    }
    let alpha = tmp.path().join("alpha");
    let beta = tmp.path().join("beta");
    plant_archive(&alpha, "a.texi", ARCHIVE);
    let chats = beta.join("chats");
    std::fs::create_dir_all(&chats).expect("create chats dir");
    std::fs::write(
        chats.join("b.texi"),
        ARCHIVE.replace("please fix", "please test"),
    )
    .expect("write archive");

    let a = alpha.join("chat").to_string_lossy().into_owned();
    let b = chats.to_string_lossy().into_owned();
    let assert = import(&db, tmp.path(), &[&a, &b]).assert().success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(
        data["scopes"],
        serde_json::json!(["alpha", "beta"]),
        "{data}"
    );
    assert_eq!(data["files"][0]["scope"], "alpha");

    // Archives organized into subdirectories still name the project.
    let nested = alpha.join("chat").join("2026");
    std::fs::create_dir_all(&nested).expect("create nested dir");
    std::fs::write(
        nested.join("c.texi"),
        ARCHIVE.replace("please fix", "please ship"),
    )
    .expect("write nested archive");
    let assert = import(&db, tmp.path(), &["--recursive", &a])
        .assert()
        .success();
    let data = parse_single_line_json(&assert.get_output().stdout)["data"].clone();
    assert_eq!(data["scopes"], serde_json::json!(["alpha"]), "{data}");
}

/// Runs `ingest` twice for `harness` in `project` and returns
/// (sessions listed, inserted on the first run, inserted on the second).
fn ingest_twice(db: &Path, home: &Path, project: &Path, harness: &str) -> (usize, i64, i64) {
    let listed = ingest(db, home, project, &["--harness", harness, "--list"])
        .assert()
        .success();
    let listed = parse_single_line_json(&listed.get_output().stdout)["data"]["sessions"]
        .as_array()
        .expect("sessions")
        .len();
    let mut inserted = [0, 0];
    for slot in &mut inserted {
        let run = ingest(
            db,
            home,
            project,
            &["--harness", harness, "--session", "all", "--scope", "r"],
        )
        .assert()
        .success();
        *slot = parse_single_line_json(&run.get_output().stdout)["data"]["inserted"]
            .as_i64()
            .expect("inserted");
    }
    (listed, inserted[0], inserted[1])
}

/// Synthetic Grok session: conversation on ACP's `session/update`, machinery
/// on the vendor method, as the real `updates.jsonl` splits them.
fn plant_grok(home: &Path, cwd: &Path, id: &str) {
    let encoded = cwd.to_string_lossy().replace('/', "%2F");
    let dir = home.join(".grok/sessions").join(encoded).join(id);
    std::fs::create_dir_all(&dir).expect("grok dir");
    let line = |second: i64, method: &str, update: serde_json::Value| {
        serde_json::json!({"timestamp": second, "method": method,
            "params": {"sessionId": id, "update": update}})
        .to_string()
    };
    let text = |kind: &str, text: &str| serde_json::json!({"sessionUpdate": kind, "content": {"type": "text", "text": text}});
    let lines = [
        line(
            1_793_114_928,
            "_x.ai/session/update",
            serde_json::json!({"sessionUpdate": "hook_execution", "event_name": "session_start"}),
        ),
        line(
            1_793_114_986,
            "session/update",
            text("user_message_chunk", "synthetic question"),
        ),
        line(
            1_793_114_994,
            "session/update",
            text("agent_message_chunk", "synthetic answer"),
        ),
        line(
            1_793_115_028,
            "_x.ai/session/update",
            serde_json::json!({"sessionUpdate": "turn_completed", "stop_reason": "end_turn"}),
        ),
    ];
    std::fs::write(dir.join("updates.jsonl"), lines.join("\n") + "\n").expect("updates");
}

#[test]
fn grok_reads_exact_workspace_sessions_idempotently() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_grok(&home, &project, "g1");
    // A session run in a child directory belongs to the child, not to us.
    plant_grok(&home, &project.join("child"), "g2");
    assert_eq!(ingest_twice(&db, &home, &project, "grok"), (1, 2, 0));
}

/// Synthetic Kimi session directory with a main wire log.
fn plant_kimi(home: &Path, id: &str, protocol: &str, state_work_dir: Option<&Path>) {
    let dir = home.join(".kimi-code/sessions/wd_p_0").join(id);
    std::fs::create_dir_all(dir.join("agents/main")).expect("kimi dir");
    if let Some(work_dir) = state_work_dir {
        std::fs::write(
            dir.join("state.json"),
            serde_json::json!({"workDir": work_dir}).to_string(),
        )
        .expect("state");
    }
    let lines = [
        serde_json::json!({"type": "metadata", "protocol_version": protocol}).to_string(),
        serde_json::json!({"type": "turn.prompt", "origin": {"kind": "user"}, "time": 1_781_305_535_254_i64,
            "input": [{"type": "text", "text": "synthetic question"}]})
        .to_string(),
        serde_json::json!({"type": "context.append_loop_event", "time": 1_781_305_537_000_i64,
            "event": {"type": "content.part", "uuid": format!("{id}-p1"),
                "part": {"type": "text", "text": "synthetic answer"}}})
        .to_string(),
    ];
    std::fs::write(dir.join("agents/main/wire.jsonl"), lines.join("\n") + "\n").expect("wire");
}

#[test]
fn kimi_reads_timed_sessions_and_refuses_untimed_ones() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_kimi(&home, "session_timed", "1.4", Some(&project));
    // Attributed only through the index, as most real sessions are.
    plant_kimi(&home, "session_indexed", "1.5", None);
    plant_kimi(&home, "ses_untimed", "1.0", None);
    let index = ["session_indexed", "ses_untimed"]
        .iter()
        .map(|id| serde_json::json!({"sessionId": id, "workDir": project}).to_string())
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(home.join(".kimi-code/session_index.jsonl"), index + "\n").expect("index");

    assert_eq!(ingest_twice(&db, &home, &project, "kimi"), (2, 4, 0));

    let refused = ingest(
        &db,
        &home,
        &project,
        &["--harness", "kimi", "--session", "ses_untimed"],
    )
    .assert()
    .failure()
    .code(2);
    assert!(refused.get_output().stdout.is_empty());
    let err = parse_single_line_json(&refused.get_output().stderr);
    let message = err["error"]["message"].as_str().expect("message");
    assert!(message.contains("cannot be read"), "{message}");
    // `kimi export` writes a zip that `engram import` cannot read, so the
    // hint must not send the user there.
    let hint = err["error"]["hint"].as_str().expect("hint");
    assert!(!hint.contains("kimi export"), "{hint}");
    assert!(hint.contains("remember"), "{hint}");
}

/// Synthetic Deep Code project: an index naming its path, and one session.
fn plant_deepcode(home: &Path, code: &str, original: &Path, id: &str) {
    let dir = home.join(".deepcode/projects").join(code);
    std::fs::create_dir_all(&dir).expect("deepcode dir");
    std::fs::write(
        dir.join("sessions-index.json"),
        serde_json::json!({"version": 1, "entries": [], "originalPath": original}).to_string(),
    )
    .expect("index");
    let message = |mid: &str, role: &str, content: &str| {
        serde_json::json!({"id": mid, "sessionId": id, "role": role, "content": content,
            "contentParams": null, "messageParams": null, "compacted": false, "visible": true,
            "createTime": "2026-06-14T23:23:43.001Z", "updateTime": "2026-06-14T23:23:43.001Z"})
        .to_string()
    };
    let lines = [
        message(&format!("{id}-0"), "system", "You are Deep Code"),
        message(&format!("{id}-1"), "user", "synthetic question"),
        message(&format!("{id}-2"), "assistant", "synthetic answer"),
    ];
    std::fs::write(dir.join(format!("{id}.jsonl")), lines.join("\n") + "\n").expect("session");
}

#[test]
fn deepcode_reads_sessions_by_original_path() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("test.db");
    let (home, project) = ingest_fixture(&tmp);
    plant_deepcode(&home, "-project", &project, "d1");
    plant_deepcode(&home, "-project-child", &project.join("child"), "d2");
    assert_eq!(ingest_twice(&db, &home, &project, "deepcode"), (1, 2, 0));
}
