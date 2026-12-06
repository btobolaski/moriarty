//! Unit tests for the pi session log parser.
//!
//! These tests pin the current on-disk format and related serde contracts.
//! Most feed a small, representative JSON snippet through [`parse_line`] and
//! assert on the typed result, while others pin serialization behavior or
//! shape-routing assumptions that the parser relies on.

use std::{cmp::Ordering, error::Error as _, path::PathBuf};

use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::*;

const FIXED_TIMESTAMP: &str = "2026-04-25T01:48:25.742Z";
const MESSAGE_TIMESTAMP: i64 = 1_700_000_000;
const SESSION_ID: &str = "019dc252-e50e-766c-8182-d654b46881af";
const SHEPARD_EVENT_ID: &str =
    "76ab74cd-3905-4229-a11f-ca7f27da111f:0001790380837905-de004eec-5f0a-4e21-8b4b-57653972c41e";

#[derive(Clone, Copy)]
struct AssistantFixture<'a> {
    api: &'a str,
    provider: &'a str,
    model: &'a str,
    stop_reason: &'a str,
    response_id: Option<&'a str>,
    response_model: Option<&'a str>,
    raw_stop_reason: Option<&'a str>,
    error_message: Option<&'a str>,
}

impl<'a> AssistantFixture<'a> {
    fn new(api: &'a str, provider: &'a str, model: &'a str, stop_reason: &'a str) -> Self {
        Self {
            api,
            provider,
            model,
            stop_reason,
            response_id: None,
            response_model: None,
            raw_stop_reason: None,
            error_message: None,
        }
    }

    fn with_response_id(self, response_id: &'a str) -> Self {
        Self {
            response_id: Some(response_id),
            ..self
        }
    }

    fn with_response_model(self, response_model: &'a str) -> Self {
        Self {
            response_model: Some(response_model),
            ..self
        }
    }

    fn with_raw_stop_reason(self, raw_stop_reason: &'a str) -> Self {
        Self {
            raw_stop_reason: Some(raw_stop_reason),
            ..self
        }
    }

    fn with_error_message(self, error_message: &'a str) -> Self {
        Self {
            error_message: Some(error_message),
            ..self
        }
    }
}

fn parse(value: Value) -> PiLogLine {
    let raw = value.to_string();
    let parsed = parse_line(raw.as_str());
    parsed.unwrap_or_else(|e| panic!("failed to parse: {e}\nJSON: {raw}"))
}

fn parse_err(value: Value) -> ParseError {
    let raw = value.to_string();
    let Err(error) = parse_line(raw.as_str()) else {
        panic!("expected parse error\nJSON: {raw}");
    };
    error
}

fn message_line_json(id: &str, parent_id: &str, message: Value) -> Value {
    json!({
        "type": "message",
        "id": id,
        "parentId": parent_id,
        "timestamp": FIXED_TIMESTAMP,
        "message": message,
    })
}

fn session_json(cwd: &str) -> Value {
    json!({
        "type": "session",
        "version": 1,
        "id": SESSION_ID,
        "timestamp": FIXED_TIMESTAMP,
        "cwd": cwd,
    })
}

fn session_info_json(name: &str) -> Value {
    json!({
        "type": "session_info",
        "id": "child-info-1",
        "parentId": "parent-message-1",
        "timestamp": FIXED_TIMESTAMP,
        "name": name,
    })
}

fn model_change_json(parent_id: Option<&str>, provider: &str, model_id: &str) -> Value {
    json!({
        "type": "model_change",
        "id": "m1",
        "parentId": parent_id,
        "timestamp": FIXED_TIMESTAMP,
        "provider": provider,
        "modelId": model_id,
    })
}

fn thinking_level_change_json(parent_id: &str, thinking_level: &str) -> Value {
    json!({
        "type": "thinking_level_change",
        "id": "t1",
        "parentId": parent_id,
        "timestamp": FIXED_TIMESTAMP,
        "thinkingLevel": thinking_level,
    })
}

fn compaction_json(from_hook: bool) -> Value {
    json!({
        "type": "compaction",
        "id": "c1",
        "parentId": "p1",
        "timestamp": FIXED_TIMESTAMP,
        "summary": "Compacted earlier work",
        "firstKeptEntryId": "e1",
        "tokensBefore": 12345,
        "details": {
            "readFiles": ["src/main.rs", "/tmp/output.log"],
            "modifiedFiles": ["crates/pi_logs/src/parser.rs"]
        },
        "fromHook": from_hook,
    })
}

fn branch_summary_json(from_hook: bool) -> Value {
    json!({
        "type": "branch_summary",
        "id": "b1",
        "parentId": "p1",
        "timestamp": FIXED_TIMESTAMP,
        "fromId": "branch-root-1",
        "summary": "The user explored a different branch before returning here.",
        "details": {
            "readFiles": ["references/hydrogen-rtc/Dockerfile"],
            "modifiedFiles": ["plans/ci-cd-monorepo.md"]
        },
        "fromHook": from_hook,
    })
}

/// Mirrors the real compaction `usage` payload: carries `reasoning` and a
/// `cost.source` of `"pi"`, both of which the parser must tolerate.
fn compaction_usage_json() -> Value {
    json!({
        "input": 90351,
        "output": 1822,
        "cacheRead": 0,
        "cacheWrite": 0,
        "reasoning": 460,
        "totalTokens": 92173,
        "cost": {
            "input": 0.451755,
            "output": 0.05466,
            "cacheRead": 0,
            "cacheWrite": 0,
            "total": 0.5064150000000001,
            "source": "pi",
        },
    })
}

fn user_message_json(text: &str) -> Value {
    message_line_json(
        "u1",
        "p1",
        json!({
            "role": "user",
            "content": [{"type": "text", "text": text}],
            "timestamp": MESSAGE_TIMESTAMP,
        }),
    )
}

fn assistant_usage_json() -> Value {
    json!({
        "input": 10,
        "output": 5,
        "cacheRead": 0,
        "cacheWrite": 0,
        "totalTokens": 15,
        "cost": {
            "input": "0.00003",
            "output": "0.000075",
            "cacheRead": "0",
            "cacheWrite": "0",
            "total": "0.000105",
        },
    })
}

fn insert_optional_field(message: &mut Value, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        message
            .as_object_mut()
            .unwrap()
            .insert(key.to_string(), value);
    }
}

fn assistant_message_json(content: Vec<Value>, fixture: AssistantFixture<'_>) -> Value {
    let mut message = json!({
        "role": "assistant",
        "content": content,
        "api": fixture.api,
        "provider": fixture.provider,
        "model": fixture.model,
        "usage": assistant_usage_json(),
        "stopReason": fixture.stop_reason,
        "timestamp": MESSAGE_TIMESTAMP,
    });

    insert_optional_field(
        &mut message,
        "responseId",
        fixture.response_id.map(Value::from),
    );
    insert_optional_field(
        &mut message,
        "errorMessage",
        fixture.error_message.map(Value::from),
    );
    insert_optional_field(
        &mut message,
        "responseModel",
        fixture.response_model.map(Value::from),
    );
    insert_optional_field(
        &mut message,
        "rawStopReason",
        fixture.raw_stop_reason.map(Value::from),
    );

    message_line_json("a1", "u1", message)
}

fn assistant_tool_call_json(tool_name: &str, arguments: Value) -> Value {
    json!({
        "type": "toolCall",
        "id": "call_1",
        "name": tool_name,
        "arguments": arguments,
    })
}

fn tool_result_message_json(
    tool_name: &str,
    content: Vec<Value>,
    is_error: bool,
    details: Option<Value>,
) -> Value {
    let mut message = json!({
        "role": "toolResult",
        "toolCallId": "call_1",
        "toolName": tool_name,
        "content": content,
        "isError": is_error,
        "timestamp": MESSAGE_TIMESTAMP,
    });

    insert_optional_field(&mut message, "details", details);

    message_line_json("r1", "a1", message)
}

/// Pi times tool execution with the same sub-millisecond clock as assistant
/// turns, so the fractional value must not fail the result.
#[test]
fn tool_result_duration_ms_is_optional_and_fractional() {
    let base = tool_result_message_json(
        "todo",
        vec![json!({"type": "text", "text": "ok"})],
        false,
        None,
    );
    let mut value = base.clone();
    value["message"]["durationMs"] = json!(99.5_f64);
    let result = parse_tool_result_message(value);
    assert_eq!(
        result.duration_ms,
        Some(Decimal::from_str_exact("99.5").unwrap())
    );
    assert_eq!(parse_tool_result_message(base).duration_ms, None);
}

fn tool_result_with_details(tool_name: &str, details: Value) -> ToolResultMessage {
    parse_tool_result_message(tool_result_message_json(
        tool_name,
        vec![json!({"type": "text", "text": "ok"})],
        false,
        Some(details),
    ))
}

/// Pins a shepard tool's routed details two ways: the routed variant must
/// re-parse into the expected union type (its disjoint required fields make
/// a misrouting fail), and the union must serialize back to the wire value.
fn assert_shepard_round_trip<T: Serialize + DeserializeOwned>(
    tool_name: &str,
    payload: Value,
    label: &str,
) {
    let tool = tool_result_with_details(tool_name, payload.clone());
    let Some(details) = tool.details else {
        panic!("{label}: no details")
    };
    let parsed: T = serde_json::from_value(serde_json::to_value(&details).unwrap())
        .unwrap_or_else(|error| panic!("{label}: {error}"));
    assert_eq!(serde_json::to_value(parsed).unwrap(), payload, "{label}");
}

fn lens_full_details(summary: Value) -> Value {
    let mut details = json!({"mode":"full","lspFilesChecked":4,"partial":false,"projectDiagnostics":{"tier":"cheap","filesScanned":4,"diagnostics":2,"runners":["tree-sitter"]},"projectDiagnosticsDelta":{"diagnostics":1,"sources":["knip"],"turnIndex":4},"coldRunners":["trivy"],"coldReasons":{"trivy":"not configured"},"failedAnalyzers":[{"id":"knip","summary":"timed out"}],"analyzerTimingsMs":{"knip":8},"dispositionSuppressed":1,"dispositionSuppressedByLane":{"knip":1},"analyzersCachedAgeMs":{"test-runner":500},"analyzersAborted":false,"analyzersAbortedIds":[],"analyzersUnsafeRoot":false,"projectWalkUnsafeRoot":false,"lspFilesConfirmed":3,"lspFilesUnconfirmed":1,"lspFilesPartiallyCovered":1,"unconfirmedLspServerIds":["yaml"],"unconfirmedLspFiles":["/tmp/example.yaml"],"lspServerBreakdown":{"typescript":{"confirmed":3,"total":4}},"lspPrimaryDiagnosticsCount":1,"lspAuxiliaryDiagnosticsCount":2,"projectScanTruncated":false,"projectGeneratedFileSkips":1,"projectGeneratedNameOnlySkips":2,"projectGeneratedDirSkips":3,"timedOut":true});
    details
        .as_object_mut()
        .expect("lens details object")
        .extend(summary.as_object().expect("lens summary object").clone());
    details
}

fn lsp_batch_details() -> Value {
    serde_json::from_str(r#"{"mode":"batch","filesChecked":2,"concurrency":8,"severity":"error","serverScope":"primary","diagnostics":[],"primaryDiagnosticsCount":0,"auxiliaryDiagnosticsCount":0,"totalDiagnostics":0,"truncated":false,"cleanFiles":1,"unconfirmedFiles":0,"outcomes":[],"outcomeCounts":{"clean":1},"waitMs":2000,"timedOutFiles":2,"incompleteFiles":1,"fileErrors":["read failed"]}"#).expect("valid lsp batch fixture")
}

fn lens_batch_details() -> Value {
    serde_json::from_str(r#"{"mode":"batch","filesChecked":1,"concurrency":8,"severity":"warning","serverScope":"all","source":"lsp","scope":"paths","diagnostics":[],"primaryDiagnosticsCount":0,"auxiliaryDiagnosticsCount":0,"totalDiagnostics":0,"truncated":false,"cleanFiles":1,"unconfirmedFiles":0,"outcomes":[],"outcomeCounts":{"clean":1},"dispositionSuppressed":13,"waitMs":3000,"timedOutFiles":1}"#).expect("valid lens batch fixture")
}

fn bash_execution_message_json(
    command: &str,
    output: &str,
    exit_code: Option<i32>,
    cancelled: bool,
    truncated: bool,
    exclude_from_context: bool,
    full_output_path: Option<&str>,
) -> Value {
    let mut message = json!({
        "role": "bashExecution",
        "command": command,
        "output": output,
        "cancelled": cancelled,
        "truncated": truncated,
        "timestamp": MESSAGE_TIMESTAMP,
        "excludeFromContext": exclude_from_context,
    });

    insert_optional_field(&mut message, "exitCode", exit_code.map(|c| json!(c)));
    insert_optional_field(
        &mut message,
        "fullOutputPath",
        full_output_path.map(Value::from),
    );

    message_line_json("b1", "p1", message)
}

fn custom_json(custom_type: &str, data: Value) -> Value {
    json!({
        "type": "custom",
        "id": "c1",
        "parentId": "p1",
        "timestamp": FIXED_TIMESTAMP,
        "customType": custom_type,
        "data": data,
    })
}

fn custom_message_json(content: &str, custom_type: &str, details: Option<Value>) -> Value {
    let mut message = json!({
        "type": "custom_message",
        "id": "cm1",
        "parentId": "p1",
        "timestamp": FIXED_TIMESTAMP,
        "content": content,
        "display": true,
        "customType": custom_type,
    });

    insert_optional_field(&mut message, "details", details);

    message
}

fn loaded_tool_json(name: &str) -> Value {
    json!({
        "name": name,
        "description": "Read a file",
        "active": true,
        "source": "builtin",
        "scope": "user",
        "origin": "top-level",
    })
}

fn parse_role_message(value: Value) -> RoleMessage {
    let PiLogLine::Message(message) = parse(value) else {
        panic!("expected Message")
    };

    message.message
}

fn parse_assistant_message(content: Vec<Value>, fixture: AssistantFixture<'_>) -> AssistantMessage {
    let RoleMessage::Assistant(assistant) =
        parse_role_message(assistant_message_json(content, fixture))
    else {
        panic!("expected Assistant")
    };

    *assistant
}

fn parse_assistant_with_diagnostics(diagnostics: Value) -> AssistantMessage {
    let fixture = AssistantFixture::new("openai-responses", "openai", "gpt-5.4", "stop");
    let mut value = assistant_message_json(Vec::new(), fixture);
    value["message"]["diagnostics"] = diagnostics;
    let RoleMessage::Assistant(assistant) = parse_role_message(value) else {
        panic!("expected Assistant")
    };
    *assistant
}

fn parse_first_assistant_content(
    content_item: Value,
    fixture: AssistantFixture<'_>,
) -> AssistantContentItem {
    parse_assistant_message(vec![content_item], fixture)
        .content
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("expected assistant content item"))
}

fn parse_assistant_thinking_signature(
    signature: Value,
    api: &str,
    provider: &str,
    model: &str,
) -> ThinkingSignature {
    let AssistantContentItem::Thinking(ThinkingAssistantContent {
        thinking_signature: Some(parsed_signature),
        ..
    }) = parse_first_assistant_content(
        json!({
            "type": "thinking",
            "thinking": "hmm",
            "thinkingSignature": signature,
        }),
        AssistantFixture::new(api, provider, model, "stop"),
    )
    else {
        panic!("expected thinking signature")
    };

    parsed_signature
}

fn parse_tool_call(tool_name: &str, arguments: Value) -> ToolCallContent {
    let AssistantContentItem::ToolCall(tool_call) = parse_first_assistant_content(
        assistant_tool_call_json(tool_name, arguments),
        AssistantFixture::new("openai-responses", "openai", "gpt-5.4", "toolUse"),
    ) else {
        panic!("expected ToolCall")
    };

    *tool_call
}

fn parse_mcp_details(content: Vec<Value>, details: Value) -> McpModeDetails {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "mcp",
        content,
        false,
        Some(details),
    ));

    let Some(ToolResultDetails::Mcp(McpDetails::Mode(details))) = tool_result.details else {
        panic!("expected mode-based Mcp details")
    };

    details
}

fn parse_mcp_call_success(content: Vec<Value>, details: Value) -> McpCallSuccess {
    let McpModeDetails::Call(details) = parse_mcp_details(content, details) else {
        panic!("expected call-mode Mcp details")
    };
    let McpCallDetails::Success(details) = details else {
        panic!("expected successful call details")
    };

    *details
}

fn parse_mcp_call_error(content: Vec<Value>, details: Value) -> McpModeError {
    let McpModeDetails::Call(details) = parse_mcp_details(content, details) else {
        panic!("expected call-mode Mcp details")
    };
    let McpCallDetails::Error(details) = details else {
        panic!("expected failed call details")
    };

    *details
}

fn parse_tool_result_message(value: Value) -> ToolResultMessage {
    let RoleMessage::ToolResult(tool_result) = parse_role_message(value) else {
        panic!("expected ToolResult")
    };

    *tool_result
}

fn parse_subagent_wait_completions(completions: Value) -> Vec<SubagentWaitCompletion> {
    parse_subagent_wait_completions_for_tool("subagent_wait", completions)
}

fn parse_subagent_wait_completions_for_tool(
    tool_name: &str,
    completions: Value,
) -> Vec<SubagentWaitCompletion> {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        tool_name,
        vec![json!({"type": "text", "text": "done"})],
        false,
        Some(json!({"mode": "management", "results": [], "completions": completions})),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    let Some(SubagentWaitOutcome::Completed(completions)) = details.wait_outcome() else {
        panic!("expected completed wait outcome")
    };
    completions
}

// Keep this overlapping Ls/Find details shape shared so the augmentation
// and dispatch tests cannot drift away from the same serde case.
fn parse_ls_lean_ctx_fixture(truncated: bool, compression: Value) -> ToolResultMessage {
    parse_tool_result_message(tool_result_message_json(
        "ls",
        vec![json!({"type": "text", "text": "listing"})],
        false,
        Some(json!({
            "path": "crates",
            "source": "lean-ctx",
            "truncated": truncated,
            "compression": compression,
        })),
    ))
}

fn parse_bash_execution_message(value: Value) -> BashExecutionMessage {
    let RoleMessage::BashExecution(bash_execution) = parse_role_message(value) else {
        panic!("expected BashExecution")
    };

    *bash_execution
}

fn parse_custom_payload(custom_type: &str, data: Value) -> CustomPayload {
    let line = parse(custom_json(custom_type, data));
    let PiLogLine::Custom(custom) = line else {
        panic!("expected Custom")
    };

    custom.payload
}

fn parse_custom_message_payload(
    content: &str,
    custom_type: &str,
    details: Option<Value>,
) -> CustomMessagePayload {
    let line = parse(custom_message_json(content, custom_type, details));
    let PiLogLine::CustomMessage(custom_message) = line else {
        panic!("expected CustomMessage")
    };

    custom_message.payload
}

fn assert_parse_error_contains_any(name: &str, value: Value, expected_fragments: &[&str]) {
    let msg = format!("{}", parse_err(value));
    assert!(
        expected_fragments
            .iter()
            .any(|fragment| msg.contains(fragment)),
        "case {name} expected error to mention one of {expected_fragments:?}: {msg}"
    );
}

fn assert_parse_error_contains_all(name: &str, value: Value, expected_fragments: &[&str]) {
    let msg = format!("{}", parse_err(value));
    for fragment in expected_fragments {
        assert!(
            msg.contains(fragment),
            "case {name} expected error to mention {fragment:?}: {msg}"
        );
    }
}

/// Raw wire form of a line whose text carries lone UTF-16 surrogate escapes
/// (the JSON.stringify ill-formed-provider-string shape); shared by the
/// `parse_line` and `parse_file` retry tests.
const SURROGATE_LINE: &str = r#"{"type":"message","id":"x","parentId":"y","timestamp":"2026-04-25T01:48:25.742Z","message":{"role":"assistant","content":[{"type":"text","text":"regex /[\ud800-\udbff]/ guard"}],"api":"openai-completions","provider":"openrouter","model":"z-ai/glm-5.3-flash","usage":{"input":1,"output":1,"cacheRead":0,"cacheWrite":0,"reasoning":0,"totalTokens":2,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0,"source":"provider"}},"stopReason":"stop","timestamp":1700000000}}"#;

/// Assistant line carrying `text` verbatim (JSON-escaped by serde) so the
/// sanitizer's escape-arm behavior can be exercised through `parse_line`.
fn pi_line_with_raw_text(text: &str) -> String {
    let fixture = AssistantFixture::new(
        "openai-completions",
        "openrouter",
        "z-ai/glm-5.3-flash",
        "stop",
    );
    let line =
        assistant_message_json(vec![json!({"type": "text", "text": "hello"})], fixture).to_string();
    line.replace("\"hello\"", &format!("\"{text}\""))
}

/// Parses a raw message line and returns its first assistant text block.
fn surrogate_line_text(raw: &str) -> String {
    let Ok(PiLogLine::Message(line)) = parse_line(raw) else {
        panic!("expected Message line")
    };
    let RoleMessage::Assistant(assistant) = &line.message else {
        panic!("expected Assistant message")
    };
    let AssistantContentItem::Text(text) = &assistant.content[0] else {
        panic!("expected text block")
    };
    text.text.clone()
}

#[test]
fn parse_line_rewrites_lone_surrogate_escapes() {
    // serde_json reports "unexpected end of hex escape" for this shape; the
    // retry must surface it as U+FFFD replacements around the literal text.
    assert_eq!(
        surrogate_line_text(SURROGATE_LINE),
        "regex /[\u{FFFD}-\u{FFFD}]/ guard"
    );
}

#[test]
fn surrogate_retries_replace_lone_leading_and_trailing_escapes() {
    assert_eq!(
        surrogate_line_text(&pi_line_with_raw_text("a \\ud800 b")),
        "a \u{FFFD} b"
    );
    assert_eq!(
        surrogate_line_text(&pi_line_with_raw_text("a \\udd23")),
        "a \u{FFFD}"
    );
}

#[test]
fn surrogate_retries_keep_valid_pairs_whole() {
    // The lone surrogate forces the retry and proves the valid pair is
    // skipped whole: its trailing half must not be re-scanned as a lone
    // trailing surrogate.
    assert_eq!(
        surrogate_line_text(&pi_line_with_raw_text("\\ud800 \\ud83d\\ude00")),
        "\u{FFFD} \u{1F600}"
    );
}

#[test]
fn surrogate_retries_do_not_misread_adjacent_escapes() {
    // Regression: `\n` followed by the literal text `dc00` must not be
    // misread as a `\udc00` escape; only real `\u` escapes are rewritten.
    assert_eq!(
        surrogate_line_text(&pi_line_with_raw_text("x \\ud800 y \\ndc00 z")),
        "x \u{FFFD} y \ndc00 z"
    );
    assert_eq!(
        surrogate_line_text(&pi_line_with_raw_text("\\ud800\\u0041")),
        "\u{FFFD}A"
    );
    assert_eq!(
        surrogate_line_text(&pi_line_with_raw_text("regex \\\\uD800-\\\\uDBFF")),
        "regex \\uD800-\\uDBFF"
    );
}

#[test]
fn consecutive_lone_leading_surrogates_become_replacements() {
    assert_eq!(
        surrogate_line_text(&pi_line_with_raw_text("\\ud800\\ud801")),
        "\u{FFFD}\u{FFFD}"
    );
}

#[test]
fn replace_lone_surrogate_escapes_backslash_before_multibyte_char_does_not_panic() {
    // Malformed JSON: serde_json rejects `\中` as an invalid escape, and
    // the sanitizer must skip it without slicing mid-character.
    let raw = "{\"type\":\"custom\",\"data\":\"x\\中y\"}";
    assert_eq!(replace_lone_surrogate_escapes(raw), raw);
    assert!(parse_line(raw).is_err());
}

#[test]
fn replace_lone_surrogate_escapes_too_few_hex_digits_stays_unparsed() {
    // The None arm must leave the line byte-identical so the raw error
    // surfaces instead of a sanitized-retry error.
    let raw = r#"{"type":"custom","data":"x \u0z"}"#;
    assert_eq!(replace_lone_surrogate_escapes(raw), raw);
    assert!(parse_line(raw).is_err());
}

#[test]
fn failing_sanitized_line_reports_the_raw_line_error() {
    // The lone surrogate makes the sanitizer rewrite the line, but the
    // truncated JSON still fails: the surfaced failure must be the raw
    // line's error (the hex escape serde stopped on), not the sanitized
    // retry's (whose rewrite turns the same truncation into an EOF
    // error). Comparing against a reference chain built from the raw
    // error keeps the assertion free of serde's wording.
    let raw = r#"{"type":"custom","data":"\ud800""#;
    let error = parse_line(raw).expect_err("truncated line must fail");
    let expected = serde_json::from_str::<PiLogLine>(raw).unwrap_err();
    assert_eq!(
        error.source().map(|e| e.to_string()),
        Some(expected.to_string())
    );
}

#[test]
fn session_line() {
    let line = parse(session_json("/home/brendan/src/moriarty"));

    match line {
        PiLogLine::Session(session) => {
            assert_eq!(session.version, 1);
            assert_eq!(session.cwd, PathBuf::from("/home/brendan/src/moriarty"));
            assert_eq!(session.parent_session, None);
        }
        other => panic!("expected Session, got {other:?}"),
    }
}

#[test]
fn session_info_line() {
    let line = parse(session_info_json("subagent-code-quality-reviewer-run-1"));

    match line {
        PiLogLine::SessionInfo(session_info) => {
            assert_eq!(session_info.id, "child-info-1");
            assert_eq!(session_info.parent_id.as_deref(), Some("parent-message-1"));
            assert_eq!(session_info.name, "subagent-code-quality-reviewer-run-1");
        }
        other => panic!("expected SessionInfo, got {other:?}"),
    }
}

#[test]
fn session_info_line_accepts_missing_parent_id() {
    let line = parse(json!({
        "type": "session_info",
        "id": "child-info-2",
        "timestamp": FIXED_TIMESTAMP,
        "name": "subagent-test-quality-reviewer-run-1"
    }));

    let PiLogLine::SessionInfo(session_info) = line else {
        panic!("expected SessionInfo")
    };
    assert_eq!(session_info.id, "child-info-2");
    assert_eq!(session_info.parent_id, None);
    assert_eq!(session_info.name, "subagent-test-quality-reviewer-run-1");
}

#[test]
fn compatibility_smoke_set_parses_through_entry_point() {
    let lines = [
        session_info_json("subagent-documentation-reviewer-run-1"),
        assistant_message_json(
            vec![assistant_tool_call_json(
                "fact_write",
                json!({
                    "id": "parser-compatibility",
                    "title": "Parser compatibility",
                    "content": "Newer schemas parse successfully",
                    "confidence": 0.8,
                    "domain": "logs",
                    "scope": "project",
                    "observation_count": 3,
                    "confirmed_count": 2,
                    "contradicted_count": 1,
                    "inactive_count": 0
                }),
            )],
            AssistantFixture::new("openai-responses", "openai", "gpt-5.5", "stop"),
        ),
        assistant_message_json(
            vec![assistant_tool_call_json(
                "todo",
                json!({
                    "action": "create",
                    "subject": "Track feedback",
                    "description": "Follow up on review items",
                    "metadata": {
                        "source": "reviewer",
                        "priority": "medium"
                    }
                }),
            )],
            AssistantFixture::new("openai-responses", "openai", "gpt-5.5", "stop"),
        ),
        assistant_message_json(
            vec![assistant_tool_call_json("grep", json!({}))],
            AssistantFixture::new("openai-responses", "openai", "gpt-5.5", "stop"),
        ),
        custom_json(
            "intercom_sent",
            json!({
                "to": "subagent-chat-019dfe82",
                "messageId": "msg-1",
                "timestamp": 1_746_000_000,
                "message": {
                    "text": "Blocked on output requirement",
                    "reason": "need_decision"
                },
                "subagent": {
                    "name": "documentation-reviewer"
                }
            }),
        ),
        custom_message_json(
            "subagent needs attention",
            "intercom_message",
            Some(json!({
                "from": {
                    "type": "session",
                    "id": "subagent-chat-019dfe82"
                },
                "message": {
                    "text": "Need tool access"
                },
                "replyCommand": "pi intercom reply subagent-chat-019dfe82",
                "bodyText": "Need tool access"
            })),
        ),
        tool_result_message_json(
            "subagent",
            vec![json!({"type": "text", "text": "subagent completed"})],
            false,
            Some(json!({
                "mode": "single",
                "results": [{
                    "agent": "scout",
                    "task": "Inspect parser compatibility",
                    "response": "No issues found"
                }],
                "runId": "run-1"
            })),
        ),
        tool_result_message_json(
            "fact_list",
            vec![json!({"type": "text", "text": "1 fact(s)"})],
            false,
            Some(json!({"count": 1})),
        ),
        tool_result_message_json(
            "intercom",
            vec![json!({"type": "text", "text": "Failed: no reply within 10 minutes"})],
            true,
            Some(json!({"error": true})),
        ),
    ];

    for value in lines {
        parse(value);
    }
}

#[test]
fn model_change_optional_parent() {
    let line = parse(model_change_json(None, "anthropic", "claude-sonnet-4-5"));

    match line {
        PiLogLine::ModelChange(model_change) => {
            assert_eq!(model_change.parent_id, None);
            assert_eq!(model_change.provider, Provider::Anthropic);
        }
        other => panic!("expected ModelChange, got {other:?}"),
    }
}

#[test]
fn model_change_with_parent() {
    let line = parse(model_change_json(Some("session-root"), "openai", "gpt-5.4"));

    match line {
        PiLogLine::ModelChange(model_change) => {
            assert_eq!(model_change.parent_id.as_deref(), Some("session-root"));
            assert_eq!(model_change.provider, Provider::OpenAi);
        }
        other => panic!("expected ModelChange, got {other:?}"),
    }
}

#[test]
fn model_change_with_openrouter() {
    let line = parse(model_change_json(
        Some("session-root"),
        "openrouter",
        "openai/gpt-5.4",
    ));

    match line {
        PiLogLine::ModelChange(model_change) => {
            assert_eq!(model_change.parent_id.as_deref(), Some("session-root"));
            assert_eq!(model_change.provider, Provider::OpenRouter);
        }
        other => panic!("expected ModelChange, got {other:?}"),
    }
}

#[test]
fn model_change_with_openai_codex() {
    let line = parse(model_change_json(
        Some("session-root"),
        "openai-codex",
        "gpt-5.5",
    ));

    match line {
        PiLogLine::ModelChange(model_change) => {
            assert_eq!(model_change.parent_id.as_deref(), Some("session-root"));
            assert_eq!(model_change.provider, Provider::OpenAiCodex);
            assert_eq!(model_change.model_id, "gpt-5.5");
        }
        other => panic!("expected ModelChange, got {other:?}"),
    }
}

#[test]
fn provider_order_is_stable() {
    // `cost_analyzer::logs::PiModel` derives `Ord`, so reordering `Provider` variants would
    // silently change model ordering and any APIs that rely on that derived sort behavior.
    assert!(Provider::Anthropic < Provider::OpenAi);
    assert!(Provider::OpenAi < Provider::OpenAiCodex);
    assert!(Provider::OpenAiCodex < Provider::OpenRouter);
    assert!(Provider::OpenRouter < Provider::Faux);
    assert!(Provider::Faux < Provider::H2);
}

#[test]
fn model_change_with_faux() {
    let line = parse(model_change_json(Some("session-root"), "faux", "faux-1"));

    match line {
        PiLogLine::ModelChange(model_change) => {
            assert_eq!(model_change.parent_id.as_deref(), Some("session-root"));
            assert_eq!(model_change.provider, Provider::Faux);
            assert_eq!(model_change.model_id, "faux-1");
        }
        other => panic!("expected ModelChange, got {other:?}"),
    }
}

#[test]
fn model_change_with_h2() {
    let line = parse(model_change_json(
        Some("session-root"),
        "h2",
        "models/gm-openai-direct",
    ));

    match line {
        PiLogLine::ModelChange(model_change) => {
            assert_eq!(model_change.parent_id.as_deref(), Some("session-root"));
            assert_eq!(model_change.provider, Provider::H2);
            assert_eq!(model_change.model_id, "models/gm-openai-direct");
        }
        other => panic!("expected ModelChange, got {other:?}"),
    }
}

#[test]
fn model_change_rejects_unknown_provider() {
    let err = parse_err(model_change_json(
        Some("session-root"),
        "unknown-provider",
        "model-1",
    ));
    let msg = format!("{err}");
    assert!(
        msg.contains("unknown variant `unknown-provider`") || msg.contains("unknown-provider"),
        "expected rejection of unknown provider, got: {msg}"
    );
}

#[test]
fn model_change_asserts_model_id() {
    let line = parse(model_change_json(None, "anthropic", "claude-sonnet-4-5"));

    match line {
        PiLogLine::ModelChange(model_change) => {
            assert_eq!(model_change.model_id, "claude-sonnet-4-5");
        }
        other => panic!("expected ModelChange, got {other:?}"),
    }
}

#[test]
fn thinking_level_order_is_stable() {
    // `ThinkingLevel` derives `Ord` through multiple parser structs, so reordering variants would
    // silently change any persisted or sorted comparisons that depend on the intensity ladder.
    assert!(ThinkingLevel::Off < ThinkingLevel::Minimal);
    assert!(ThinkingLevel::Minimal < ThinkingLevel::Low);
    assert!(ThinkingLevel::Low < ThinkingLevel::Medium);
    assert!(ThinkingLevel::Medium < ThinkingLevel::High);
    assert!(ThinkingLevel::High < ThinkingLevel::Xhigh);
    assert!(ThinkingLevel::Xhigh < ThinkingLevel::Max);
}

#[test]
fn thinking_level_change() {
    let line = parse(thinking_level_change_json("m1", "high"));

    match line {
        PiLogLine::ThinkingLevelChange(thinking_level) => {
            assert_eq!(thinking_level.parent_id.as_deref(), Some("m1"));
            assert_eq!(thinking_level.thinking_level, ThinkingLevel::High);
        }
        other => panic!("expected ThinkingLevelChange, got {other:?}"),
    }
}

#[test]
fn thinking_level_change_accepts_null_parent_id() {
    let line = parse(json!({
        "type": "thinking_level_change",
        "id": "t1",
        "parentId": null,
        "timestamp": FIXED_TIMESTAMP,
        "thinkingLevel": "off",
    }));

    let PiLogLine::ThinkingLevelChange(thinking_level) = line else {
        panic!("expected ThinkingLevelChange")
    };
    assert_eq!(thinking_level.parent_id, None);
    assert_eq!(thinking_level.thinking_level, ThinkingLevel::Off);
}

#[test]
fn thinking_level_change_medium() {
    let line = parse(thinking_level_change_json("m1", "medium"));

    match line {
        PiLogLine::ThinkingLevelChange(thinking_level) => {
            assert_eq!(thinking_level.thinking_level, ThinkingLevel::Medium);
        }
        other => panic!("expected ThinkingLevelChange, got {other:?}"),
    }
}

#[test]
fn thinking_level_change_minimal() {
    let line = parse(thinking_level_change_json("m1", "minimal"));

    match line {
        PiLogLine::ThinkingLevelChange(thinking_level) => {
            assert_eq!(thinking_level.thinking_level, ThinkingLevel::Minimal);
        }
        other => panic!("expected ThinkingLevelChange, got {other:?}"),
    }
}

#[test]
fn thinking_level_change_low() {
    let line = parse(thinking_level_change_json("m1", "low"));

    match line {
        PiLogLine::ThinkingLevelChange(thinking_level) => {
            assert_eq!(thinking_level.thinking_level, ThinkingLevel::Low);
        }
        other => panic!("expected ThinkingLevelChange, got {other:?}"),
    }
}

#[test]
fn thinking_level_change_max() {
    let line = parse(thinking_level_change_json("m1", "max"));

    match line {
        PiLogLine::ThinkingLevelChange(thinking_level) => {
            assert_eq!(thinking_level.thinking_level, ThinkingLevel::Max);
        }
        other => panic!("expected ThinkingLevelChange, got {other:?}"),
    }
}

#[test]
fn compaction_line() {
    let line = parse(compaction_json(false));

    match line {
        PiLogLine::Compaction(compaction) => {
            assert_eq!(compaction.summary, "Compacted earlier work");
            assert_eq!(compaction.first_kept_entry_id, "e1");
            assert_eq!(compaction.tokens_before, 12345);
            let CompactionDetails::V1(details) = &compaction.details else {
                panic!(
                    "expected V1 compaction details, got {:?}",
                    compaction.details
                );
            };
            assert_eq!(
                details.read_files,
                vec![
                    PathBuf::from("src/main.rs"),
                    PathBuf::from("/tmp/output.log")
                ]
            );
            assert_eq!(
                details.modified_files,
                vec![PathBuf::from("crates/pi_logs/src/parser.rs")]
            );
            assert!(!compaction.from_hook);
            assert!(
                compaction.usage.is_none(),
                "usage must default to None on logs that predate the field"
            );
        }
        other => panic!("expected Compaction, got {other:?}"),
    }
}

#[test]
fn compaction_line_with_usage() {
    let mut value = compaction_json(false);
    value
        .as_object_mut()
        .unwrap()
        .insert("usage".to_string(), compaction_usage_json());

    match parse(value) {
        PiLogLine::Compaction(compaction) => {
            let usage = compaction.usage.expect("usage present");
            assert_eq!(usage.input, 90351);
            assert_eq!(usage.output, 1822);
            assert_eq!(usage.reasoning, 460);
            assert_eq!(usage.total_tokens, 92173);
            assert_eq!(usage.cost.total, "0.5064150000000001".parse().unwrap());
            assert_eq!(usage.cost.source.as_deref(), Some("pi"));
        }
        other => panic!("expected Compaction, got {other:?}"),
    }
}

#[test]
fn compaction_preserves_system_snapshot() {
    let mut value = compaction_json(false);
    value["systemMessage"] = json!({
        "role": "system", "content": "", "timestamp": MESSAGE_TIMESTAMP,
        "sections": {"preamble": "Base prompt"}, "toolsAdded": []
    });
    let parsed = parse(value.clone());
    assert_eq!(serde_json::to_value(&parsed).unwrap(), value);
    value["systemMessage"]["role"] = json!("assistant");
    parse_err(value);
}

#[test]
fn compaction_line_from_hook() {
    let line = parse(compaction_json(true));

    match line {
        PiLogLine::Compaction(compaction) => assert!(compaction.from_hook),
        other => panic!("expected Compaction, got {other:?}"),
    }
}

#[test]
fn context_edit_preserves_nullable_replacement() {
    let mut value = json!({
        "type": "context_edit", "id": "edit1", "parentId": "p1",
        "timestamp": FIXED_TIMESTAMP, "targetId": "a1", "replacement": null
    });
    for replacement in [Value::Null, json!({"content": "New context"})] {
        value["replacement"] = replacement.clone();
        let PiLogLine::ContextEdit(edit) = parse(value.clone()) else {
            panic!("expected ContextEdit")
        };
        assert_eq!(edit.target_id, "a1");
        assert_eq!(
            edit.replacement.map(|r| r.content.0),
            replacement.get("content").cloned()
        );
    }
}

#[test]
fn branch_summary_line() {
    let line = parse(branch_summary_json(false));

    match line {
        PiLogLine::BranchSummary(branch_summary) => {
            assert_eq!(branch_summary.id, "b1");
            assert_eq!(branch_summary.parent_id, "p1");
            assert_eq!(
                branch_summary.timestamp,
                FIXED_TIMESTAMP
                    .parse::<DateTime<Utc>>()
                    .expect("valid timestamp")
            );
            assert_eq!(branch_summary.from_id, "branch-root-1");
            assert_eq!(
                branch_summary.summary,
                "The user explored a different branch before returning here."
            );
            let CompactionDetails::V1(details) = &branch_summary.details else {
                panic!(
                    "expected V1 branch summary details, got {:?}",
                    branch_summary.details
                );
            };
            assert_eq!(
                details.read_files,
                vec![PathBuf::from("references/hydrogen-rtc/Dockerfile")]
            );
            assert_eq!(
                details.modified_files,
                vec![PathBuf::from("plans/ci-cd-monorepo.md")]
            );
            assert!(!branch_summary.from_hook);
            assert!(
                branch_summary.usage.is_none(),
                "usage must default to None on logs that predate the field"
            );
        }
        other => panic!("expected BranchSummary, got {other:?}"),
    }
}

#[test]
fn branch_summary_line_with_usage() {
    let mut value = branch_summary_json(false);
    value
        .as_object_mut()
        .unwrap()
        .insert("usage".to_string(), compaction_usage_json());

    match parse(value) {
        PiLogLine::BranchSummary(branch_summary) => {
            let usage = branch_summary.usage.expect("usage present");
            assert_eq!(usage.input, 90351);
            assert_eq!(usage.total_tokens, 92173);
            assert_eq!(usage.cost.source.as_deref(), Some("pi"));
        }
        other => panic!("expected BranchSummary, got {other:?}"),
    }
}

#[test]
fn branch_summary_line_from_hook() {
    let line = parse(branch_summary_json(true));

    match line {
        PiLogLine::BranchSummary(branch_summary) => assert!(branch_summary.from_hook),
        other => panic!("expected BranchSummary, got {other:?}"),
    }
}

#[test]
fn rejects_unknown_branch_summary_field() {
    let mut bad_branch_summary = branch_summary_json(false);
    bad_branch_summary
        .as_object_mut()
        .unwrap()
        .insert("bogus".to_string(), json!("value"));

    assert_parse_error_contains_any(
        "rejects unknown branch_summary field",
        bad_branch_summary,
        &["bogus"],
    );
}

#[test]
fn rejects_unknown_compaction_field() {
    let mut bad_compaction = compaction_json(false);
    bad_compaction
        .as_object_mut()
        .unwrap()
        .insert("bogus".to_string(), json!("value"));

    assert_parse_error_contains_any(
        "rejects unknown compaction field",
        bad_compaction,
        &["bogus"],
    );
}

#[test]
fn rejects_unknown_retained_tool_output_projection_field() {
    let mut bad_compaction = compaction_json(false);
    bad_compaction["details"]["retainedToolOutputProjection"] = json!({
        "version": 1,
        "retainedTokens": 0,
        "omittedTokens": 0,
        "pendingCount": 0,
        "omissions": [],
        "bogus": true,
    });

    assert_parse_error_contains_any(
        "rejects unknown retainedToolOutputProjection field",
        bad_compaction,
        &["bogus"],
    );
}

#[test]
fn compaction_line_v2() {
    let mut value = json!({
        "type": "compaction",
        "id": "c1",
        "parentId": "p1",
        "timestamp": FIXED_TIMESTAMP,
        "summary": "Compacted earlier work",
        "firstKeptEntryId": "e1",
        "tokensBefore": 12345,
        "details": {
            "compactor": "blackhole",
            "version": 1,
            "sections": ["Session Goal", "Files And Changes"],
            "sourceMessageCount": 42,
            "previousSummaryUsed": true,
            "om.preserveSourceHistory": true,
            "om.folded": {
                "type": "om.folded",
                "version": 1,
                "fullFold": false,
                "observations": [],
                "reflections": []
            }
        },
        "fromHook": false,
    });
    value
        .as_object_mut()
        .unwrap()
        .insert("usage".to_string(), compaction_usage_json());

    match parse(value) {
        PiLogLine::Compaction(compaction) => {
            assert_eq!(compaction.summary, "Compacted earlier work");
            assert_eq!(compaction.first_kept_entry_id, "e1");
            assert_eq!(compaction.tokens_before, 12345);
            assert!(!compaction.from_hook);

            let CompactionDetails::V2(details) = &compaction.details else {
                panic!(
                    "expected V2 compaction details, got {:?}",
                    compaction.details
                );
            };
            assert_eq!(details.compactor, "blackhole");
            assert_eq!(details.version, 1);
            assert_eq!(details.sections, vec!["Session Goal", "Files And Changes"]);
            assert_eq!(details.source_message_count, 42);
            assert!(details.previous_summary_used);
            assert_eq!(details.om_preserve_source_history, Some(true));
            assert_eq!(details.om_folded.typ, "om.folded");
            assert_eq!(details.om_folded.version, 1);
            assert!(!details.om_folded.full_fold);
            assert!(details.om_folded.observations.is_empty());
            assert!(details.om_folded.reflections.is_empty());
            assert!(details.retained_tool_output_projection.is_none());

            let usage = compaction.usage.expect("usage present");
            assert_eq!(usage.input, 90351);
        }
        other => panic!("expected Compaction, got {other:?}"),
    }
}

#[test]
fn compaction_line_v2_minimal() {
    let line = parse(json!({
        "type": "compaction",
        "id": "c1",
        "parentId": "p1",
        "timestamp": FIXED_TIMESTAMP,
        "summary": "Minimal",
        "firstKeptEntryId": "e1",
        "tokensBefore": 0,
        "details": {
            "compactor": "om",
            "version": 2,
            "sections": [],
            "sourceMessageCount": 0,
            "previousSummaryUsed": false,
            "om.folded": {
                "type": "om.folded",
                "version": 1,
                "fullFold": false,
                "observations": [{"nested": true}],
                "reflections": [42, "text"]
            }
        },
        "fromHook": true,
    }));

    match line {
        PiLogLine::Compaction(compaction) => {
            assert!(compaction.from_hook);
            let CompactionDetails::V2(details) = &compaction.details else {
                panic!("expected V2");
            };
            assert_eq!(details.compactor, "om");
            assert_eq!(details.version, 2);
            assert_eq!(details.sections.len(), 0);
            assert_eq!(details.source_message_count, 0);
            assert!(!details.previous_summary_used);
            assert_eq!(details.om_preserve_source_history, None);
            assert_eq!(details.om_folded.observations.len(), 1);
            assert_eq!(details.om_folded.reflections.len(), 2);
        }
        other => panic!("expected Compaction, got {other:?}"),
    }
}

/// Mirrors the only observed real-world payload carrying the retained-tool
/// output projection so a future key or shape drift fails here first.
#[test]
fn compaction_line_v2_with_retained_tool_output() {
    let line = parse(json!({
        "type": "compaction",
        "id": "c1",
        "parentId": "p1",
        "timestamp": FIXED_TIMESTAMP,
        "summary": "Compacted with retained tool output",
        "firstKeptEntryId": "e1",
        "tokensBefore": 12345,
        "details": {
            "compactor": "blackhole",
            "version": 1,
            "sections": ["Session Goal"],
            "sourceMessageCount": 211,
            "previousSummaryUsed": true,
            "om.folded": {
                "type": "om.folded",
                "version": 1,
                "fullFold": true,
                "observations": [],
                "reflections": []
            },
            "retainedToolOutputProjection": {
                "version": 1,
                "retainedTokens": 6645,
                "omittedTokens": 0,
                "pendingCount": 0,
                "omissions": []
            }
        },
        "fromHook": true,
    }));

    match line {
        PiLogLine::Compaction(compaction) => {
            assert!(compaction.from_hook);
            let CompactionDetails::V2(details) = &compaction.details else {
                panic!("expected V2");
            };
            let projection = details
                .retained_tool_output_projection
                .as_ref()
                .expect("retained tool output projection present");
            assert_eq!(projection.version, 1);
            assert_eq!(projection.retained_tokens, 6645);
            assert_eq!(projection.omitted_tokens, 0);
            assert_eq!(projection.pending_count, 0);
            assert!(projection.omissions.is_empty());
        }
        other => panic!("expected Compaction, got {other:?}"),
    }
}

#[test]
fn system_message_preserves_sections_and_tool_changes() {
    let value = message_line_json(
        "s1",
        "p1",
        json!({
            "role": "system",
            "content": "",
            "timestamp": MESSAGE_TIMESTAMP,
            "sections": {"preamble": "Instructions", "extension-section": null},
            "toolsAdded": [{
                "name": "read", "description": "Read a file",
                "parameters": {"type": "object", "properties": {"path": {"type": "string"}}},
                "constrainedSampling": {"type": "json_schema", "strict": "prefer"}
            }],
            "toolsRemoved": [{"name": "old-tool"}]
        }),
    );
    let RoleMessage::System(system) = parse_role_message(value.clone()) else {
        panic!("expected System")
    };
    assert_eq!(system.sections.as_ref().unwrap()["extension-section"], None);
    assert_eq!(
        serde_json::to_value(RoleMessage::System(system)).unwrap(),
        value["message"]
    );
}

#[test]
fn system_message_accepts_text_and_blocks_without_optional_metadata() {
    for content in [
        json!("Base prompt"),
        json!([{"type": "text", "text": "Update", "textSignature": "sig"}]),
    ] {
        let value = message_line_json(
            "s1",
            "p1",
            json!({
                "role": "system", "content": content, "timestamp": MESSAGE_TIMESTAMP
            }),
        );
        let parsed = parse(value.clone());
        assert_eq!(serde_json::to_value(&parsed).unwrap(), value);
    }
}

#[test]
fn new_metadata_rejects_unknown_fields() {
    for (mut value, pointer) in [
        (
            json!({
                "type": "context_edit", "id": "edit1", "parentId": "p1",
                "timestamp": FIXED_TIMESTAMP, "targetId": "a1", "replacement": null
            }),
            "",
        ),
        (
            message_line_json(
                "s1",
                "p1",
                json!({
                    "role": "system", "content": "", "timestamp": MESSAGE_TIMESTAMP
                }),
            ),
            "/message",
        ),
        (
            tool_result_message_json("codemode", vec![], false, Some(json!({"calls": []}))),
            "/message/details",
        ),
        (
            custom_json("codemode-store", json!({"set": {}, "delete": []})),
            "/data",
        ),
        (
            custom_json(
                "om.observer.catch-up.job",
                json!({
                    "version": 1, "compactionId": "c1", "fromId": "e1", "throughId": "e2"
                }),
            ),
            "/data",
        ),
    ] {
        parse(value.clone());
        value.pointer_mut(pointer).unwrap()["unexpected"] = json!(true);
        parse_err(value);
    }
}

#[test]
fn user_message() {
    let line = parse(user_message_json("hello"));

    match line {
        PiLogLine::Message(message) => match message.message {
            RoleMessage::User(user) => {
                assert_eq!(user.content.len(), 1);
                assert!(matches!(
                    &user.content[0],
                    UserContentItem::Text { text } if text == "hello"
                ));
            }
            other => panic!("expected User, got {other:?}"),
        },
        other => panic!("expected Message, got {other:?}"),
    }
}

#[test]
fn user_message_accepts_image_content() {
    let line = parse(message_line_json(
        "u1",
        "p1",
        json!({
            "role": "user",
            "content": [{
                "type": "image",
                "data": "base64-image-data",
                "mimeType": "image/png",
            }],
            "timestamp": MESSAGE_TIMESTAMP,
        }),
    ));

    match line {
        PiLogLine::Message(message) => match message.message {
            RoleMessage::User(user) => {
                assert_eq!(user.content.len(), 1);
                assert!(matches!(
                    &user.content[0],
                    UserContentItem::Image { data, mime_type }
                        if data == "base64-image-data" && mime_type == "image/png"
                ));
            }
            other => panic!("expected User, got {other:?}"),
        },
        other => panic!("expected Message, got {other:?}"),
    }
}

#[test]
fn bash_execution_message() {
    let bash_execution = parse_bash_execution_message(bash_execution_message_json(
        "cargo run --bin parse_pi_sessions",
        "parsed 595 line(s) across 87 file(s)",
        Some(1),
        false,
        true,
        false,
        Some("/tmp/pi-bash.log"),
    ));

    assert_eq!(bash_execution.command, "cargo run --bin parse_pi_sessions");
    assert_eq!(
        bash_execution.output,
        "parsed 595 line(s) across 87 file(s)"
    );
    assert_eq!(bash_execution.exit_code, Some(1));
    assert!(!bash_execution.cancelled);
    assert!(bash_execution.truncated);
    assert!(!bash_execution.exclude_from_context);
    assert_eq!(
        bash_execution.full_output_path,
        Some(PathBuf::from("/tmp/pi-bash.log"))
    );
}

#[test]
fn bash_execution_message_accepts_missing_exit_code_for_cancelled_command() {
    let bash_execution = parse_bash_execution_message(bash_execution_message_json(
        "sleep 60",
        "Command cancelled",
        None,
        true,
        false,
        false,
        None,
    ));

    assert_eq!(bash_execution.command, "sleep 60");
    assert_eq!(bash_execution.output, "Command cancelled");
    assert_eq!(bash_execution.exit_code, None);
    assert!(bash_execution.cancelled);
    assert!(!bash_execution.truncated);
    assert!(!bash_execution.exclude_from_context);
    assert_eq!(bash_execution.full_output_path, None);
}

#[test]
fn fact_list_tool_call_stays_tied_to_tool_name() {
    let tool_call = parse_tool_call("fact_list", json!({}));

    assert_eq!(tool_call.name(), "fact_list");
}

#[test]
fn tool_call_preserves_arguments_as_a_raw_json_map() {
    let raw_arguments = json!({
        "arbitraryString": "value",
        "arbitraryNumber": 42,
        "arbitraryBool": true,
        "arbitraryNull": null,
        "arbitraryArray": [1, {"nested": false}],
        "arbitraryObject": {
            "inner": {"stillRaw": true}
        }
    });
    let tool_call = parse_tool_call("bash", raw_arguments.clone());

    assert_eq!(tool_call.name(), "bash");
    assert_eq!(
        serde_json::to_value(&tool_call.arguments).expect("serialize raw arguments"),
        raw_arguments
    );
}

#[test]
fn tool_call_accepts_corrupt_non_object_arguments() {
    for corrupt_arguments in [
        json!("}"),
        json!(["not", "an", "object"]),
        json!(null),
        json!(42),
        json!(true),
    ] {
        let tool_call = parse_tool_call("bash", corrupt_arguments.clone());

        assert_eq!(tool_call.name(), "bash");
        assert_eq!(
            serde_json::to_value(&tool_call.arguments).expect("serialize raw arguments"),
            corrupt_arguments,
            "corrupt arguments must be preserved through the transparent wrapper"
        );
    }
}

#[test]
fn assistant_message_with_text_and_tool_call() {
    let assistant = parse_assistant_message(
        vec![
            json!({"type": "text", "text": "I will read the file."}),
            json!({
                "type": "toolCall",
                "id": "call_1",
                "name": "read",
                "arguments": {"path": "/tmp/x.txt"},
            }),
        ],
        AssistantFixture::new(
            "anthropic-messages",
            "anthropic",
            "claude-sonnet-4-5",
            "toolUse",
        )
        .with_response_id("resp_1"),
    );

    assert_eq!(
        assistant.api,
        AssistantApi::Known(ApiKind::AnthropicMessages)
    );
    assert_eq!(assistant.provider, Provider::Anthropic);
    assert_eq!(assistant.stop_reason, AssistantStopReason::ToolUse);
    assert_eq!(assistant.response_id.as_deref(), Some("resp_1"));
    assert_eq!(assistant.response_model, None);
    assert_eq!(assistant.content.len(), 2);

    match &assistant.content[0] {
        AssistantContentItem::Text(text) => {
            assert_eq!(text.text, "I will read the file.");
            assert!(text.text_signature.is_none());
        }
        other => panic!("expected Text, got {other:?}"),
    }

    match &assistant.content[1] {
        AssistantContentItem::ToolCall(tool_call) => {
            assert_eq!(tool_call.name(), "read");
        }
        other => panic!("expected ToolCall, got {other:?}"),
    }
}

#[test]
fn assistant_message_accepts_openrouter_openai_completions_response_model() {
    let assistant = parse_assistant_message(
        vec![json!({"type": "text", "text": "done"})],
        AssistantFixture::new("openai-completions", "openrouter", "openai/gpt-5.4", "stop")
            .with_response_model("openai/gpt-5.4-20260305"),
    );

    assert_eq!(
        assistant.api,
        AssistantApi::Known(ApiKind::OpenAiCompletions)
    );
    assert_eq!(assistant.provider, Provider::OpenRouter);
    assert_eq!(assistant.model, "openai/gpt-5.4");
    assert_eq!(
        assistant.response_model.as_deref(),
        Some("openai/gpt-5.4-20260305")
    );
}

#[test]
fn assistant_message_without_response_model_defaults_to_none() {
    let assistant = parse_assistant_message(
        vec![json!({"type": "text", "text": "hello"})],
        AssistantFixture::new(
            "anthropic-messages",
            "anthropic",
            "claude-sonnet-4-5",
            "stop",
        ),
    );

    assert_eq!(assistant.response_model, None);
}

#[test]
fn assistant_message_accepts_openai_codex_responses_api() {
    let assistant = parse_assistant_message(
        vec![json!({"type": "text", "text": "ok"})],
        AssistantFixture::new(
            "openai-codex-responses",
            "openai-codex",
            "gpt-5.5",
            "toolUse",
        ),
    );

    assert_eq!(
        assistant.api,
        AssistantApi::Known(ApiKind::OpenAiCodexResponses)
    );
    assert_eq!(assistant.provider, Provider::OpenAiCodex);
    assert_eq!(assistant.model, "gpt-5.5");
}

#[test]
fn assistant_api_known_values_parse_as_known_variants() {
    let cases = [
        ("anthropic-messages", ApiKind::AnthropicMessages),
        ("openai-codex-responses", ApiKind::OpenAiCodexResponses),
        ("openai-completions", ApiKind::OpenAiCompletions),
        ("openai-responses", ApiKind::OpenAiResponses),
    ];

    for (api, expected) in cases {
        let assistant = parse_assistant_message(
            vec![json!({"type": "text", "text": "ok"})],
            AssistantFixture::new(api, "openai", "gpt-5.4", "stop"),
        );
        assert_eq!(
            assistant.api,
            AssistantApi::Known(expected),
            "expected Known({expected:?}) for api={api:?}"
        );
    }
}

#[test]
fn assistant_message_accepts_faux_api_identifier() {
    let assistant = parse_assistant_message(
        vec![json!({"type": "text", "text": "simulated"})],
        AssistantFixture::new("faux:1779726916919:3u6tax2mqmp", "faux", "faux-1", "stop"),
    );

    assert_eq!(
        assistant.api,
        AssistantApi::Faux("faux:1779726916919:3u6tax2mqmp".to_string())
    );
    assert_eq!(assistant.provider, Provider::Faux);
    assert_eq!(assistant.model, "faux-1");
}

#[test]
fn assistant_api_rejects_unknown_identifier() {
    let err = parse_err(assistant_message_json(
        vec![json!({"type": "text", "text": "ok"})],
        AssistantFixture::new("unknown-api", "openai", "gpt-5.4", "stop"),
    ));
    let msg = format!("{err}");
    assert!(msg.contains("unknown variant `unknown-api`"), "{msg}");
}

#[test]
fn usage_cost_accepts_source_field() {
    // Pi now emits a `source` field inside the cost object.
    let line = r#"{"type":"message","id":"m1","parentId":"root","timestamp":"2026-04-25T01:48:25.742Z","message":{"role":"assistant","content":[{"type":"text","text":"ok"}],"api":"anthropic-messages","provider":"anthropic","model":"claude-sonnet-4-5","usage":{"input":10,"output":20,"cacheRead":0,"cacheWrite":0,"totalTokens":30,"cost":{"input":0.001,"output":0.002,"cacheRead":0,"cacheWrite":0,"total":0.003,"source":"provider"}},"stopReason":"stop","timestamp":1700000000}}"#;
    let parsed: PiLogLine = serde_json::from_str(line).unwrap();
    match parsed {
        PiLogLine::Message(m) => match &m.message {
            RoleMessage::Assistant(msg) => {
                let source = &msg.usage.cost.source;
                assert_eq!(
                    source.as_deref(),
                    Some("provider"),
                    "unexpected source: {source:?}"
                );
            }
            other => panic!("expected Assistant, got {other:?}"),
        },
        other => panic!("expected Message, got {other:?}"),
    }
}

#[test]
fn usage_cost_omits_source_when_absent() {
    // Old log files without `source` should still parse.
    let line = r#"{"type":"message","id":"m1","parentId":"root","timestamp":"2026-04-25T01:48:25.742Z","message":{"role":"assistant","content":[{"type":"text","text":"ok"}],"api":"anthropic-messages","provider":"anthropic","model":"claude-sonnet-4-5","usage":{"input":10,"output":20,"cacheRead":0,"cacheWrite":0,"totalTokens":30,"cost":{"input":0.001,"output":0.002,"cacheRead":0,"cacheWrite":0,"total":0.003}},"stopReason":"stop","timestamp":1700000000}}"#;
    let parsed: PiLogLine = serde_json::from_str(line).unwrap();
    match parsed {
        PiLogLine::Message(m) => match &m.message {
            RoleMessage::Assistant(msg) => {
                let source = &msg.usage.cost.source;
                assert_eq!(source, &None, "unexpected source: {source:?}");
            }
            other => panic!("expected Assistant, got {other:?}"),
        },
        other => panic!("expected Message, got {other:?}"),
    }
}

#[test]
fn usage_cost_accepts_total_from_provider_flag() {
    // Pi marks provider-billed totals `true` and catalog-estimated totals
    // `false` on every cost object.
    let line = r#"{"type":"message","id":"m1","parentId":"root","timestamp":"2026-04-25T01:48:25.742Z","message":{"role":"assistant","content":[{"type":"text","text":"ok"}],"api":"anthropic-messages","provider":"anthropic","model":"claude-sonnet-4-5","usage":{"input":10,"output":20,"cacheRead":0,"cacheWrite":0,"totalTokens":30,"cost":{"input":0.001,"output":0.002,"cacheRead":0,"cacheWrite":0,"total":0.003,"totalFromProvider":true}},"stopReason":"stop","timestamp":1700000000}}"#;
    let parsed: PiLogLine = serde_json::from_str(line).unwrap();
    match parsed {
        PiLogLine::Message(m) => match &m.message {
            RoleMessage::Assistant(msg) => {
                assert!(msg.usage.cost.total_from_provider);
            }
            other => panic!("expected Assistant, got {other:?}"),
        },
        other => panic!("expected Message, got {other:?}"),
    }
}

#[test]
fn edit_details_accepts_patch_field() {
    // Ni emits a `patch` field alongside `diff` in edit tool results.
    let line = r#"{"type":"message","id":"m1","parentId":"root","timestamp":"2026-04-25T01:48:25.742Z","message":{"role":"toolResult","toolCallId":"tc1","toolName":"edit","content":[{"type":"text","text":"ok"}],"details":{"diff":"--- a\n+++ b\n@@ -1 +1 @@\n-old\n+new\n","patch":"--- a\n+++ b\n@@ -1 +1 @@\n-foo\n+bar\n","firstChangedLine":1},"isError":false,"timestamp":1700000000}}"#;
    let parsed: PiLogLine = serde_json::from_str(line).unwrap();
    match parsed {
        PiLogLine::Message(m) => match m.message {
            RoleMessage::ToolResult(tool_result) => {
                let details = tool_result.details.unwrap();
                match details {
                    ToolResultDetails::Edit(edit) => {
                        assert!(edit.patch.is_some(), "expected patch to be present");
                        assert!(edit.patch.as_deref().unwrap().contains("@@ -1 +1 @@"));
                        assert_eq!(edit.first_changed_line, Some(1));
                    }
                    other => panic!("expected Edit, got {other:?}"),
                }
            }
            other => panic!("expected ToolResult, got {other:?}"),
        },
        other => panic!("expected Message, got {other:?}"),
    }
}

#[test]
fn edit_details_patch_absent_by_default() {
    // Upstream pi logs without `patch` should still parse.
    let line = r#"{"type":"message","id":"m1","parentId":"root","timestamp":"2026-04-25T01:48:25.742Z","message":{"role":"toolResult","toolCallId":"tc1","toolName":"edit","content":[{"type":"text","text":"ok"}],"details":{"diff":"--- a\n+++ b\n@@ -1 +1 @@\n-old\n+new\n","firstChangedLine":1},"isError":false,"timestamp":1700000000}}"#;
    let parsed: PiLogLine = serde_json::from_str(line).unwrap();
    match parsed {
        PiLogLine::Message(m) => match m.message {
            RoleMessage::ToolResult(tool_result) => {
                let details = tool_result.details.unwrap();
                match details {
                    ToolResultDetails::Edit(edit) => {
                        assert_eq!(edit.patch, None);
                        assert_eq!(edit.first_changed_line, Some(1));
                    }
                    other => panic!("expected Edit, got {other:?}"),
                }
            }
            other => panic!("expected ToolResult, got {other:?}"),
        },
        other => panic!("expected Message, got {other:?}"),
    }
}

#[test]
fn assistant_api_round_trips_known_variants() {
    let cases = [
        ("anthropic-messages", ApiKind::AnthropicMessages),
        ("openai-codex-responses", ApiKind::OpenAiCodexResponses),
        ("openai-completions", ApiKind::OpenAiCompletions),
        ("openai-responses", ApiKind::OpenAiResponses),
    ];
    for (expected_str, kind) in cases {
        let api = AssistantApi::Known(kind);
        let serialized = serde_json::to_value(&api).unwrap();
        assert_eq!(serialized, json!(expected_str), "Known({kind:?})");

        let deserialized: AssistantApi = serde_json::from_value(serialized).unwrap();
        assert_eq!(deserialized, api, "round-trip for Known({kind:?})");
    }
}

#[test]
fn assistant_api_round_trips_faux() {
    let id = "faux:session-id:worker-id";
    let api = AssistantApi::Faux(id.to_string());
    let serialized = serde_json::to_value(&api).unwrap();
    assert_eq!(serialized, json!(id));

    let deserialized: AssistantApi = serde_json::from_value(serialized).unwrap();
    assert_eq!(deserialized, api);
}

#[test]
fn assistant_text_content_rejects_unknown_field() {
    let err = parse_err(assistant_message_json(
        vec![json!({
            "type": "text",
            "text": "hello",
            "unexpected": true
        })],
        AssistantFixture::new(
            "anthropic-messages",
            "anthropic",
            "claude-sonnet-4-5",
            "stop",
        ),
    ));
    let msg = err.to_string();
    assert!(
        msg.contains("unexpected"),
        "expected parse error to mention unexpected, got: {msg}"
    );
}

#[test]
fn assistant_thinking_content_rejects_unknown_field() {
    let err = parse_err(assistant_message_json(
        vec![json!({
            "type": "thinking",
            "thinking": "hmm",
            "thinkingSignature": "sig_1",
            "unexpected": true
        })],
        AssistantFixture::new(
            "anthropic-messages",
            "anthropic",
            "claude-sonnet-4-5",
            "stop",
        ),
    ));
    let msg = err.to_string();
    assert!(
        msg.contains("unexpected"),
        "expected parse error to mention unexpected, got: {msg}"
    );
}

#[test]
fn assistant_aborted_with_error_message() {
    let assistant = parse_assistant_message(
        Vec::new(),
        AssistantFixture::new("openai-responses", "openai", "gpt-5", "aborted")
            .with_error_message("user aborted"),
    );

    assert_eq!(assistant.stop_reason, AssistantStopReason::Aborted);
    assert_eq!(assistant.error_message.as_deref(), Some("user aborted"));
    assert_eq!(assistant.response_id, None);
}

#[test]
fn assistant_error_stop_reason_with_error_message() {
    let assistant = parse_assistant_message(
        Vec::new(),
        AssistantFixture::new("openai-responses", "openai", "gpt-5.4", "error")
            .with_response_id("resp_1")
            .with_error_message("quota exceeded"),
    );

    assert_eq!(assistant.stop_reason, AssistantStopReason::Error);
    assert_eq!(assistant.response_id.as_deref(), Some("resp_1"));
    assert_eq!(assistant.error_message.as_deref(), Some("quota exceeded"));
}

#[test]
fn assistant_message_parses_provider_diagnostics() {
    let details = json!({
        "configuredTransport": "auto",
        "eventsEmitted": true,
        "phase": "after_message_stream_start",
        "requestBytes": 383050
    });
    let assistant = parse_assistant_with_diagnostics(json!([{
        "type": "provider_transport_failure",
        "timestamp": 1780972201664_i64,
        "error": {
            "name": "Error",
            "message": "WebSocket error",
            "stack": "Error: WebSocket error\n    at foo",
            "code": 1006
        },
        "details": details.clone()
    }]));
    let diagnostic = &assistant.diagnostics[0];
    assert_eq!(
        (diagnostic.kind.as_str(), diagnostic.timestamp),
        ("provider_transport_failure", 1780972201664_i64)
    );
    let error = diagnostic.error.as_ref().unwrap();
    assert_eq!(error.name.as_deref(), Some("Error"));
    assert_eq!(error.message, "WebSocket error");
    assert_eq!(
        error.stack.as_deref(),
        Some("Error: WebSocket error\n    at foo")
    );
    let code = error.code.as_ref().unwrap();
    assert_eq!(code, &DiagnosticErrorCode::Number(Number::from(1006_i64)));
    assert_eq!(
        serde_json::from_value::<DiagnosticErrorCode>(serde_json::to_value(code).unwrap()).unwrap(),
        *code
    );
    assert_eq!(
        diagnostic.details.as_ref().map(|value| &value.0),
        Some(&details)
    );
}

#[test]
fn assistant_message_parses_diagnostic_without_error() {
    let details = json!({"transformations": [{
        "type": "thinking_dropped",
        "path": "messages.212.content.0",
        "reason": "prefix_binding_mismatch"
    }]});
    let assistant = parse_assistant_with_diagnostics(json!([
        {"type": "anthropic_input_transformations", "timestamp": 1793292736946_i64, "details": details.clone()},
        {"type": "provider_notice", "timestamp": 1793292736947_i64}
    ]));

    let [transformation, notice] = assistant.diagnostics.as_slice() else {
        panic!("expected two diagnostics");
    };
    assert_eq!(transformation.kind, "anthropic_input_transformations");
    assert!(transformation.error.is_none());
    assert_eq!(
        transformation.details.as_ref().map(|value| &value.0),
        Some(&details)
    );
    assert_eq!(notice.details, None);
}

#[test]
fn diagnostic_error_requires_message_and_accepts_string_code() {
    let error: DiagnosticError = serde_json::from_value(json!({
        "message": "provider request failed",
        "code": "ERR_PROVIDER"
    }))
    .unwrap();
    assert_eq!(
        (error.name, error.message.as_str(), error.stack, error.code),
        (
            None,
            "provider request failed",
            None,
            Some(DiagnosticErrorCode::Text("ERR_PROVIDER".into()))
        )
    );
    assert!(serde_json::from_value::<DiagnosticError>(json!({"code": 1006})).is_err());
}

#[test]
fn assistant_message_defaults_diagnostics_to_empty() {
    let assistant = parse_assistant_message(
        vec![json!({"type": "text", "text": "done"})],
        AssistantFixture::new("openai-responses", "openai", "gpt-5.4", "stop"),
    );

    assert!(assistant.diagnostics.is_empty());
}

#[test]
fn diagnostic_item_rejects_unknown_field() {
    let mut line = assistant_message_json(
        Vec::new(),
        AssistantFixture::new("openai-codex-responses", "openai-codex", "gpt-5.5", "error"),
    );

    line["message"]["diagnostics"] = json!([{
        "type": "provider_transport_failure",
        "timestamp": 1,
        "error": {
            "name": "Error",
            "message": "boom",
            "stack": "trace"
        },
        "details": {},
        "bogus": true
    }]);

    assert_parse_error_contains_any("rejects unknown diagnostic field", line, &["bogus"]);
}

#[test]
fn diagnostic_error_rejects_unknown_field() {
    let mut line = assistant_message_json(
        Vec::new(),
        AssistantFixture::new("openai-codex-responses", "openai-codex", "gpt-5.5", "error"),
    );

    line["message"]["diagnostics"] = json!([{
        "type": "provider_transport_failure",
        "timestamp": 1,
        "error": {
            "name": "Error",
            "message": "boom",
            "stack": "trace",
            "bogus": "nope"
        },
        "details": {}
    }]);

    assert_parse_error_contains_any("rejects unknown diagnostic error field", line, &["bogus"]);
}

#[test]
fn diagnostic_error_code_order_is_total() {
    let codes = [
        DiagnosticErrorCode::Text("ERR_A".into()),
        DiagnosticErrorCode::Text("ERR_B".into()),
        DiagnosticErrorCode::Number(Number::from(1)),
        DiagnosticErrorCode::Number(Number::from(1)),
        DiagnosticErrorCode::Number(Number::from_f64(-0.0).unwrap()),
        DiagnosticErrorCode::Number(Number::from_f64(0.0).unwrap()),
        DiagnosticErrorCode::Number(Number::from_f64(-1.0).unwrap()),
    ];

    for left in &codes {
        for right in &codes {
            assert_eq!(left.cmp(right), right.cmp(left).reverse());
            assert_eq!(left.cmp(right) == Ordering::Equal, left == right);
            for third in &codes {
                if left <= right && right <= third {
                    assert!(left <= third);
                }
            }
        }
    }
}

#[test]
fn assistant_stop_reason_stop() {
    let assistant = parse_assistant_message(
        vec![json!({"type": "text", "text": "done"})],
        AssistantFixture::new(
            "anthropic-messages",
            "anthropic",
            "claude-sonnet-4-5",
            "stop",
        ),
    );

    assert_eq!(assistant.stop_reason, AssistantStopReason::Stop);
}

#[test]
fn assistant_stop_reason_length() {
    let assistant = parse_assistant_message(
        vec![json!({"type": "text", "text": "truncated"})],
        AssistantFixture::new("openai-completions", "openai", "gpt-5.4", "length"),
    );

    assert_eq!(assistant.stop_reason, AssistantStopReason::Length);
}

/// The openai-codex-responses api reports the provider's own stop reason
/// beside the one pi normalizes it to, so the two must survive independently.
#[test]
fn assistant_raw_stop_reason_kept_beside_normalized_stop_reason() {
    let assistant = parse_assistant_message(
        vec![json!({"type": "text", "text": "done"})],
        AssistantFixture::new(
            "openai-codex-responses",
            "openai-codex",
            "gpt-5.6-sol",
            "toolUse",
        )
        .with_raw_stop_reason("completed"),
    );

    assert_eq!(assistant.stop_reason, AssistantStopReason::ToolUse);
    assert_eq!(assistant.raw_stop_reason.as_deref(), Some("completed"));
}

/// Pi times each assistant turn with a sub-millisecond clock, so the field is
/// fractional and often present; neither may cost the turn's billable usage.
#[test]
fn assistant_duration_ms_is_optional_and_fractional() {
    let base = assistant_message_json(
        vec![],
        AssistantFixture::new(
            "openai-completions",
            "openrouter",
            "z-ai/glm-5.3-flash",
            "stop",
        ),
    );
    let mut value = base.clone();
    value["message"]["durationMs"] = json!(127.75_f64);
    let RoleMessage::Assistant(assistant) = parse_role_message(value) else {
        panic!("expected Assistant")
    };
    assert_eq!(
        assistant.duration_ms,
        Some(Decimal::from_str_exact("127.75").unwrap())
    );
    let RoleMessage::Assistant(assistant) = parse_role_message(base) else {
        panic!("expected Assistant")
    };
    assert_eq!(assistant.duration_ms, None);
}

#[test]
fn assistant_thinking_levels_are_optional_and_preserve_provider_value() {
    let fixture = AssistantFixture::new("openai-completions", "openrouter", "gpt-5.5", "stop");
    let base = assistant_message_json(vec![], fixture);
    for (label, thinking, provider_thinking) in [
        ("omitted", None, None),
        ("provider value", Some("high"), Some("provider-adaptive")),
    ] {
        let mut value = base.clone();
        if let Some(level) = thinking {
            value["message"]["thinkingLevel"] = json!(level);
        }
        if let Some(level) = provider_thinking {
            value["message"]["providerThinkingLevel"] = json!(level);
        }
        let RoleMessage::Assistant(assistant) = parse_role_message(value) else {
            panic!("expected Assistant")
        };
        assert_eq!(
            assistant.thinking_level,
            thinking.map(|_| ThinkingLevel::High),
            "{label}"
        );
        assert_eq!(
            assistant.provider_thinking_level.as_deref(),
            provider_thinking,
            "{label}"
        );
    }
}

#[test]
fn assistant_thinking_opaque_signature() {
    let signature = parse_assistant_thinking_signature(
        json!("opaque-sig"),
        "anthropic-messages",
        "anthropic",
        "claude-sonnet-4-5",
    );

    match signature {
        ThinkingSignature::Opaque(signature) => {
            assert_eq!(signature, "opaque-sig");
        }
        other => panic!("expected opaque thinking signature, got {other:?}"),
    }
}

#[test]
fn assistant_thinking_structured_signature() {
    let signature = parse_assistant_thinking_signature(
        json!({
            "id": "thk_1",
            "type": "reasoning",
            "encrypted_content": "abc",
            "summary": ["a", "b"],
        }),
        "openai-responses",
        "openai",
        "gpt-5",
    );

    match signature {
        ThinkingSignature::Structured(signature) => {
            assert_eq!(signature.id, "thk_1");
            assert_eq!(signature.summary, vec!["a".to_string(), "b".to_string()]);
        }
        other => panic!("expected structured signature, got {other:?}"),
    }
}

#[test]
fn subagent_tool_result_accepts_error_fields() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "subagent failed"})],
        false,
        Some(json!({
            "mode": "single",
            "results": [{
                "agent": "scout",
                "task": "Inspect duplication hotspots",
                "exitCode": 1,
                "usage": {
                    "input": 0,
                    "output": 0,
                    "cacheRead": 0,
                    "cacheWrite": 0,
                    "cost": 0,
                    "turns": 0
                },
                "model": "openai-codex/gpt-5.4-mini",
                "artifactPaths": {
                    "inputPath": "/tmp/input.md",
                    "outputPath": "/tmp/output.md",
                    "jsonlPath": "/tmp/session.jsonl",
                    "metadataPath": "/tmp/meta.json"
                },
                "error": "No API key found",
                "progressSummary": {
                    "toolCount": 0,
                    "tokens": 0,
                    "durationMs": 4136
                },
                "finalOutput": "",
                "savedOutputPath": "/tmp/quality.md",
                "attemptedModels": ["openai-codex/gpt-5.4-mini"],
                "sessionFile": "/tmp/subagent-session.jsonl",
                "toolCalls": [{
                    "text": "grep {\"pattern\":\"duplication\"}",
                    "expandedText": "grep {\"pattern\":\"duplication\"}"
                }],
                "modelAttempts": [{
                    "model": "openai-codex/gpt-5.4-mini",
                    "success": false,
                    "exitCode": 1,
                    "error": "No API key found",
                    "usage": {
                        "input": 0,
                        "output": 0,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                        "cost": 0,
                        "turns": 0
                    }
                }]
            }],
            "artifacts": {
                "dir": "/tmp/subagent-artifacts",
                "files": [{
                    "inputPath": "/tmp/input.md",
                    "outputPath": "/tmp/output.md",
                    "jsonlPath": "/tmp/session.jsonl",
                    "metadataPath": "/tmp/meta.json"
                }]
            }
        })),
    ));

    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };

    assert_eq!(
        details.results[0].error.as_deref(),
        Some("No API key found")
    );
    assert_eq!(
        details.results[0].saved_output_path,
        Some(PathBuf::from("/tmp/quality.md"))
    );
    assert_eq!(
        details.results[0].model_attempts.as_ref().unwrap()[0]
            .error
            .as_deref(),
        Some("No API key found")
    );
    assert_eq!(
        details.results[0].session_file,
        Some(PathBuf::from("/tmp/subagent-session.jsonl"))
    );
    assert_eq!(
        details.results[0].tool_calls.as_ref().unwrap()[0].text,
        "grep {\"pattern\":\"duplication\"}"
    );
    assert_eq!(
        details.results[0].task.as_deref(),
        Some("Inspect duplication hotspots")
    );
    assert_eq!(details.results[0].final_output.as_deref(), Some(""));

    // The wire fixture carries a non-zero `durationMs`, so asserting
    // `progress_summary` value-by-value pins both the camelCase rename and the
    // numeric meaning. A swap of `tool_count`/`tokens`/`duration_ms` would
    // otherwise survive parsing because the underlying struct is
    // `deny_unknown_fields` only, not value-checked.
    let progress_summary = details.results[0]
        .progress_summary
        .as_ref()
        .expect("expected progress_summary");
    assert_eq!(progress_summary.tool_count, 0);
    assert_eq!(progress_summary.tokens, 0);
    assert_eq!(progress_summary.duration_ms, 4136);
}

#[test]
fn subagent_tool_result_accepts_result_response() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "subagent completed"})],
        false,
        Some(json!({
            "mode": "single",
            "results": [{
                "agent": "scout",
                "task": "Inspect parser compatibility",
                "response": "No issues found"
            }]
        })),
    ));

    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    assert_eq!(
        details.results[0].task.as_deref(),
        Some("Inspect parser compatibility")
    );
    assert_eq!(
        details.results[0].response.as_deref(),
        Some("No issues found")
    );
}

#[test]
fn todo_tool_result_accepts_error_field() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "todo",
        vec![json!({"type": "text", "text": "Error: addBlockedBy: #6 not found"})],
        false,
        Some(json!({
            "action": "update",
            "params": {
                "action": "update",
                "id": 5,
                "status": "pending",
                "addBlockedBy": [6]
            },
            "tasks": [{
                "id": 5,
                "subject": "Run review agents",
                "status": "in_progress",
                "description": "Invoke review agents",
                "activeForm": "running review agents",
                "metadata": {"source": "review"}
            }],
            "nextId": 6,
            "error": "addBlockedBy: #6 not found"
        })),
    ));

    let Some(ToolResultDetails::Todo(details)) = tool_result.details else {
        panic!("expected Todo details")
    };

    assert_eq!(details.error.as_deref(), Some("addBlockedBy: #6 not found"));
    assert_eq!(details.params.add_blocked_by, Some(vec![6]));
    assert_eq!(
        details.tasks[0]
            .metadata
            .as_ref()
            .map(|value| value.0.clone()),
        Some(json!({"source": "review"}))
    );
}

/// Corrupted model streams have been observed hallucinating extra keys in the
/// echoed `params` (e.g. `actionactionadeveloper`); those must not fail the line.
#[test]
fn todo_tool_result_accepts_hallucinated_params_keys() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "todo",
        vec![json!({"type": "text", "text": "Created #14"})],
        false,
        Some(json!({
            "action": "create",
            "params": {
                "actionactionadeveloper": "functions.todo",
                "action": "create",
                "subject": "Remove unreachable child deadline branch"
            },
            "tasks": [],
            "nextId": 15
        })),
    ));

    let Some(ToolResultDetails::Todo(details)) = tool_result.details else {
        panic!("expected Todo details")
    };
    assert_eq!(details.params.action, "create");
    assert_eq!(
        details.params.subject.as_deref(),
        Some("Remove unreachable child deadline branch")
    );
}

/// Accepts a `subjects` array for bulk task creation.
#[test]
fn todo_tool_result_accepts_subjects_param() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "todo",
        vec![json!({"type": "text", "text": "created todos"})],
        false,
        Some(json!({
            "action": "create",
            "params": {
                "action": "create",
                "subjects": ["first", "second"]
            },
            "tasks": [],
            "nextId": 1
        })),
    ));

    let Some(ToolResultDetails::Todo(details)) = tool_result.details else {
        panic!("expected Todo details")
    };

    assert_eq!(
        details.params.subjects,
        Some(vec!["first".to_string(), "second".to_string()])
    );
}

#[test]
fn fact_list_tool_result_accepts_count() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "fact_list",
        vec![json!({"type": "text", "text": "No facts found matching the given filters."})],
        false,
        Some(json!({
            "count": 0
        })),
    ));

    let Some(ToolResultDetails::Count(details)) = tool_result.details else {
        panic!("expected Count details")
    };
    assert_eq!(details.count, 0);
}

/// Deserializes intercom tool-result details and unwraps the loose
/// extension-shape variant the intercom detail tests pin.
fn parse_loose_intercom_details(value: Value) -> IntercomLooseDetails {
    match serde_json::from_value::<IntercomResultDetails>(value)
        .expect("intercom result details should parse")
    {
        IntercomResultDetails::Loose(details) => details,
        other => panic!("expected loose intercom details, got {other:?}"),
    }
}

#[test]
fn intercom_tool_result_accepts_delivery_status() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "intercom",
        vec![json!({
            "type": "text",
            "text": "Reply to \"subagent-documentation-reviewer-4194b4bf-3\" was not delivered: Session not found"
        })],
        false,
        Some(json!({
            "messageId": "ca42f2de-5fe9-4920-be2f-396cb2917bb8",
            "delivered": false,
            "reason": "Session not found"
        })),
    ));

    let Some(ToolResultDetails::Intercom(IntercomResultDetails::Loose(details))) =
        tool_result.details
    else {
        panic!("expected loose Intercom details")
    };
    assert_eq!(
        details.message_id.as_deref(),
        Some("ca42f2de-5fe9-4920-be2f-396cb2917bb8")
    );
    assert_eq!(details.delivered, Some(false));
    assert_eq!(details.reason.as_deref(), Some("Session not found"));
    assert_eq!(details.error, None);
}

#[test]
fn intercom_tool_result_accepts_error_flag() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "intercom",
        vec![json!({
            "type": "text",
            "text": "Failed to reply: No active intercom context to reply to"
        })],
        false,
        Some(json!({"error": true})),
    ));

    let Some(ToolResultDetails::Intercom(IntercomResultDetails::Loose(details))) =
        tool_result.details
    else {
        panic!("expected loose Intercom details")
    };
    assert_eq!(details.error, Some(true));
    assert_eq!(details.message_id, None);
    assert_eq!(details.delivered, None);
    assert_eq!(details.reason, None);
}

#[test]
fn workspace_session_summaries_tool_result_accepts_counts() {
    let tool_result = tool_result_with_details(
        "workspace_session_summaries",
        json!({"current": 0, "live": 1, "persisted": 2, "peers": 3}),
    );

    let Some(ToolResultDetails::WorkspaceSessionSummaries(details)) = tool_result.details else {
        panic!("expected workspace session summaries details")
    };
    assert_eq!(details.current, 0);
    assert_eq!(details.live, 1);
    assert_eq!(details.persisted, 2);
    assert_eq!(details.peers, 3);
}

#[test]
fn instinct_list_tool_result_accepts_count() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "instinct_list",
        vec![json!({"type": "text", "text": "1 instinct(s)"})],
        false,
        Some(json!({
            "count": 1
        })),
    ));

    let Some(ToolResultDetails::Count(details)) = tool_result.details else {
        panic!("expected Count details")
    };
    assert_eq!(details.count, 1);
}

#[test]
fn ask_user_tool_result_accepts_selection_response() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "ask_user",
        vec![json!({
            "type": "text",
            "text": "User answered: Continue - No need to run the review agents again"
        })],
        false,
        Some(json!({
            "question": "We\'ve reached the third review-agent pass. Should I continue and make the last two small code-review fixes?",
            "context": "Current state: cargo nextest passed for cost_analyzer + pi_logs.",
            "options": [
                {
                    "title": "Continue",
                    "description": "Apply the two follow-up fixes."
                },
                {
                    "title": "Stop here",
                    "description": "Leave the current code as-is."
                }
            ],
            "response": {
                "kind": "selection",
                "selections": ["Continue"],
                "comment": "No need to run the review agents again"
            },
            "cancelled": false
        })),
    ));

    let Some(ToolResultDetails::AskUser(AskUserDetails::Single(details))) = tool_result.details
    else {
        panic!("expected single AskUser details")
    };

    assert_eq!(
        details.context.as_deref(),
        Some("Current state: cargo nextest passed for cost_analyzer + pi_logs.")
    );
    assert_eq!(
        details.options,
        vec![
            AskUserOption::Detailed(AskUserDetailedOption {
                title: "Continue".to_string(),
                description: Some("Apply the two follow-up fixes.".to_string()),
            }),
            AskUserOption::Detailed(AskUserDetailedOption {
                title: "Stop here".to_string(),
                description: Some("Leave the current code as-is.".to_string()),
            })
        ]
    );
    match details.response {
        Some(AskUserResponse::Selection {
            selections,
            comment,
        }) => {
            assert_eq!(selections, vec!["Continue".to_string()]);
            assert_eq!(
                comment.as_deref(),
                Some("No need to run the review agents again")
            );
        }
        other => panic!("expected selection response, got {other:?}"),
    }
    assert!(!details.cancelled);
}

#[test]
fn ask_user_tool_result_rejects_unknown_option_field() {
    let err = parse_err(tool_result_message_json(
        "ask_user",
        vec![json!({"type": "text", "text": "invalid option"})],
        false,
        Some(json!({
            "question": "Continue?",
            "options": [{
                "title": "Yes",
                "description": "Proceed",
                "unexpected": true
            }],
            "cancelled": false
        })),
    ));
    let msg = err.to_string();
    assert!(
        msg.contains("unexpected"),
        "expected parse error to mention unexpected, got: {msg}"
    );
}

#[test]
fn contact_supervisor_tool_result_accepts_error_flag() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "contact_supervisor",
        vec![json!({"type": "text", "text": "Failed: no reply within 10 minutes"})],
        false,
        Some(json!({"error": true})),
    ));

    let Some(ToolResultDetails::ContactSupervisor(details)) = tool_result.details else {
        panic!("expected ContactSupervisor details")
    };

    assert_eq!(details.error, Some(true));
}

#[test]
fn contact_supervisor_tool_result_accepts_structured_reply() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "contact_supervisor",
        vec![json!({
            "type": "text",
            "text": "**Reply from supervisor:**\n{\"challenge\":\"test\"}"
        })],
        false,
        Some(json!({
            "requestId": "c8262d7c-32d6-430a-96e2-a515bf6c6085",
            "reason": "interview_request",
            "structuredReply": {"challenge": "test"}
        })),
    ));

    let Some(ToolResultDetails::ContactSupervisor(details)) = tool_result.details else {
        panic!("expected ContactSupervisor details")
    };

    assert_eq!(details.reason.as_deref(), Some("interview_request"));
    assert_eq!(
        details.structured_reply,
        Some(JsonBlob::from(json!({"challenge": "test"})))
    );
}

#[test]
fn lens_diagnostics_full_accepts_partial_runners_and_analysis_root_validation() {
    let mut full = lens_full_details(route_fixture("lens-summary"));
    full["partialRunners"] = json!(["opengrep", "typos"]);
    full["analysisRootValidation"] = json!({"state": "safe", "root": "/tmp/project"});

    let Some(ToolResultDetails::LensDiagnostics(LensDiagnosticsDetails::Full(
        LensDiagnosticsFull::Findings(details),
    ))) = tool_result_with_details("lens_diagnostics", full).details
    else {
        panic!("expected lens full findings details")
    };

    assert_eq!(
        details.partial_runners,
        Some(vec!["opengrep".to_string(), "typos".to_string()])
    );
    assert_eq!(
        details
            .analysis_root_validation
            .expect("expected validation")
            .0,
        json!({"state": "safe", "root": "/tmp/project"})
    );
}

#[test]
fn lens_diagnostics_full_preserves_analyzer_failure_reason() {
    let mut full = lens_full_details(route_fixture("lens-summary"));
    full["failedAnalyzers"] = json!([
        {"id": "opengrep", "reason": "no-report", "summary": "Could not start"},
        {"id": "jscpd", "summary": "analyzer reported an unsuccessful run"}
    ]);

    let Some(ToolResultDetails::LensDiagnostics(LensDiagnosticsDetails::Full(
        LensDiagnosticsFull::Findings(details),
    ))) = tool_result_with_details("lens_diagnostics", full).details
    else {
        panic!("expected lens full findings details")
    };

    assert_eq!(
        details.failed_analyzers[0].reason,
        Some(LensAnalyzerFailureReason::NoReport)
    );
    assert_eq!(details.failed_analyzers[1].reason, None);
}

/// The producer's reason vocabulary is closed, so an unrecognized value must
/// not slip through as an unspecified failure.
#[test]
fn lens_diagnostics_full_rejects_unknown_analyzer_failure_reason() {
    let mut full = lens_full_details(route_fixture("lens-summary"));
    full["failedAnalyzers"] = json!([{"id": "opengrep", "reason": "melted", "summary": ""}]);

    assert_parse_error_contains_any(
        "lens full unknown analyzer reason",
        tool_result_message_json(
            "lens_diagnostics",
            vec![json!({"type": "text", "text": "ok"})],
            false,
            Some(full),
        ),
        &["did not match any variant", "unknown variant"],
    );
}

/// `jsonCell` marks a details envelope whose first text block is a
/// machine-parsed payload; older logs omit it entirely.
#[test]
fn report_tools_accept_the_json_cell_marker() {
    let Some(ToolResultDetails::ModuleReport(module)) =
        tool_result_with_details("module_report", route_fixture("module-report")).details
    else {
        panic!("expected module_report details")
    };
    assert!(!module.json_cell);

    let mut module_json = route_fixture("module-report");
    module_json["jsonCell"] = json!(true);
    let Some(ToolResultDetails::ModuleReport(module)) =
        tool_result_with_details("module_report", module_json).details
    else {
        panic!("expected module_report details")
    };
    assert!(module.json_cell);
}

#[test]
fn mcp_tool_result_accepts_call_result() {
    let details = parse_mcp_call_success(
        vec![json!({
            "type": "text",
            "text": "{\"exit_code\":0,\"stderr\":\"\",\"stdout\":\"working tree clean\\n\"}"
        })],
        json!({
            "mode": "call",
            "mcpResult": {
                "content": [{
                    "type": "text",
                    "text": "{\"exit_code\":0,\"stderr\":\"\",\"stdout\":\"working tree clean\\n\"}"
                }],
                "structuredContent": {
                    "exit_code": 0,
                    "stderr": "",
                    "stdout": "working tree clean\n"
                },
                "isError": false
            },
            "server": "git-read-only",
            "tool": "status"
        }),
    );

    assert_eq!(details.server, "git-read-only");
    assert_eq!(details.tool.as_ref().map(McpTool::name), Some("status"));

    let mcp_result = details.mcp_result.expect("expected mcp result");
    assert_eq!(mcp_result.is_error, Some(false));
    assert_eq!(
        mcp_result.structured_content,
        Some(JsonBlob::from(json!({
            "exit_code": 0,
            "stderr": "",
            "stdout": "working tree clean\n"
        })))
    );
}

#[test]
fn mcp_tool_result_accepts_arbitrary_structured_content() {
    let details = parse_mcp_call_success(
        vec![json!({
            "type": "text",
            "text": "resource payload available"
        })],
        json!({
            "mode": "call",
            "mcpResult": {
                "content": [{
                    "type": "resource",
                    "resource": {"uri": "mcp://example/items/1", "text": "payload"}
                }],
                "structuredContent": {
                    "items": [{"id": 1, "name": "example"}],
                    "nextCursor": "cursor-2"
                },
                "isError": false
            },
            "server": "project-tools",
            "tool": "list_items"
        }),
    );

    let mcp_result = details.mcp_result.expect("expected mcp result");
    assert_eq!(
        mcp_result.content,
        Some(vec![JsonBlob::from(json!({
            "type": "resource",
            "resource": {"uri": "mcp://example/items/1", "text": "payload"}
        }))])
    );
    assert_eq!(
        mcp_result.structured_content,
        Some(JsonBlob::from(json!({
            "items": [{"id": 1, "name": "example"}],
            "nextCursor": "cursor-2"
        })))
    );
}

#[test]
fn mcp_tool_result_accepts_missing_structured_content() {
    let details = parse_mcp_call_success(
        vec![
            json!({"type": "text", "text": "stdout: \n\n "}),
            json!({
                "type": "text",
                "text": "stderr: \n\n warning: workspace hack crate has no edition"
            }),
        ],
        json!({
            "mode": "call",
            "mcpResult": {
                "content": [
                    {"type": "text", "text": "stdout: \n\n "},
                    {
                        "type": "text",
                        "text": "stderr: \n\n warning: workspace hack crate has no edition"
                    }
                ],
                "isError": false
            },
            "server": "project-tools",
            "tool": "run_tests"
        }),
    );

    let mcp_result = details.mcp_result.expect("expected mcp result");
    assert_eq!(mcp_result.is_error, Some(false));
    assert!(mcp_result.structured_content.is_none());
    assert_eq!(details.server, "project-tools");
    assert_eq!(details.tool.as_ref().map(McpTool::name), Some("run_tests"));
}

#[test]
fn mcp_tool_result_preserves_missing_is_error() {
    let details = parse_mcp_call_success(
        vec![],
        json!({"mode": "call", "mcpResult": {}, "server": "grafana"}),
    );

    assert_eq!(
        details.mcp_result.expect("expected mcp result").is_error,
        None
    );
}

#[test]
fn mcp_tool_result_accepts_describe_mode() {
    let details = parse_mcp_details(
        vec![json!({
            "type": "text",
            "text": "jj_read_only_run\nServer: jj-read-only"
        })],
        json!({
            "mode": "describe",
            "server": "jj-read-only",
            "tool": {
                "name": "jj_read_only_run",
                "originalName": "run",
                "description": "Runs a jj command",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project_dir": {"type": "string"}
                    },
                    "required": ["project_dir"]
                }
            }
        }),
    );

    let McpModeDetails::Describe(McpDescribeDetails::Success(details)) = details else {
        panic!("expected successful describe-mode Mcp details")
    };
    assert_eq!(details.server, "jj-read-only");
    let described = details.tool.described().expect("expected described tool");
    assert_eq!(described.name, "jj_read_only_run");
    assert_eq!(described.original_name.as_deref(), Some("run"));
    assert_eq!(described.description, "Runs a jj command");
    assert_eq!(
        described.input_schema,
        JsonBlob::from(json!({
            "type": "object",
            "properties": {
                "project_dir": {"type": "string"}
            },
            "required": ["project_dir"]
        }))
    );
}

#[test]
fn mcp_tool_result_accepts_call_failure() {
    let details = parse_mcp_call_error(
        vec![json!({
            "type": "text",
            "text": "Failed to call tool: MCP error -32600: Project tools not approved"
        })],
        json!({
            "mode": "call",
            "error": "call_failed",
            "message": "MCP error -32600: Project tools not approved",
            "mcpResult": {"isError": true, "omitted": true},
            "outputGuard": {"truncated": true}
        }),
    );

    assert_eq!(details.error, "call_failed");
    assert_eq!(
        details.message.as_deref(),
        Some("MCP error -32600: Project tools not approved")
    );
    assert!(details.mcp_result.is_some());
    assert!(details.output_guard.is_some());
}

#[test]
fn mcp_tool_result_rejects_unknown_mode() {
    let err = parse_err(tool_result_message_json(
        "mcp",
        vec![json!({"type": "text", "text": "unknown mode"})],
        false,
        Some(json!({"mode": "probe"})),
    ));
    let msg = err.to_string();
    assert!(
        msg.contains("probe"),
        "expected parse error to mention probe, got: {msg}"
    );
}

#[test]
fn code_search_tool_result_accepts_error_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "code_search",
        vec![json!({
            "type": "text",
            "text": "Error: MCP error -32602: Tool get_code_context_exa not found"
        })],
        false,
        Some(json!({
            "query": "jscpd ignore comment syntax ignore-start ignore-end",
            "maxTokens": 2000,
            "error": "MCP error -32602: Tool get_code_context_exa not found"
        })),
    ));

    let Some(ToolResultDetails::CodeSearch(details)) = tool_result.details else {
        panic!("expected CodeSearch details")
    };

    assert_eq!(
        details.query,
        "jscpd ignore comment syntax ignore-start ignore-end"
    );
    assert_eq!(details.max_tokens, 2000);
    assert_eq!(details.mode, None);
    assert_eq!(
        details.error.as_deref(),
        Some("MCP error -32602: Tool get_code_context_exa not found")
    );
}

#[test]
fn code_search_tool_result_accepts_fallback_mode_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "code_search",
        vec![json!({
            "type": "text",
            "text": "code search fallback results"
        })],
        false,
        Some(json!({
            "query": "sidecar ordering fallback",
            "maxTokens": 3000,
            "mode": "web-search-fallback"
        })),
    ));

    let Some(ToolResultDetails::CodeSearch(details)) = tool_result.details else {
        panic!("expected CodeSearch details")
    };

    assert_eq!(details.query, "sidecar ordering fallback");
    assert_eq!(details.max_tokens, 3000);
    assert_eq!(details.mode.as_deref(), Some("web-search-fallback"));
    assert_eq!(details.error, None);
}

#[test]
fn read_tool_result_accepts_lines_truncated() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "read",
        vec![json!({
            "type": "text",
            "text": "{\n  \"defaultProvider\": \"openai\"\n}"
        })],
        false,
        Some(json!({
            "truncation": {
                "content": "{\n  \"defaultProvider\": \"openai\"\n}",
                "truncated": true,
                "truncatedBy": "bytes",
                "totalLines": 100,
                "totalBytes": 64226,
                "outputLines": 79,
                "outputBytes": 51016,
                "lastLinePartial": false,
                "firstLineExceedsLimit": false,
                "maxLines": 9007199254740991u64,
                "maxBytes": 51200
            },
            "linesTruncated": true,
            "matchLimitReached": 100
        })),
    ));

    let Some(ToolResultDetails::Read(details)) = tool_result.details else {
        panic!("expected Read details")
    };

    let truncation = details
        .truncation
        .as_ref()
        .expect("expected truncation details");
    assert!(truncation.truncated);
    assert_eq!(truncation.truncated_by, TruncatedBy::Bytes);
    assert_eq!(details.lines_truncated, Some(true));
    assert_eq!(details.match_limit_reached, Some(100));
}

#[test]
fn web_search_tool_result_accepts_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "web_search",
        vec![json!({"type": "text", "text": "Found 3 results"})],
        false,
        Some(json!({
            "searchId": "search_1",
            "fetchId": "fetch_1",
            "queryCount": 2,
            "successfulQueries": 1,
            "totalResults": 3,
            "includeContent": true,
            "queries": ["rust serde deny_unknown_fields", "pi log parser"],
            "fetchUrls": ["https://example.com/page1", "https://example.com/page2"],
            "queryProviders": [{"query": "rust serde deny_unknown_fields", "providers": ["exa"]}],
            "truncated": false,
            "originalChars": 12007u64,
            "returnedChars": 12007u64,
            "omittedChars": 0u64
        })),
    ));

    let Some(ToolResultDetails::WebSearch(details)) = tool_result.details else {
        panic!("expected WebSearch details")
    };

    assert_eq!(details.search_id.as_deref(), Some("search_1"));
    assert_eq!(details.fetch_id.as_deref(), Some("fetch_1"));
    assert_eq!(details.total_results, 3);
    assert!(details.include_content);

    assert!(!details.curated);
    assert_eq!(details.curated_from, None);
    assert_eq!(details.curated_queries, None);
    assert_eq!(details.summary, None);
    assert!(!details.cancelled);
    assert_eq!(details.error, None);
    assert_eq!(details.cancel_reason, None);
    assert_eq!(
        details.query_providers.as_deref(),
        Some(
            &[QueryProviderInfo {
                query: "rust serde deny_unknown_fields".to_string(),
                providers: vec!["exa".to_string()],
            }][..]
        )
    );
    assert_eq!(details.original_chars, 12007);
    assert_eq!(details.returned_chars, 12007);
    assert_eq!(details.omitted_chars, 0);
    assert!(!details.truncated);
    assert_eq!(
        details.fetch_urls.as_deref(),
        Some(
            &[
                "https://example.com/page1".to_string(),
                "https://example.com/page2".to_string()
            ][..]
        )
    );
}

#[test]
fn web_search_tool_result_accepts_curated_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "web_search",
        vec![json!({"type": "text", "text": "Found curated results"})],
        false,
        Some(json!({
            "searchId": "search_curated",
            "fetchId": "fetch_curated",
            "queryCount": 3,
            "successfulQueries": 2,
            "totalResults": 10,
            "includeContent": true,
            "queries": ["initial query", "follow up", "third query"],
            "curated": true,
            "curatedFrom": 3,
            "curatedQueries": [{
                "query": "curated query one",
                "provider": "exa",
                "answer": "Curated answer one",
                "sources": [{
                    "title": "Example Source",
                    "url": "https://example.com/source1"
                }]
            }, {
                "query": "curated query two",
                "provider": "perplexity",
                "answer": "Curated answer two",
                "sources": [{
                    "title": "Another Source",
                    "url": "https://example.com/source2"
                }, {
                    "title": "Third Source",
                    "url": "https://example.com/source3"
                }]
            }],
            "summary": {
                "text": "Curated search summary text",
                "workflow": "curated-search",
                "model": "claude-sonnet-4-5",
                "durationMs": 1234,
                "tokenEstimate": 567,
                "fallbackUsed": true,
                "fallbackReason": "primary search failed",
                "edited": true
            }
        })),
    ));

    let Some(ToolResultDetails::WebSearch(details)) = tool_result.details else {
        panic!("expected WebSearch details")
    };

    assert!(details.curated);
    assert_eq!(details.curated_from, Some(3));

    let curated_queries = details
        .curated_queries
        .as_ref()
        .expect("expected curated queries");
    assert_eq!(curated_queries.len(), 2);

    assert_eq!(curated_queries[0].query, "curated query one");
    assert_eq!(curated_queries[0].provider.as_deref(), Some("exa"));
    assert_eq!(
        curated_queries[0].answer.as_deref(),
        Some("Curated answer one")
    );
    let sources_0 = curated_queries[0]
        .sources
        .as_ref()
        .expect("expected sources");
    assert_eq!(sources_0.len(), 1);
    assert_eq!(sources_0[0].title, "Example Source");
    assert_eq!(sources_0[0].url, "https://example.com/source1");
    assert_eq!(curated_queries[0].error, None);

    assert_eq!(curated_queries[1].query, "curated query two");
    assert_eq!(curated_queries[1].provider.as_deref(), Some("perplexity"));
    assert_eq!(
        curated_queries[1].answer.as_deref(),
        Some("Curated answer two")
    );
    let sources_1 = curated_queries[1]
        .sources
        .as_ref()
        .expect("expected sources");
    assert_eq!(sources_1.len(), 2);
    assert_eq!(sources_1[0].title, "Another Source");
    assert_eq!(sources_1[1].title, "Third Source");
    assert_eq!(curated_queries[1].error, None);

    let summary = details.summary.as_ref().expect("expected summary");
    assert_eq!(summary.text, "Curated search summary text");
    assert_eq!(summary.workflow, "curated-search");
    assert_eq!(summary.model.as_deref(), Some("claude-sonnet-4-5"));
    assert_eq!(summary.duration_ms, Some(1234));
    assert_eq!(summary.token_estimate, Some(567));
    assert!(summary.fallback_used);
    assert_eq!(
        summary.fallback_reason.as_deref(),
        Some("primary search failed")
    );
    assert!(summary.edited);
}

#[test]
fn web_search_tool_result_summary_defaults() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "web_search",
        vec![json!({"type": "text", "text": "Found results"})],
        false,
        Some(json!({
            "searchId": "search_1",
            "queryCount": 1,
            "successfulQueries": 1,
            "totalResults": 5,
            "includeContent": false,
            "queries": ["rust serde"],
            "curated": true,
            "summary": {
                "text": "Summary text",
                "workflow": "curated-web-search"
            }
        })),
    ));

    let Some(ToolResultDetails::WebSearch(details)) = tool_result.details else {
        panic!("expected WebSearch details")
    };

    let summary = details.summary.as_ref().expect("expected summary");
    assert_eq!(summary.text, "Summary text");
    assert_eq!(summary.workflow, "curated-web-search");
    assert_eq!(summary.model, None);
    assert_eq!(summary.duration_ms, None);
    assert_eq!(summary.token_estimate, None);
    assert!(!summary.fallback_used);
    assert_eq!(summary.fallback_reason, None);
    assert!(!summary.edited);
}

#[test]
fn web_search_summary_serializes_fallback_reason_as_camel_case() {
    let value = serde_json::to_value(SearchSummary {
        text: "Summary text".to_string(),
        workflow: "curated-web-search".to_string(),
        model: None,
        duration_ms: None,
        token_estimate: None,
        fallback_used: true,
        fallback_reason: Some("primary search failed".to_string()),
        edited: false,
    })
    .expect("serialize search summary");

    assert_eq!(
        value.get("fallbackReason").and_then(Value::as_str),
        Some("primary search failed")
    );
    assert!(value.get("fallback_reason").is_none());
}

#[test]
fn web_search_tool_result_rejects_unknown_curated_query_source_field() {
    let err = parse_err(tool_result_message_json(
        "web_search",
        vec![json!({"type": "text", "text": "curated"})],
        false,
        Some(json!({
            "searchId": "search_1",
            "queryCount": 1,
            "successfulQueries": 1,
            "totalResults": 1,
            "includeContent": false,
            "queries": ["query"],
            "curated": true,
            "curatedQueries": [{
                "query": "q",
                "sources": [{
                    "title": "Test",
                    "url": "https://example.com",
                    "unexpected": true
                }]
            }]
        })),
    ))
    .to_string();

    assert!(
        err.contains("unknown field") || err.contains("unexpected"),
        "expected parse error mentioning unknown source field, got: {err}"
    );
}

#[test]
fn web_search_tool_result_rejects_unknown_curated_query_field() {
    let err = parse_err(tool_result_message_json(
        "web_search",
        vec![json!({"type": "text", "text": "curated"})],
        false,
        Some(json!({
            "searchId": "search_1",
            "queryCount": 1,
            "successfulQueries": 1,
            "totalResults": 1,
            "includeContent": false,
            "queries": ["query"],
            "curated": true,
            "curatedQueries": [{
                "query": "q",
                "unexpected": true
            }]
        })),
    ))
    .to_string();

    assert!(
        err.contains("unknown field") || err.contains("unexpected"),
        "expected parse error mentioning unknown curated query field, got: {err}"
    );
}

#[test]
fn web_search_tool_result_rejects_unknown_summary_field() {
    let err = parse_err(tool_result_message_json(
        "web_search",
        vec![json!({"type": "text", "text": "curated"})],
        false,
        Some(json!({
            "searchId": "search_1",
            "queryCount": 1,
            "successfulQueries": 1,
            "totalResults": 1,
            "includeContent": false,
            "queries": ["query"],
            "curated": true,
            "summary": {
                "text": "summary",
                "workflow": "search",
                "unexpected": true
            }
        })),
    ))
    .to_string();

    assert!(
        err.contains("unknown field") || err.contains("unexpected"),
        "expected parse error mentioning unknown summary field, got: {err}"
    );
}

#[test]
fn web_search_tool_result_accepts_curated_query_error_entry() {
    // A curated query with only query + error (no provider/answer/sources)
    // exercises the optional success-only fields on CuratedQueryInfo.
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "web_search",
        vec![json!({"type": "text", "text": "Found partial curated results"})],
        false,
        Some(json!({
            "searchId": "search_1",
            "fetchId": "fetch_1",
            "queryCount": 1,
            "successfulQueries": 0,
            "totalResults": 0,
            "includeContent": true,
            "queries": ["failed query"],
            "curated": true,
            "curatedFrom": 1,
            "curatedQueries": [{
                "query": "failed query",
                "error": "This operation was aborted"
            }]
        })),
    ));

    let Some(ToolResultDetails::WebSearch(details)) = tool_result.details else {
        panic!("expected WebSearch details")
    };

    let curated_queries = details
        .curated_queries
        .as_ref()
        .expect("expected curated queries");

    assert_eq!(curated_queries.len(), 1);
    assert_eq!(curated_queries[0].query, "failed query");
    assert_eq!(
        curated_queries[0].error.as_deref(),
        Some("This operation was aborted")
    );
    assert_eq!(curated_queries[0].provider, None);
    assert_eq!(curated_queries[0].answer, None);
    assert_eq!(curated_queries[0].sources, None);
}

#[test]
fn web_search_tool_result_rejects_unknown_details_field() {
    assert_parse_error_contains_any(
        "web_search rejects unknown details field",
        tool_result_message_json(
            "web_search",
            vec![json!({"type": "text", "text": "Found results"})],
            false,
            Some(json!({
                "searchId": "search_1",
                "queryCount": 1,
                "successfulQueries": 1,
                "totalResults": 1,
                "includeContent": false,
                "queries": ["query"],
                "curated": true,
                "unexpected": true
            })),
        ),
        &["unknown field", "unexpected"],
    );
}

#[test]
fn web_search_tool_result_accepts_cancel_reason() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "web_search",
        vec![json!({"type": "text", "text": "Search curation cancelled (stale)."})],
        false,
        Some(json!({
            "searchId": "search_cancelled",
            "queryCount": 2,
            "successfulQueries": 0,
            "totalResults": 0,
            "includeContent": false,
            "queries": ["query one", "query two"],
            "cancelled": true,
            "error": "Search curation cancelled (stale).",
            "cancelReason": "stale"
        })),
    ));

    let Some(ToolResultDetails::WebSearch(details)) = tool_result.details else {
        panic!("expected WebSearch details")
    };

    assert!(details.cancelled);
    assert_eq!(
        details.error.as_deref(),
        Some("Search curation cancelled (stale).")
    );
    assert_eq!(details.cancel_reason.as_deref(), Some("stale"));
    assert_eq!(details.search_id.as_deref(), Some("search_cancelled"));
    assert_eq!(details.successful_queries, 0);
    assert_eq!(details.total_results, 0);
}

#[test]
fn web_search_tool_result_accepts_cancelled_without_query_fields() {
    // Real-world case: a stale-curation cancellation has only error,
    // cancelled, and cancelReason in details; queryCount and related
    // fields are absent.
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "web_search",
        vec![json!({"type": "text", "text": "Search curation cancelled (stale)."})],
        false,
        Some(json!({
            "error": "Search curation cancelled (stale).",
            "cancelled": true,
            "cancelReason": "stale"
        })),
    ));

    let Some(ToolResultDetails::WebSearch(details)) = tool_result.details else {
        panic!("expected WebSearch details")
    };

    assert!(details.cancelled);
    assert_eq!(
        details.error.as_deref(),
        Some("Search curation cancelled (stale).")
    );
    assert_eq!(details.cancel_reason.as_deref(), Some("stale"));
    assert_eq!(details.query_count, 0);
    assert_eq!(details.successful_queries, 0);
    assert_eq!(details.total_results, 0);
    assert!(!details.include_content);
    assert!(details.queries.is_empty());
}

#[test]
fn web_search_cancelled_without_query_fields_rejects_unknown_field() {
    assert_parse_error_contains_any(
        "web_search cancelled without query fields rejects unknown details field",
        tool_result_message_json(
            "web_search",
            vec![json!({"type": "text", "text": "Search curation cancelled (stale)."})],
            false,
            Some(json!({
                "error": "Search curation cancelled (stale).",
                "cancelled": true,
                "cancelReason": "stale",
                "unexpected": true
            })),
        ),
        &["unknown field", "unexpected"],
    );
}

#[test]
fn web_search_accepts_bare_error_without_query_fields() {
    // Real-world case: a failed web_search (e.g. "No query provided")
    // records only `{error}` in details with no `cancelled` flag and no
    // query-count fields. Pi emits isError:false for this shape, so it
    // must parse rather than surface a missing-field error.
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "web_search",
        vec![json!({"type": "text", "text": "Error: No query provided."})],
        false,
        Some(json!({
            "error": "No query provided"
        })),
    ));

    let Some(ToolResultDetails::WebSearch(details)) = tool_result.details else {
        panic!("expected WebSearch details")
    };

    assert!(!details.cancelled);
    assert_eq!(details.error.as_deref(), Some("No query provided"));
    assert_eq!(details.query_count, 0);
    assert_eq!(details.successful_queries, 0);
    assert_eq!(details.total_results, 0);
    assert!(details.queries.is_empty());
}

/// A web_search with empty `{}` details (no error, no cancelled) is not one
/// of the documented lean shapes, so it must still fail loudly on the
/// strict `WebSearchDetails` path instead of parsing as a zeroed result.
#[test]
fn web_search_empty_details_rejects_without_query_fields() {
    assert_parse_error_contains_any(
        "web_search empty details rejects without query fields",
        tool_result_message_json(
            "web_search",
            vec![json!({"type": "text", "text": "..."})],
            false,
            Some(json!({})),
        ),
        &["missing field", "queryCount"],
    );
}

/// The strict `WebSearchDetails` path still requires its full field set: a
/// payload that carries `queryCount` but omits a required sibling (here
/// `totalResults`) must error, pinning the discriminant from the other
/// direction so the `queryCount`-absence guard is not over-broadened.
#[test]
fn web_search_strict_path_requires_query_siblings() {
    assert_parse_error_contains_any(
        "web_search strict path requires query siblings",
        tool_result_message_json(
            "web_search",
            vec![json!({"type": "text", "text": "..."})],
            false,
            Some(json!({
                "queryCount": 1,
                "successfulQueries": 0
            })),
        ),
        &["missing field"],
    );
}

/// A cancelled-stale search may carry no `error` at all, only
/// `cancelled: true` plus a `cancelReason`. This pins the `cancelled`
/// disjunct of the lean guard (independent of the `error`-present arm).
#[test]
fn web_search_accepts_cancelled_only_without_query_fields_or_error() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "web_search",
        vec![json!({"type": "text", "text": "Search curation cancelled (stale)."})],
        false,
        Some(json!({"cancelled": true, "cancelReason": "stale"})),
    ));

    let Some(ToolResultDetails::WebSearch(details)) = tool_result.details else {
        panic!("expected WebSearch details")
    };
    assert!(details.cancelled);
    assert!(details.error.is_none());
    assert_eq!(details.cancel_reason.as_deref(), Some("stale"));
}

#[test]
fn grep_tool_result_accepts_both_limits() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "grep",
        vec![json!({"type": "text", "text": "too many matches"})],
        false,
        Some(json!({
            "matchLimitReached": 100,
            "linesTruncated": true
        })),
    ));

    let Some(ToolResultDetails::Grep(details)) = tool_result.details else {
        panic!("expected Grep details")
    };

    assert_eq!(details.match_limit_reached, Some(100));
    assert_eq!(details.lines_truncated, Some(true));
}

#[test]
fn grep_tool_result_accepts_truncation_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "grep",
        vec![json!({"type": "text", "text": "truncated output"})],
        false,
        Some(json!({
            "path": "README.md",
            "pattern": "cache",
            "source": "lean-ctx",
            "truncation": {
                "content": "truncated output",
                "truncated": true,
                "truncatedBy": "bytes",
                "totalLines": 4000,
                "totalBytes": 204800,
                "outputLines": 2000,
                "outputBytes": 51200,
                "lastLinePartial": false,
                "firstLineExceedsLimit": false,
                "maxLines": 2000,
                "maxBytes": 51200
            }
        })),
    ));

    let Some(ToolResultDetails::Grep(details)) = tool_result.details else {
        panic!("expected Grep details")
    };

    assert_eq!(details.path, Some(PathBuf::from("README.md")));
    assert_eq!(details.pattern.as_deref(), Some("cache"));
    assert_eq!(details.source, Some(ToolResultSource::LeanCtx));
    assert_eq!(
        details
            .truncation
            .as_ref()
            .map(|truncation| truncation.truncated_by),
        Some(TruncatedBy::Bytes)
    );
}

#[test]
fn bash_tool_result_accepts_truncation_and_full_output_path() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "bash",
        vec![json!({"type": "text", "text": "truncated output"})],
        false,
        Some(json!({
            "truncation": {
                "content": "truncated output",
                "truncated": true,
                "truncatedBy": "lines",
                "totalLines": 4000,
                "totalBytes": 204800,
                "outputLines": 2000,
                "outputBytes": 51200,
                "lastLinePartial": false,
                "firstLineExceedsLimit": false,
                "maxLines": 2000,
                "maxBytes": 51200
            },
            "fullOutputPath": "/tmp/pi-bash.log"
        })),
    ));

    let Some(ToolResultDetails::Bash(details)) = tool_result.details else {
        panic!("expected Bash details")
    };

    assert_eq!(
        details.full_output_path,
        Some(PathBuf::from("/tmp/pi-bash.log"))
    );
    assert_eq!(
        details
            .truncation
            .as_ref()
            .map(|truncation| truncation.truncated_by),
        Some(TruncatedBy::Lines)
    );
}

#[test]
fn bash_details_serialize_full_output_path_as_camel_case() {
    let value = serde_json::to_value(BashDetails {
        truncation: None,
        full_output_path: Some(PathBuf::from("/tmp/pi-bash.log")),
        compression: None,
    })
    .expect("serialize bash details");

    assert_eq!(
        value.get("fullOutputPath"),
        Some(&Value::from("/tmp/pi-bash.log"))
    );
    assert!(value.get("full_output_path").is_none());
}

#[test]
fn plannotator_submit_plan_tool_result_accepts_feedback() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "plannotator_submit_plan",
        vec![json!({"type": "text", "text": "Plan denied"})],
        false,
        Some(json!({
            "approved": false,
            "feedback": "Please split the migration into two phases"
        })),
    ));

    let Some(ToolResultDetails::PlannotatorSubmitPlan(details)) = tool_result.details else {
        panic!("expected PlannotatorSubmitPlan details")
    };

    assert!(!details.approved);
    assert_eq!(
        details.feedback.as_deref(),
        Some("Please split the migration into two phases")
    );
}

#[test]
fn compress_tool_result_accepts_superseded_block_ids() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "compress",
        vec![json!({"type": "text", "text": "Compressed 2 ranges"})],
        false,
        Some(json!({
            "blockIds": [1, 2],
            "topic": "Parser incremental fixes",
            "supersededBlockIds": [9, 10]
        })),
    ));

    let Some(ToolResultDetails::Compress(details)) = tool_result.details else {
        panic!("expected Compress details")
    };

    assert_eq!(details.block_ids, vec![1, 2]);
    assert_eq!(details.topic, "Parser incremental fixes");
    assert_eq!(details.superseded_block_ids, vec![9, 10]);
}

#[test]
fn edit_tool_result_accepts_missing_first_changed_line() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "edit",
        vec![json!({"type": "text", "text": "ok"})],
        false,
        Some(json!({
            "diff": "--- a\n+++ b\n"
        })),
    ));

    let Some(ToolResultDetails::Edit(details)) = tool_result.details else {
        panic!("expected Edit details")
    };

    assert_eq!(details.first_changed_line, None);
}

#[test]
fn tool_result_with_edit_details() {
    match parse_tool_result_message(tool_result_message_json(
        "edit",
        vec![json!({"type": "text", "text": "ok"})],
        false,
        Some(json!({
            "diff": "--- a\n+++ b\n",
            "firstChangedLine": 3,
        })),
    )) {
        ToolResultMessage {
            tool_name,
            is_error,
            details:
                Some(ToolResultDetails::Edit(EditDetails {
                    first_changed_line, ..
                })),
            ..
        } => {
            assert_eq!(tool_name, "edit");
            assert!(!is_error);
            assert_eq!(first_changed_line, Some(3));
        }
        other => panic!("expected Edit details, got {other:?}"),
    }
}

#[test]
fn tool_result_preserves_nested_calls() {
    let nested = json!({"calls": [
        {"id": "call_1/1", "name": "read", "status": "ok", "arguments": {"path": "src/lib.rs"}, "durationMs": 12},
        {"id": "call_1/2", "name": "bash", "status": "error", "argumentsBytes": 2048, "error": "Failed"},
        {"id": "call_1/3", "name": "ls", "status": "error", "arguments": "crates", "durationMs": 2, "error": "Validation failed"},
        {"id": "call_1/4", "name": "read", "status": "unfinished"}
    ], "complete": false});
    let mut value = tool_result_message_json("codemode", vec![], false, None);
    value["message"]["nestedCalls"] = nested.clone();
    let tool = parse_tool_result_message(value);
    assert_eq!(
        serde_json::to_value(tool.nested_calls.unwrap()).unwrap(),
        nested
    );
}

#[test]
fn nested_call_rejects_conflicting_arguments() {
    let mut value = tool_result_message_json("codemode", vec![], false, None);
    value["message"]["nestedCalls"] = json!({"calls": [{
        "id": "call_1/1", "name": "read", "status": "ok", "arguments": {}, "argumentsBytes": 42
    }], "complete": false});
    assert_parse_error_contains_all(
        "nested call arguments",
        value,
        &["both arguments and argumentsBytes"],
    );
}

#[test]
fn codemode_nonempty_details_require_calls() {
    assert_parse_error_contains_all(
        "codemode required calls",
        tool_result_message_json(
            "codemode",
            vec![],
            false,
            Some(json!({"fullOutputPath": "/tmp/x"})),
        ),
        &["missing field", "calls"],
    );
}

#[test]
fn codemode_tool_result_accepts_empty_details() {
    assert!(matches!(
        tool_result_with_details("codemode", json!({})).details,
        Some(ToolResultDetails::Empty(_))
    ));
}

#[test]
fn codemode_details_preserve_extension_call_breadcrumbs() {
    let details = json!({"calls": [{
        "id": "call_1/1", "name": "read", "args": "{\"path\":\"src/lib.rs\"}",
        "status": "ok", "durationMs": 123.789
    }], "fullOutputPath": "/tmp/pi-codemode.txt"});
    let tool = tool_result_with_details("codemode", details.clone());
    let Some(ToolResultDetails::Codemode(parsed)) = tool.details else {
        panic!("expected Codemode")
    };
    assert_eq!(parsed.calls[0].0, details["calls"][0]);
    assert_eq!(
        parsed.full_output_path,
        Some(PathBuf::from("/tmp/pi-codemode.txt"))
    );
}

#[test]
fn tool_result_without_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "bash",
        vec![json!({"type": "text", "text": "hi"})],
        false,
        None,
    ));

    assert!(tool_result.details.is_none());
}

#[test]
fn tool_result_message_accepts_image_content() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "read",
        vec![json!({
            "type": "image",
            "data": "base64-image-data",
            "mimeType": "image/png",
        })],
        false,
        None,
    ));

    assert_eq!(tool_result.content.len(), 1);
    assert!(matches!(
        &tool_result.content[0],
        ToolResultContentItem::Image { data, mime_type }
            if data == "base64-image-data" && mime_type == "image/png"
    ));
}

#[test]
fn tool_result_message_accepts_mixed_text_and_image_content() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "screenshot",
        vec![
            json!({"type": "text", "text": "captured screenshot"}),
            json!({
                "type": "image",
                "data": "base64-image-data",
                "mimeType": "image/png",
            }),
        ],
        false,
        None,
    ));

    assert_eq!(tool_result.content.len(), 2);
    assert!(matches!(
        &tool_result.content[0],
        ToolResultContentItem::Text { text } if text == "captured screenshot"
    ));
    assert!(matches!(
        &tool_result.content[1],
        ToolResultContentItem::Image { mime_type, .. } if mime_type == "image/png"
    ));
}

#[test]
fn tool_result_image_content_rejects_unknown_fields() {
    assert_parse_error_contains_any(
        "tool result image content rejects unknown fields",
        tool_result_message_json(
            "screenshot",
            vec![json!({
                "type": "image",
                "data": "base64-image-data",
                "mimeType": "image/png",
                "extra": true,
            })],
            false,
            None,
        ),
        &["extra"],
    );
}

#[test]
fn custom_dcp_state() {
    match parse_custom_payload(
        "dcp-state",
        json!({
            "compressionBlocks": [{
                "id": 1,
                "topic": "Test topic",
                "summary": "Test summary",
                "startTimestamp": 1777084923000.5,
                "endTimestamp": 1777084924000_i64,
                "anchorTimestamp": 1777084924000.5,
                "active": true,
                "summaryTokenEstimate": 100,
                "createdAt": 1777084924500_i64,
                "tokensSavedEstimate": 4096,
                "savingsApplied": true,
                "supersededByBlockId": 2,
                "supersededAt": 1777084925000_i64,
                "supersedesBlockIds": [7, 8]
            }],
            "nextBlockId": 2,
            "prunedToolIds": ["call_1"],
            "tokensSaved": 1000,
            "totalPruneCount": 3,
            "manualMode": false,
        }),
    ) {
        CustomPayload::DcpState(state) => {
            assert_eq!(state.next_block_id, 2);
            assert_eq!(state.pruned_tool_ids, vec!["call_1"]);
            assert_eq!(state.tokens_saved, 1000);
            assert_eq!(state.total_prune_count, 3);
            assert!(!state.manual_mode);
            assert_eq!(state.compression_blocks.len(), 1);
            assert_eq!(state.compression_blocks[0].id, 1);
            assert_eq!(
                state.compression_blocks[0].tokens_saved_estimate,
                Some(4096)
            );
            assert_eq!(state.compression_blocks[0].topic, "Test topic");
            assert_eq!(state.compression_blocks[0].summary, "Test summary");
            assert_eq!(state.compression_blocks[0].savings_applied, Some(true));
            assert_eq!(state.compression_blocks[0].superseded_by_block_id, Some(2));
            assert_eq!(
                state.compression_blocks[0].superseded_at,
                Some(1777084925000)
            );
            assert_eq!(state.compression_blocks[0].supersedes_block_ids, vec![7, 8]);
            assert_eq!(
                state.compression_blocks[0].start_timestamp.to_string(),
                "1777084923000.5"
            );

            let serialized = serde_json::to_value(&state.compression_blocks[0])
                .expect("serialize compression block");
            assert_eq!(serialized.get("savingsApplied"), Some(&Value::from(true)));
            assert_eq!(serialized.get("supersededByBlockId"), Some(&Value::from(2)));
            assert_eq!(
                serialized.get("supersededAt"),
                Some(&Value::from(1777084925000_i64))
            );
            assert_eq!(serialized.get("supersedesBlockIds"), Some(&json!([7, 8])));
            assert!(serialized.get("savings_applied").is_none());
            assert!(serialized.get("superseded_by_block_id").is_none());
            assert!(serialized.get("superseded_at").is_none());
            assert!(serialized.get("supersedes_block_ids").is_none());
            assert_eq!(
                state.compression_blocks[0].end_timestamp.to_string(),
                "1777084924000"
            );
            assert_eq!(
                state.compression_blocks[0].anchor_timestamp.to_string(),
                "1777084924000.5"
            );
            assert!(state.compression_blocks[0].active);
            assert_eq!(state.compression_blocks[0].summary_token_estimate, 100);
            assert_eq!(state.compression_blocks[0].created_at, 1777084924500);
        }
        other => panic!("expected DcpState, got {other:?}"),
    }
}

#[test]
fn custom_intercom_sent() {
    match parse_custom_payload(
        "intercom_sent",
        json!({
            "to": "subagent-chat-019dfe82",
            "message": {
                "text": "Blocked on output requirement",
                "reason": "need_decision"
            },
            "messageId": "722b737e-1077-4be3-9d4e-9615d74a236d",
            "timestamp": 1778091848539_i64,
            "subagent": {
                "runId": "c14f72b8",
                "agent": "documentation-reviewer",
                "index": "2"
            }
        }),
    ) {
        CustomPayload::IntercomSent(details) => {
            assert_eq!(details.to, "subagent-chat-019dfe82");
            assert_eq!(details.message_id, "722b737e-1077-4be3-9d4e-9615d74a236d");
            assert_eq!(details.timestamp, 1778091848539);
            assert_eq!(
                details.message.0,
                json!({
                    "text": "Blocked on output requirement",
                    "reason": "need_decision"
                })
            );
            assert_eq!(
                details.subagent.as_ref().expect("expected subagent").0,
                json!({
                    "runId": "c14f72b8",
                    "agent": "documentation-reviewer",
                    "index": "2"
                })
            );
        }
        other => panic!("expected IntercomSent, got {other:?}"),
    }
}

#[test]
fn custom_plannotator() {
    match parse_custom_payload(
        "plannotator",
        json!({
            "phase": "planning",
            "planFilePath": "/tmp/PLAN.md",
            "lastSubmittedPath": "/tmp/submitted.md",
            "savedState": "draft",
            "phaseAddedTools": ["read", "subagent"]
        }),
    ) {
        CustomPayload::Plannotator(details) => {
            assert_eq!(details.phase, PlannotatorPhase::Planning);
            assert_eq!(details.plan_file_path, Some(PathBuf::from("/tmp/PLAN.md")));
            assert_eq!(
                details.last_submitted_path,
                Some(PathBuf::from("/tmp/submitted.md"))
            );
            assert_eq!(
                details.saved_state,
                Some(PlannotatorSavedState::Legacy("draft".to_string()))
            );
            assert_eq!(
                details.phase_added_tools,
                vec!["read".to_string(), "subagent".to_string()]
            );
        }
        other => panic!("expected Plannotator, got {other:?}"),
    }
}

#[test]
fn custom_plannotator_defaults_phase_added_tools_when_omitted() {
    match parse_custom_payload("plannotator", json!({"phase": "idle"})) {
        CustomPayload::Plannotator(details) => {
            assert!(details.phase_added_tools.is_empty());
            assert!(!details.framing_delivered);
            assert!(!details.idle_notice_pending);
        }
        other => panic!("expected Plannotator, got {other:?}"),
    }
}

#[test]
fn custom_web_search_results() {
    match parse_custom_payload(
        "web-search-results",
        json!({
            "id": "search_1",
            "timestamp": MESSAGE_TIMESTAMP,
            "type": "search",
            "queries": [{
                "query": "rust serde deny_unknown_fields",
                "answer": "Use strict structs.",
                "results": [{
                    "title": "Serde docs",
                    "url": "https://serde.rs",
                    "snippet": "deny_unknown_fields"
                }],
                "provider": "exa",
                "providers": ["exa"]
            }]
        }),
    ) {
        CustomPayload::WebSearchResults(results) => {
            let WebSearchResultsPayload::Search(search) = &results.payload else {
                panic!("expected Search payload, got {:?}", results.payload);
            };
            assert_eq!(search.queries.len(), 1);
            assert_eq!(search.queries[0].provider.as_deref(), Some("exa"));
            assert_eq!(search.queries[0].providers, vec!["exa".to_string()]);
        }
        other => panic!("expected WebSearchResults, got {other:?}"),
    }
}

#[test]
fn custom_web_search_results_fetch() {
    match parse_custom_payload(
        "web-search-results",
        json!({
            "id": "fetch_1",
            "timestamp": MESSAGE_TIMESTAMP,
            "type": "fetch",
            "urls": [{
                "url": "https://example.com",
                "title": "Example",
                "content": "# Example",
                "error": null
            }]
        }),
    ) {
        CustomPayload::WebSearchResults(results) => {
            let WebSearchResultsPayload::Fetch(fetch) = &results.payload else {
                panic!("expected Fetch payload, got {:?}", results.payload);
            };
            let urls = fetch.urls.as_ref().expect("expected legacy urls");
            assert_eq!(urls.len(), 1);
            assert_eq!(urls[0].url, "https://example.com");
            assert_eq!(urls[0].error, None);
        }
        other => panic!("expected WebSearchResults, got {other:?}"),
    }
}

#[test]
fn custom_web_search_results_fetch_url_metadata() {
    match parse_custom_payload(
        "web-search-results",
        json!({
            "id": "muswx43ctksmun",
            "timestamp": MESSAGE_TIMESTAMP,
            "type": "fetch",
            "urlMetadata": [{
                "url": "https://example.com/CHANGELOG.md",
                "title": "CHANGELOG.md",
                "error": null,
                "contentLength": 14,
                "mimeType": "text/plain",
                "status": 404
            }],
            "fetchCache": {
                "version": 1,
                "key": "muswx43ctksmun.json",
                "storedAt": 1791063425787i64
            }
        }),
    ) {
        CustomPayload::WebSearchResults(results) => {
            let WebSearchResultsPayload::Fetch(fetch) = &results.payload else {
                panic!("expected Fetch payload, got {:?}", results.payload);
            };
            assert_eq!(fetch.urls, None);
            let metadata = fetch.url_metadata.as_ref().expect("expected urlMetadata");
            assert_eq!(metadata.len(), 1);
            let metadata = &metadata[0];
            assert_eq!(metadata.error, None);
            assert_eq!(metadata.content_length, Some(14));
            assert_eq!(metadata.mime_type.as_deref(), Some("text/plain"));
            assert_eq!(metadata.status, Some(404));
            let cache = fetch.fetch_cache.as_ref().expect("expected fetchCache");
            assert_eq!(cache.version, 1);
            assert_eq!(cache.key, "muswx43ctksmun.json");
            assert_eq!(cache.stored_at, 1791063425787);
        }
        other => panic!("expected WebSearchResults, got {other:?}"),
    }
}

#[test]
fn web_search_results_fetch_validates_its_own_shape() {
    let err = serde_json::from_value::<WebSearchResultsFetch>(json!({
        "fetchCache": {"version": 1, "key": "fetch.json", "storedAt": 1}
    }))
    .expect_err("fetchCache alone is not a fetch result list")
    .to_string();
    assert!(
        err.contains("must contain `urls` or `urlMetadata`"),
        "{err}"
    );

    let empty_urls = serde_json::from_value::<WebSearchResultsFetch>(json!({"urls": []}))
        .expect("an explicitly empty result list is valid");
    assert_eq!(empty_urls.urls, Some(Vec::new()));
}

#[test]
fn web_search_results_data_serializes_and_roundtrips() {
    for data in [
        WebSearchResultsData {
            id: "search_1".to_string(),
            timestamp: MESSAGE_TIMESTAMP,
            payload: WebSearchResultsPayload::Search(WebSearchResultsSearch {
                queries: vec![WebSearchQueryResult {
                    query: "rust serde".to_string(),
                    answer: "Use deny_unknown_fields.".to_string(),
                    results: vec![WebSearchResult {
                        title: "Serde docs".to_string(),
                        url: "https://serde.rs".to_string(),
                        snippet: "Strict parsing".to_string(),
                    }],
                    error: None,
                    provider: Some("exa".to_string()),
                    providers: Vec::new(),
                }],
            }),
        },
        WebSearchResultsData {
            id: "fetch_1".to_string(),
            timestamp: MESSAGE_TIMESTAMP,
            payload: WebSearchResultsPayload::Fetch(WebSearchResultsFetch {
                urls: Some(vec![WebFetchResult {
                    url: "https://example.com".to_string(),
                    title: "Example".to_string(),
                    content: "Body".to_string(),
                    error: None,
                }]),
                url_metadata: None,
                fetch_cache: None,
            }),
        },
        WebSearchResultsData {
            id: "fetch_2".to_string(),
            timestamp: MESSAGE_TIMESTAMP,
            payload: WebSearchResultsPayload::Fetch(WebSearchResultsFetch {
                urls: None,
                url_metadata: Some(vec![WebUrlMetadata {
                    url: "https://example.com/CHANGELOG.md".to_string(),
                    title: "CHANGELOG.md".to_string(),
                    error: None,
                    content_length: Some(14),
                    mime_type: Some("text/plain".to_string()),
                    status: Some(404),
                }]),
                fetch_cache: Some(WebFetchCache {
                    version: 1,
                    key: "fetch_2.json".to_string(),
                    stored_at: 1791063425787,
                }),
            }),
        },
    ] {
        let value = serde_json::to_value(&data).expect("expected serialization");
        assert!(value.get("type").is_some());
        assert!(value.get("id").is_some());
        assert!(value.get("timestamp").is_some());
        let roundtrip: WebSearchResultsData =
            serde_json::from_value(value.clone()).expect("expected roundtrip parse");
        assert_eq!(roundtrip, data);
        assert!(value.get("payload").is_none());
    }
}

#[test]
fn custom_web_search_results_fetch_rejects_missing_error_key() {
    let err = parse_err(custom_json(
        "web-search-results",
        json!({
            "id": "fetch_1",
            "timestamp": MESSAGE_TIMESTAMP,
            "type": "fetch",
            "urls": [{
                "url": "https://example.com",
                "title": "Example",
                "content": "# Example"
            }]
        }),
    ))
    .to_string();

    assert!(
        err.contains("missing field") && err.contains("error"),
        "expected parse error to mention missing error field, got: {err}"
    );
}

#[test]
fn custom_web_search_results_rejects_unknown_outer_field() {
    let err = parse_err(custom_json(
        "web-search-results",
        json!({
            "id": "search_1",
            "timestamp": MESSAGE_TIMESTAMP,
            "type": "search",
            "queries": [],
            "unexpected": true
        }),
    ))
    .to_string();

    assert!(
        err.contains("unknown field") || err.contains("unexpected"),
        "expected parse error to mention unexpected outer field, got: {err}"
    );
}

#[test]
fn custom_web_search_results_rejects_missing_or_unknown_type() {
    for (name, data, expected) in [
        (
            "missing type",
            json!({
                "id": "search_1",
                "timestamp": MESSAGE_TIMESTAMP,
                "queries": []
            }),
            vec!["missing field", "type"],
        ),
        (
            "unknown type",
            json!({
                "id": "search_1",
                "timestamp": MESSAGE_TIMESTAMP,
                "type": "stream",
                "queries": []
            }),
            vec!["unknown variant", "stream"],
        ),
    ] {
        assert_parse_error_contains_all(
            name,
            custom_json("web-search-results", data),
            expected.as_slice(),
        );
    }
}

#[test]
fn custom_web_search_results_rejects_wrong_variant_keys_or_missing_payload() {
    for (name, data, expected) in [
        (
            "search with urls",
            json!({
                "id": "search_1",
                "timestamp": MESSAGE_TIMESTAMP,
                "type": "search",
                "urls": []
            }),
            vec!["unknown field", "urls"],
        ),
        (
            "fetch with queries",
            json!({
                "id": "fetch_1",
                "timestamp": MESSAGE_TIMESTAMP,
                "type": "fetch",
                "queries": []
            }),
            vec!["unknown field", "queries"],
        ),
        (
            "search missing queries",
            json!({
                "id": "search_1",
                "timestamp": MESSAGE_TIMESTAMP,
                "type": "search"
            }),
            vec!["missing field", "queries"],
        ),
        (
            "fetch missing urls",
            json!({
                "id": "fetch_1",
                "timestamp": MESSAGE_TIMESTAMP,
                "type": "fetch"
            }),
            vec!["must contain `urls` or `urlMetadata`"],
        ),
    ] {
        assert_parse_error_contains_all(
            name,
            custom_json("web-search-results", data),
            expected.as_slice(),
        );
    }
}

#[test]
fn custom_web_search_results_rejects_unknown_nested_search_field() {
    assert_parse_error_contains_all(
        "unknown WebSearchQueryResult field",
        custom_json(
            "web-search-results",
            json!({
                "id": "search_1",
                "timestamp": MESSAGE_TIMESTAMP,
                "type": "search",
                "queries": [{
                    "query": "rust serde deny_unknown_fields",
                    "answer": "Use strict structs.",
                    "results": [{
                        "title": "Serde docs",
                        "url": "https://serde.rs",
                        "snippet": "deny_unknown_fields"
                    }],
                    "provider": "exa",
                    "unexpected": true
                }]
            }),
        ),
        &["unknown field", "unexpected"],
    );
}

#[test]
fn custom_web_search_results_rejects_unknown_nested_fetch_field() {
    assert_parse_error_contains_all(
        "unknown WebFetchResult field",
        custom_json(
            "web-search-results",
            json!({
                "id": "fetch_1",
                "timestamp": MESSAGE_TIMESTAMP,
                "type": "fetch",
                "urls": [{
                    "url": "https://example.com",
                    "title": "Example",
                    "content": "# Example",
                    "error": null,
                    "unexpected": true
                }]
            }),
        ),
        &["unknown field", "unexpected"],
    );
}

#[test]
fn custom_plannotator_execute() {
    match parse_custom_payload(
        "plannotator-execute",
        json!({
            "lastSubmittedPath": "/tmp/PLAN.md"
        }),
    ) {
        CustomPayload::PlannotatorExecute(details) => {
            assert_eq!(
                details.last_submitted_path,
                Some(PathBuf::from("/tmp/PLAN.md"))
            );
            assert_eq!(details.plan_file_path, None);
        }
        other => panic!("expected PlannotatorExecute, got {other:?}"),
    }
}

#[test]
fn custom_codemode_store_preserves_script_defined_values() {
    let CustomPayload::CodemodeStore(store) = parse_custom_payload(
        "codemode-store",
        json!({
            "set": {"files": ["src/lib.rs"], "count": 3, "nested": {"ready": true}, "empty": null},
            "delete": ["old-key"]
        }),
    ) else {
        panic!("expected CodemodeStore")
    };
    assert_eq!(store.set["files"].0, json!(["src/lib.rs"]));
    assert_eq!(store.delete, ["old-key"]);
}

#[test]
fn custom_om_observer_catch_up_job() {
    let CustomPayload::OmObserverCatchUpJob(job) = parse_custom_payload(
        "om.observer.catch-up.job",
        json!({
            "version": 1, "compactionId": "c1", "fromId": "e1", "throughId": "e2"
        }),
    ) else {
        panic!("expected catch-up job")
    };
    assert_eq!(job.from_id, "e1");
}

#[test]
fn custom_om_observer_catch_up_progress() {
    for extra in [json!({"nextSourceId": "e3"}), json!({"complete": true})] {
        let mut data = json!({"version": 1, "compactionId": "c1"});
        data.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let CustomPayload::OmObserverCatchUpProgress(progress) =
            parse_custom_payload("om.observer.catch-up.progress", data.clone())
        else {
            panic!("expected catch-up progress")
        };
        assert_eq!(serde_json::to_value(progress).unwrap(), data);
    }
    for data in [
        json!({"version": 1, "compactionId": "c1"}),
        json!({"version": 1, "compactionId": "c1", "complete": true, "nextSourceId": "e3"}),
        json!({"version": 1, "compactionId": "c1", "complete": false}),
    ] {
        parse_err(custom_json("om.observer.catch-up.progress", data));
    }
}

#[test]
fn custom_om_observations_recorded() {
    match parse_custom_payload(
        "om.observations.recorded",
        json!({
            "observations": [{
                "id": "obs-1",
                "content": "Observation content",
                "timestamp": "2026-07-25 12:57",
                "relevance": "high",
                "sourceEntryIds": ["e1", "e2"],
                "tokenCount": 54
            }],
            "coversUpToId": "entry-99"
        }),
    ) {
        CustomPayload::OmObservationsRecorded(data) => {
            assert_eq!(data.covers_up_to_id, "entry-99");
            assert_eq!(data.covers_from_id, None);
            assert_eq!(data.observations.len(), 1);
            let obs = &data.observations[0];
            assert_eq!(obs.id, "obs-1");
            assert_eq!(obs.content, "Observation content");
            assert_eq!(obs.timestamp, "2026-07-25 12:57");
            assert_eq!(obs.relevance, "high");
            assert_eq!(obs.source_entry_ids, vec!["e1", "e2"]);
            assert_eq!(obs.token_count, 54);
            assert_eq!(obs.supersedes, None);
        }
        other => panic!("expected OmObservationsRecorded, got {other:?}"),
    }
}

#[test]
fn custom_om_observation_ranges() {
    for (kind, data) in [
        (
            "om.observations.recorded",
            json!({"observations": [], "coversFromId": "e1", "coversUpToId": "e2"}),
        ),
        (
            "om.observations.coverage",
            json!({"coversFromId": "e1", "coversUpToId": "e2"}),
        ),
    ] {
        let payload = parse_custom_payload(kind, data.clone());
        match &payload {
            CustomPayload::OmObservationsRecorded(recorded) => {
                assert_eq!(recorded.covers_from_id.as_deref(), Some("e1"));
                assert_eq!(recorded.covers_up_to_id, "e2");
            }
            CustomPayload::OmObservationsCoverage(coverage) => {
                assert_eq!(coverage.covers_from_id, "e1");
                assert_eq!(coverage.covers_up_to_id, "e2");
            }
            other => panic!("expected observation range, got {other:?}"),
        }
        assert_eq!(serde_json::to_value(payload).unwrap()["data"], data);
        let mut unknown = data;
        unknown["unexpected"] = json!(true);
        parse_err(custom_json(kind, unknown));
    }
    for data in [json!({"coversUpToId": "e2"}), json!({"coversFromId": "e1"})] {
        parse_err(custom_json("om.observations.coverage", data));
    }
}

#[test]
fn custom_om_reflections_recorded() {
    match parse_custom_payload(
        "om.reflections.recorded",
        json!({
            "reflections": [{
                "id": "ref-1",
                "content": "Reflection content",
                "supportingObservationIds": ["obs-1"],
                "tokenCount": 57
            }],
            "coversUpToId": "entry-99"
        }),
    ) {
        CustomPayload::OmReflectionsRecorded(data) => {
            assert_eq!(data.covers_up_to_id, "entry-99");
            assert_eq!(data.reflections.len(), 1);
            let refl = &data.reflections[0];
            assert_eq!(refl.id, "ref-1");
            assert_eq!(refl.content, "Reflection content");
            assert_eq!(refl.supporting_observation_ids, vec!["obs-1"]);
            assert_eq!(refl.token_count, 57);
            assert_eq!(refl.timestamp, None);
            assert_eq!(refl.supersedes, None);
        }
        other => panic!("expected OmReflectionsRecorded, got {other:?}"),
    }
}

#[test]
fn custom_om_entry_metadata() {
    for (kind, data) in [
        (
            "om.observations.recorded",
            json!({
                "observations": [{
                    "id": "obs-2", "content": "Updated observation",
                    "timestamp": "2026-10-19 04:06", "relevance": "medium",
                    "sourceEntryIds": ["e1"], "tokenCount": 10,
                    "supersedes": ["obs-1"]
                }],
                "coversUpToId": "e2"
            }),
        ),
        (
            "om.reflections.recorded",
            json!({
                "reflections": [{
                    "id": "ref-1", "content": "Reflection",
                    "supportingObservationIds": ["obs-2"], "tokenCount": 5,
                    "timestamp": "2026-10-19 04:32", "supersedes": ["ref-0"]
                }],
                "coversUpToId": "e2"
            }),
        ),
    ] {
        let payload = parse_custom_payload(kind, data.clone());
        assert_eq!(serde_json::to_value(payload).unwrap()["data"], data);
    }
}

#[test]
fn custom_om_observations_dropped() {
    match parse_custom_payload(
        "om.observations.dropped",
        json!({
            "observationIds": ["obs-1", "obs-2"],
            "coversUpToId": "entry-42"
        }),
    ) {
        CustomPayload::OmObservationsDropped(data) => {
            assert_eq!(data.covers_up_to_id, "entry-42");
            assert_eq!(data.observation_ids, vec!["obs-1", "obs-2"]);
        }
        other => panic!("expected OmObservationsDropped, got {other:?}"),
    }
}

#[test]
fn custom_om_reflections_dropped() {
    match parse_custom_payload(
        "om.reflections.dropped",
        json!({
            "reflectionIds": ["ref-1"],
            "coversUpToId": "entry-7"
        }),
    ) {
        CustomPayload::OmReflectionsDropped(data) => {
            assert_eq!(data.covers_up_to_id, "entry-7");
            assert_eq!(data.reflection_ids, vec!["ref-1"]);
        }
        other => panic!("expected OmReflectionsDropped, got {other:?}"),
    }
}

#[test]
fn om_observations_dropped_rejects_reflection_ids() {
    assert_parse_error_contains_any(
        "om.observations.dropped rejects reflectionIds",
        custom_json(
            "om.observations.dropped",
            json!({
                "observationIds": ["obs-1"],
                "reflectionIds": ["ref-1"],
                "coversUpToId": "entry-7"
            }),
        ),
        &["unknown field", "reflectionIds"],
    );
}

#[test]
fn om_observations_dropped_rejects_missing_observation_ids() {
    assert_parse_error_contains_any(
        "om.observations.dropped rejects missing observationIds",
        custom_json(
            "om.observations.dropped",
            json!({
                "coversUpToId": "entry-7"
            }),
        ),
        &["missing field", "observationIds"],
    );
}

#[test]
fn om_reflections_dropped_rejects_observation_ids() {
    assert_parse_error_contains_any(
        "om.reflections.dropped rejects observationIds",
        custom_json(
            "om.reflections.dropped",
            json!({
                "reflectionIds": ["ref-1"],
                "observationIds": ["obs-1"],
                "coversUpToId": "entry-7"
            }),
        ),
        &["unknown field", "observationIds"],
    );
}

#[test]
fn om_reflections_dropped_rejects_missing_reflection_ids() {
    assert_parse_error_contains_any(
        "om.reflections.dropped rejects missing reflectionIds",
        custom_json(
            "om.reflections.dropped",
            json!({
                "coversUpToId": "entry-7"
            }),
        ),
        &["missing field", "reflectionIds"],
    );
}

#[test]
fn custom_message_dcp_compress_trigger() {
    assert!(matches!(
        parse_custom_message_payload(
            "Compress the oldest closed section.",
            "dcp-compress-trigger",
            None,
        ),
        CustomMessagePayload::DcpCompressTrigger
    ));
}

#[test]
fn custom_message_dcp_compress_trigger_rejects_details() {
    assert_parse_error_contains_any(
        "dcp-compress-trigger rejects details",
        custom_message_json(
            "Compress the oldest closed section.",
            "dcp-compress-trigger",
            Some(json!({"unexpected": true})),
        ),
        &[
            "unknown variant",
            "did not match any variant",
            "dcp-compress-trigger",
        ],
    );
}

#[test]
fn custom_message_pi_loaded_tools() {
    match parse_custom_message_payload(
        "Loaded tools",
        "pi-loaded-tools",
        Some(json!({
            "tools": [loaded_tool_json("read")],
        })),
    ) {
        CustomMessagePayload::PiLoadedTools(details) => {
            assert_eq!(details.tools.len(), 1);
            assert_eq!(details.tools[0].name, "read");
            assert_eq!(details.tools[0].origin, ToolOrigin::TopLevel);
        }
        other => panic!("expected PiLoadedTools, got {other:?}"),
    }
}

#[test]
fn custom_message_plannotator_complete_without_details() {
    assert!(matches!(
        parse_custom_message_payload("Plan complete", "plannotator-complete", None),
        CustomMessagePayload::PlannotatorComplete
    ));
}

#[test]
fn custom_message_rpiv_todo_continuation_without_details() {
    assert!(matches!(
        parse_custom_message_payload(
            "[Automated rpiv-todo reminder] Unfinished todos remain.",
            "rpiv-todo-continuation",
            None
        ),
        CustomMessagePayload::RpivTodoContinuation
    ));
}

#[test]
fn custom_message_plannotator_complete_rejects_details() {
    assert_parse_error_contains_any(
        "plannotator-complete rejects details",
        custom_message_json(
            "Plan complete",
            "plannotator-complete",
            Some(json!({"unexpected": true})),
        ),
        &[
            "unknown variant",
            "did not match any variant",
            "plannotator-complete",
        ],
    );
}

#[test]
fn rejects_unknown_session_field() {
    let mut bad_session = session_json("/tmp");
    bad_session
        .as_object_mut()
        .unwrap()
        .insert("bogus".to_string(), json!("value"));

    assert_parse_error_contains_any("rejects unknown session field", bad_session, &["bogus"]);
}

#[test]
fn accepts_unknown_loaded_tool_name() {
    let unknown_loaded_tool = loaded_tool_json("mystery_tool");

    match parse_custom_message_payload(
        "loaded",
        "pi-loaded-tools",
        Some(json!({
            "tools": [unknown_loaded_tool],
        })),
    ) {
        CustomMessagePayload::PiLoadedTools(details) => {
            assert_eq!(details.tools.len(), 1);
            assert_eq!(details.tools[0].name, "mystery_tool");
        }
        other => panic!("expected PiLoadedTools, got {other:?}"),
    }
}

#[test]
fn parse_file_smoke_parses_multiple_line_types() {
    let tmp = std::env::temp_dir().join(format!("pi_logs_smoke_{}.jsonl", uuid::Uuid::new_v4()));
    std::fs::write(
        &tmp,
        format!(
            "{}\n{}\n{}\n{}\n",
            session_json("/tmp"),
            model_change_json(Some("session"), "anthropic", "claude-sonnet-4-5"),
            branch_summary_json(false),
            user_message_json("hello")
        ),
    )
    .unwrap();

    let parsed = parse_file(&tmp).expect("expected parse success");
    let _ = std::fs::remove_file(&tmp);

    assert_eq!(parsed.len(), 4);
    assert!(matches!(parsed[0], PiLogLine::Session(_)));
    assert!(matches!(parsed[1], PiLogLine::ModelChange(_)));
    assert!(matches!(parsed[2], PiLogLine::BranchSummary(_)));
    assert!(matches!(parsed[3], PiLogLine::Message(_)));
}

#[test]
fn parse_file_ignores_blank_and_whitespace_only_lines() {
    let tmp = std::env::temp_dir().join(format!("pi_logs_blank_{}.jsonl", uuid::Uuid::new_v4()));
    std::fs::write(
        &tmp,
        format!(
            "{}\n\n   \n\t\n{}\n",
            session_json("/tmp"),
            session_json("/tmp/project")
        ),
    )
    .unwrap();

    let parsed = parse_file(&tmp).expect("expected parse success");
    let _ = std::fs::remove_file(&tmp);

    assert_eq!(parsed.len(), 2);
}

#[test]
fn parse_file_accepts_empty_file() {
    let tmp = std::env::temp_dir().join(format!("pi_logs_empty_{}.jsonl", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, "").unwrap();

    let parsed = parse_file(&tmp).expect("expected parse success");
    let _ = std::fs::remove_file(&tmp);

    assert!(parsed.is_empty());
}

#[test]
fn parse_file_reports_missing_file() {
    let tmp = std::env::temp_dir().join(format!("pi_logs_missing_{}.jsonl", uuid::Uuid::new_v4()));

    let err = parse_file(&tmp).expect_err("expected missing file failure");
    match err {
        ParseError::Open { path, .. } => assert_eq!(path, tmp),
        other => panic!("expected Open, got {other:?}"),
    }
}

#[test]
fn tool_call_partial_json_preserved() {
    let content = parse_first_assistant_content(
        json!({
            "type": "toolCall",
            "id": "call_1",
            "name": "bash",
            "arguments": {"command": "ls"},
            "partialJson": "{\"command\": \"ls\"",
        }),
        AssistantFixture::new(
            "anthropic-messages",
            "anthropic",
            "claude-sonnet-4-5",
            "toolUse",
        ),
    );
    let AssistantContentItem::ToolCall(tool_call) = content else {
        panic!("expected ToolCall")
    };
    assert_eq!(
        tool_call.partial_json.as_deref(),
        Some("{\"command\": \"ls\"")
    );
}

#[test]
fn tool_call_arguments_error_preserved() {
    // pi records malformed model-emitted arguments as `{}` plus a report whose
    // tail is the raw arguments text, so the value is multi-line.
    let content = parse_first_assistant_content(
        json!({
            "type": "toolCall",
            "id": "call_1",
            "name": "bash",
            "arguments": {},
            "argumentsError": "Unterminated string in JSON at position 18\n\nReceived arguments:\n{\"command\": \"ls",
        }),
        AssistantFixture::new(
            "anthropic-messages",
            "anthropic",
            "claude-sonnet-4-5",
            "toolUse",
        ),
    );
    let AssistantContentItem::ToolCall(tool_call) = content else {
        panic!("expected ToolCall")
    };
    assert_eq!(
        tool_call.arguments_error.as_deref(),
        Some(
            "Unterminated string in JSON at position 18\n\nReceived arguments:\n{\"command\": \"ls"
        )
    );
}

#[test]
fn parse_file_rewrites_lone_surrogate_escapes() {
    // `parse_file` must apply the same surrogate retry as `parse_line`, not
    // just the plain serde path; the sanitization content itself is pinned
    // by the `parse_line` retry tests.
    let tmp = std::env::temp_dir().join(format!("pi_logs_surr_{}.jsonl", uuid::Uuid::new_v4()));
    std::fs::write(
        &tmp,
        format!("{}\n{}\n", session_json("/tmp"), SURROGATE_LINE),
    )
    .unwrap();

    let parsed = parse_file(&tmp).expect("expected surrogate line to parse after retry");
    let _ = std::fs::remove_file(&tmp);

    assert_eq!(parsed.len(), 2);
    assert!(matches!(&parsed[1], PiLogLine::Message(_)));
}

#[test]
fn parse_file_reports_path_and_line() {
    let tmp = std::env::temp_dir().join(format!("pi_logs_test_{}.jsonl", uuid::Uuid::new_v4()));
    let good = session_json("/tmp").to_string();
    let bad = "{not-json}";
    std::fs::write(&tmp, format!("{good}\n{bad}\n")).unwrap();

    let err = parse_file(&tmp).expect_err("expected parse failure");
    let _ = std::fs::remove_file(&tmp);
    match err {
        ParseError::LineParse { line, path, .. } => {
            assert_eq!(line, 2);
            assert!(path.to_string_lossy().contains("pi_logs_test_"));
        }
        other => panic!("expected LineParse, got {other:?}"),
    }
}

#[test]
fn find_tool_result_accepts_lean_ctx_augmentation() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "find",
        vec![json!({"type": "text", "text": "matches"})],
        false,
        Some(json!({
            "path": "crates",
            "pattern": "*.rs",
            "source": "lean-ctx",
            "truncated": false,
            "compression": {"originalTokens": 1234, "compressedTokens": 456, "percentSaved": 63}
        })),
    ));
    let Some(ToolResultDetails::Find(details)) = tool_result.details else {
        panic!("expected Find details")
    };
    assert_eq!(details.path, Some(PathBuf::from("crates")));
    assert_eq!(details.pattern.as_deref(), Some("*.rs"));
    assert_eq!(details.source, Some(ToolResultSource::LeanCtx));
    assert_eq!(details.truncated, Some(false));
    let compression = details.compression.expect("expected compression");
    assert_eq!(compression.original_tokens, 1234);
    assert_eq!(compression.compressed_tokens, 456);
    assert_eq!(compression.percent_saved, 63);
}

#[test]
fn find_tool_result_accepts_legacy_result_limit() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "find",
        vec![json!({"type": "text", "text": "..."})],
        false,
        Some(json!({"resultLimitReached": 250})),
    ));
    let Some(ToolResultDetails::Find(details)) = tool_result.details else {
        panic!("expected Find details")
    };
    assert_eq!(details.result_limit_reached, Some(250));
    assert!(details.truncation.is_none());
    assert!(details.compression.is_none());
}

#[test]
fn find_tool_result_accepts_result_limit_and_truncation_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "find",
        vec![json!({"type": "text", "text": "sessions/..."})],
        false,
        Some(json!({
            "resultLimitReached": 500,
            "truncation": {
                "content": "sessions/...",
                "truncated": true,
                "truncatedBy": "bytes",
                "totalLines": 500,
                "totalBytes": 59789,
                "outputLines": 427,
                "outputBytes": 51147,
                "lastLinePartial": false,
                "firstLineExceedsLimit": false,
                "maxLines": 9007199254740991u64,
                "maxBytes": 51200
            }
        })),
    ));
    let Some(ToolResultDetails::Find(details)) = tool_result.details else {
        panic!("expected Find details")
    };
    assert_eq!(details.result_limit_reached, Some(500));
    let truncation = details
        .truncation
        .as_ref()
        .expect("expected truncation details");
    assert!(truncation.truncated);
    assert_eq!(truncation.truncated_by, TruncatedBy::Bytes);
    assert_eq!(truncation.total_bytes, 59789);
    assert_eq!(truncation.output_bytes, 51147);
    assert!(details.compression.is_none());
}

#[test]
fn find_tool_result_accepts_truncation_details_without_result_limit() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "find",
        vec![json!({"type": "text", "text": "sessions/..."})],
        false,
        Some(json!({
            "truncation": {
                "content": "sessions/...",
                "truncated": true,
                "truncatedBy": "bytes",
                "totalLines": 500,
                "totalBytes": 59789,
                "outputLines": 427,
                "outputBytes": 51147,
                "lastLinePartial": false,
                "firstLineExceedsLimit": false,
                "maxLines": 9007199254740991u64,
                "maxBytes": 51200
            }
        })),
    ));
    let Some(ToolResultDetails::Find(details)) = tool_result.details else {
        panic!("expected Find details")
    };
    assert!(details.result_limit_reached.is_none());
    let truncation = details
        .truncation
        .as_ref()
        .expect("expected truncation details");
    assert!(truncation.truncated);
    assert_eq!(truncation.truncated_by, TruncatedBy::Bytes);
    assert_eq!(truncation.content, "sessions/...");
    assert_eq!(truncation.output_bytes, 51147);
    assert!(details.compression.is_none());
}

#[test]
fn ls_tool_result_accepts_lean_ctx_augmentation() {
    let tool_result = parse_ls_lean_ctx_fixture(
        true,
        json!({"originalTokens": 100, "compressedTokens": 40, "percentSaved": 60}),
    );
    let Some(ToolResultDetails::Ls(details)) = tool_result.details else {
        panic!("expected Ls details")
    };
    assert_eq!(details.path, Some(PathBuf::from("crates")));
    assert_eq!(details.source, Some(ToolResultSource::LeanCtx));
    assert_eq!(details.truncated, Some(true));
    let compression = details.compression.expect("expected compression");
    assert_eq!(compression.original_tokens, 100);
    assert_eq!(compression.compressed_tokens, 40);
    assert_eq!(compression.percent_saved, 60);
    assert!(details.entry_limit_reached.is_none());
}

#[test]
fn ls_tool_result_accepts_entry_limit_only() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "ls",
        vec![json!({"type": "text", "text": "..."})],
        false,
        Some(json!({"entryLimitReached": 500})),
    ));
    let Some(ToolResultDetails::Ls(details)) = tool_result.details else {
        panic!("expected Ls details")
    };
    assert_eq!(details.entry_limit_reached, Some(500));
    assert!(details.compression.is_none());
}

#[test]
fn ls_tool_result_accepts_truncation_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "ls",
        vec![json!({"type": "text", "text": "sessions/..."})],
        false,
        Some(json!({
            "path": "sessions",
            "truncation": {
                "content": "sessions/...",
                "truncated": true,
                "truncatedBy": "bytes",
                "totalLines": 500,
                "totalBytes": 59789,
                "outputLines": 427,
                "outputBytes": 51147,
                "lastLinePartial": false,
                "firstLineExceedsLimit": false,
                "maxLines": 9007199254740991u64,
                "maxBytes": 51200
            }
        })),
    ));
    let Some(ToolResultDetails::Ls(details)) = tool_result.details else {
        panic!("expected Ls details")
    };
    let truncation = details.truncation.expect("expected truncation details");
    assert!(truncation.truncated);
    assert_eq!(truncation.truncated_by, TruncatedBy::Bytes);
    assert_eq!(truncation.content, "sessions/...");
    assert_eq!(truncation.output_bytes, 51147);
    assert_eq!(truncation.total_lines, 500);
    assert_eq!(truncation.max_bytes, 51200);
    assert_eq!(truncation.max_lines, 9007199254740991);
    assert_eq!(
        details.path,
        Some(PathBuf::from("sessions")),
        "path should coexist with truncation"
    );
}

#[test]
fn git_read_only_tool_results_route_all_flat_tool_names() {
    for (tool_name, expected_tool) in [
        ("git_read_only_diff", "diff"),
        ("git_read_only_log", "log"),
        ("git_read_only_show", "show"),
        ("git_read_only_status", "status"),
    ] {
        let tool_result = parse_tool_result_message(tool_result_message_json(
            tool_name,
            vec![json!({"type": "text", "text": "git output"})],
            false,
            Some(json!({"server": "git-read-only", "tool": expected_tool})),
        ));
        let Some(ToolResultDetails::McpToolResult(McpToolResult::Breadcrumb(details))) =
            tool_result.details
        else {
            panic!("expected McpToolResult::Breadcrumb details for {tool_name}")
        };
        assert_eq!(details.server, "git-read-only");
        assert_eq!(details.tool, expected_tool);
    }
}

/// Pi appends `addedToolNames` (tools the model gained mid-turn, e.g.
/// `contact_supervisor`) to tool results in newer runtimes. It must not
/// be rejected by the strict `toolResult` message parser.
#[test]
fn tool_result_accepts_added_tool_names() {
    let mut value = tool_result_message_json(
        "jj_read_only_run",
        vec![json!({"type": "text", "text": "ok"})],
        false,
        Some(json!({"server": "jj-read-only", "tool": "run"})),
    );
    value["message"]["addedToolNames"] = json!(["contact_supervisor"]);

    let tool_result = parse_tool_result_message(value);
    assert_eq!(
        tool_result.added_tool_names.as_deref(),
        Some(&["contact_supervisor".to_string()][..])
    );
}

#[test]
fn fetch_content_tool_result_accepts_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "fetch_content",
        vec![json!({"type": "text", "text": "fetched"})],
        false,
        Some(json!({
            "urls": ["https://example.com/a", "https://example.com/b"],
            "urlCount": 2,
            "successful": 2,
            "totalChars": 12000u64,
            "title": "Example",
            "responseId": "resp_1",
            "truncated": false,
            "hasImage": false,
            "imageCount": 0,
            "prompt": "Summarize this page",
            "timestamp": "0",
            "mode": "raw",
            "mimeType": "text/plain",
            "status": 200,
            "totalBytes": 12000u64,
            "totalLines": 300u64,
            "shownBytes": 8000u64,
            "shownLines": 200u64
        })),
    ));
    let Some(ToolResultDetails::FetchContent(details)) = tool_result.details else {
        panic!("expected FetchContent details")
    };
    assert_eq!(details.urls.len(), 2);
    assert_eq!(details.url_count, 2);
    assert_eq!(details.successful, 2);
    assert_eq!(details.total_chars, 12000);
    assert_eq!(details.title.as_deref(), Some("Example"));
    assert_eq!(details.response_id, "resp_1");
    assert!(!details.truncated);
    assert!(!details.has_image);
    assert_eq!(details.image_count, 0);
    assert_eq!(details.prompt.as_deref(), Some("Summarize this page"));
    assert_eq!(details.timestamp.as_deref(), Some("0"));
    assert_eq!(details.mode.as_deref(), Some("raw"));
    assert_eq!(details.mime_type.as_deref(), Some("text/plain"));
    assert_eq!(details.status, Some(200));
    assert_eq!(details.total_bytes, Some(12000));
    assert_eq!(details.total_lines, Some(300));
    assert_eq!(details.shown_bytes, Some(8000));
    assert_eq!(details.shown_lines, Some(200));
}

#[test]
fn fetch_content_tool_result_accepts_missing_optional_metadata() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "fetch_content",
        vec![json!({"type": "text", "text": "fetched"})],
        false,
        Some(json!({
            "urls": ["https://example.com/a"],
            "urlCount": 1,
            "successful": 1,
            "totalChars": 12000u64,
            "responseId": "resp_1"
        })),
    ));
    let Some(ToolResultDetails::FetchContent(details)) = tool_result.details else {
        panic!("expected FetchContent details")
    };
    assert_eq!(details.urls, ["https://example.com/a"]);
    assert_eq!(details.url_count, 1);
    assert_eq!(details.successful, 1);
    assert_eq!(details.total_chars, 12000);
    assert!(details.title.is_none());
    assert_eq!(details.response_id, "resp_1");
    assert!(!details.truncated);
    assert!(!details.has_image);
    assert_eq!(details.image_count, 0);
    assert!(details.prompt.is_none());
    assert!(details.error.is_none());
}

#[test]
fn fetch_content_tool_result_accepts_top_level_error_summary() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "fetch_content",
        vec![json!({"type": "text", "text": "Error: fetch failed"})],
        true,
        Some(json!({
            "urls": ["file:///tmp/example.html"],
            "urlCount": 1,
            "successful": 0,
            "responseId": "resp_1",
            "error": "fetch failed"
        })),
    ));
    let Some(ToolResultDetails::FetchContent(details)) = tool_result.details else {
        panic!("expected FetchContent details")
    };
    assert_eq!(details.urls, ["file:///tmp/example.html"]);
    assert_eq!(details.url_count, 1);
    assert_eq!(details.successful, 0);
    assert_eq!(details.total_chars, 0);
    assert_eq!(details.response_id, "resp_1");
    assert_eq!(details.error.as_deref(), Some("fetch failed"));
}

#[test]
fn fetch_content_tool_result_accepts_bare_error_without_breadcrumbs() {
    // Real-world case: an invalid option combination fails before any fetch
    // happens, so details carry only `{error}` while pi still reports
    // isError:false. It must parse rather than surface a missing-`urls` error.
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "fetch_content",
        vec![json!({
            "type": "text",
            "text": "Error: mode raw cannot be combined with forceClone."
        })],
        false,
        Some(json!({"error": "Incompatible raw mode options"})),
    ));
    let Some(ToolResultDetails::FetchContent(details)) = tool_result.details else {
        panic!("expected FetchContent details")
    };
    assert!(details.urls.is_empty());
    assert_eq!(details.url_count, 0);
    assert_eq!(details.successful, 0);
    assert!(details.response_id.is_empty());
    assert_eq!(
        details.error.as_deref(),
        Some("Incompatible raw mode options")
    );
}

#[test]
fn fetch_content_bare_error_path_stays_strict() {
    assert_parse_error_contains_any(
        "fetch_content rejects extra keys beside a bare error",
        tool_result_message_json(
            "fetch_content",
            vec![json!({"type": "text", "text": "Error: fetch failed"})],
            false,
            Some(json!({"error": "fetch failed", "unexpected": true})),
        ),
        &["unexpected", "unknown field"],
    );
}

// Keep fixture rows compact so the labeled routing matrix remains easy to scan.
#[rustfmt::skip]
fn route_fixture(name: &str) -> Value {
    let raw = match name {
        "lsp-file" => r#"{"mode":"file","filePath":"/tmp/example.rs","severity":"error","serverScope":"primary","primaryDiagnosticsCount":0,"auxiliaryDiagnosticsCount":0,"diagnostics":[],"totalDiagnostics":0,"truncated":false,"unconfirmed":true,"timedOut":true}"#,
        "lsp-directory" => r#"{"mode":"directory","filePath":"/tmp","severity":"error","serverScope":"primary","filesScanned":2,"capped":false,"diagnostics":[],"primaryDiagnosticsCount":0,"auxiliaryDiagnosticsCount":0,"totalDiagnostics":0,"truncated":false,"cleanFiles":2,"unconfirmedFiles":0,"concurrency":8}"#,
        "module-report" => r#"{"available":false,"staleness":"unavailable","symbols":0,"exports":0,"callbacks":0,"callbackSupport":"tuned","view":"default","jsonCell":false}"#,
        "lens-mark" => r#"{"anchor":"ddw:de888769f455","disposition":"suppress","line":11}"#,
        "lens-delta" => r#"{"mode":"delta","warnings":0,"carriedOverFiles":1}"#,
        "lens-all" => r#"{"mode":"all","filesChecked":4,"staleDropped":0}"#,
        "lens-all-findings" => r#"{"mode":"all","filesWithIssues":1,"totalBlocking":3,"totalErrors":3,"totalWarnings":1,"totalAdvisories":0,"staleDropped":0,"dispositionSuppressed":0,"waitMs":0,"validationStatus":"inconclusive","pendingFileCount":1,"staleDiagnosticCount":0,"unverifiedFileCount":0,"remainingRescanPathCount":0,"nextCheck":{"tool":"lens_diagnostics","source":"lsp","scope":"paths","paths":["/tmp/example.rs"]}}"#,
        "lens-directory" => r#"{"mode":"directory","filePath":"/tmp","severity":"error","serverScope":"all","filesScanned":100,"capped":true,"diagnostics":[],"primaryDiagnosticsCount":0,"auxiliaryDiagnosticsCount":0,"totalDiagnostics":0,"truncated":false,"cleanFiles":1,"unconfirmedFiles":99,"concurrency":8,"source":"lsp","scope":"paths"}"#,
        "lens-summary" => r#"{"filesWithIssues":2,"totalBlocking":1,"totalErrors":1,"totalWarnings":3,"staleDropped":0}"#,
        "lens-unavailable" => r#"{"mode":"full","filesChecked":0,"lspUnavailable":true}"#,
        "ast-replace" => r#"{"matchCount":24,"totalMatches":24,"truncated":false,"applied":true,"appliedFiles":["/tmp/responses_tokens.go","/tmp/responses_decode.go"]}"#,
        "ast-structural" => r#"{"matchCount":2,"applied":true}"#,
        "ast-empty" => r#"{}"#,
        "ast-search" => r#"{"matchCount":0,"totalMatches":0,"truncated":false,"hasMore":false,"skip":0,"groupByFile":false,"searchReads":[],"matchLocations":[],"suggestedDump":{"tool":"ast_grep_dump"}}"#,
        "mcp-script" => r#"{"mode":"script","timeoutMs":3600000,"calls":[{"operation":"call","path":"project-tools_run_tests","ok":true,"durationMs":20022}]}"#,
        "mcp-error" => r#"{"mode":"script","error":"not_initialized"}"#,
        _ => panic!("unknown route fixture {name}"),
    };
    serde_json::from_str(raw).expect("valid route fixture")
}

// One-line patterns keep each routing contract visible beside its fixture.
#[rustfmt::skip]
macro_rules! route_pattern {
    (LspFile) => { ToolResultDetails::LspDiagnostics(LspDiagnosticsDetails::File(_)) };
    (LspBatch) => { ToolResultDetails::LspDiagnostics(LspDiagnosticsDetails::Batch(_)) };
    (LspDirectory) => { ToolResultDetails::LspDiagnostics(LspDiagnosticsDetails::Directory(_)) };
    (ModuleReport) => { ToolResultDetails::ModuleReport(ModuleReportDetails { callback_support: Some(CallbackSupport::Tuned), .. }) };
    (LensMark) => { ToolResultDetails::LensDiagnosticMark(LensDiagnosticMarkDetails { disposition: LensDiagnosticDisposition::Suppress, .. }) };
    (LensDelta) => { ToolResultDetails::LensDiagnostics(LensDiagnosticsDetails::Delta(_)) };
    (LensAll) => { ToolResultDetails::LensDiagnostics(LensDiagnosticsDetails::All(_)) };
    (LensBatch) => { ToolResultDetails::LensDiagnostics(LensDiagnosticsDetails::Batch(_)) };
    (LensDirectory) => { ToolResultDetails::LensDiagnostics(LensDiagnosticsDetails::Directory(LensDiagnosticsDirectory { clean_files: 1, unconfirmed_files: 99, .. })) };
    (LensFindings) => { ToolResultDetails::LensDiagnostics(LensDiagnosticsDetails::Full(LensDiagnosticsFull::Findings(_))) };
    (LensUnavailable) => { ToolResultDetails::LensDiagnostics(LensDiagnosticsDetails::Full(LensDiagnosticsFull::Unavailable(_))) };
    (AstReplace) => { ToolResultDetails::AstGrepReplace(AstGrepReplaceDetails { total_matches: Some(24), applied_files: Some(_), .. }) };
    (AstStructural) => { ToolResultDetails::AstGrepReplace(AstGrepReplaceDetails { match_count: Some(2), .. }) };
    (AstEmpty) => { ToolResultDetails::Empty(_) };
    (AstSearch) => { ToolResultDetails::AstGrepSearch(AstGrepSearchDetails { total_matches: Some(0), .. }) };
    (McpScript) => { ToolResultDetails::McpScript(McpScriptDetails { calls: Some(_), error: None, .. }) };
    (McpError) => { ToolResultDetails::McpScript(McpScriptDetails { error: Some(_), .. }) };
}

#[rustfmt::skip]
macro_rules! assert_routes {
    ($(($label:literal, $tool_name:expr, $details:expr, $pattern:ident)),+ $(,)?) => { $(assert!(matches!(tool_result_with_details($tool_name, $details).details, Some(route_pattern!($pattern))), "route {}", $label);)+ };
}

#[test]
fn ast_grep_outline_tool_result_preserves_details() {
    let expected = json!({"files": 1, "items": 0, "syntaxOnly": true});
    let result = tool_result_with_details("ast_grep_outline", expected.clone());

    assert_eq!(
        serde_json::to_value(result.details.unwrap()).unwrap(),
        expected
    );
}

#[test]
fn ast_grep_replace_tool_result_preserves_applied_files() {
    let expected = route_fixture("ast-replace");
    let result = tool_result_with_details("ast_grep_replace", expected.clone());

    assert_eq!(
        serde_json::to_value(result.details.unwrap()).unwrap(),
        expected
    );
}

#[test]
// Keep one row per routing contract; rustfmt otherwise obscures the matrix with wrapping.
#[rustfmt::skip]
fn tool_result_details_route_current_shapes() {
    let mut full = lens_full_details(route_fixture("lens-summary"));
    full["projectDiagnostics"]["tier"] = json!("all");
    assert_routes!(
        ("lsp file", "lsp_diagnostics", route_fixture("lsp-file"), LspFile),
        ("lsp batch", "lsp_diagnostics", lsp_batch_details(), LspBatch),
        ("lsp directory", "lsp_diagnostics", route_fixture("lsp-directory"), LspDirectory),
        ("module report", "module_report", route_fixture("module-report"), ModuleReport),
        ("lens mark", "lens_diagnostic_mark", route_fixture("lens-mark"), LensMark),
        ("lens delta", "lens_diagnostics", route_fixture("lens-delta"), LensDelta),
        ("lens all", "lens_diagnostics", route_fixture("lens-all"), LensAll),
        ("lens batch", "lens_diagnostics", lens_batch_details(), LensBatch),
        ("lens directory", "lens_diagnostics", route_fixture("lens-directory"), LensDirectory),
        ("lens findings", "lens_diagnostics", full, LensFindings),
        ("lens unavailable", "lens_diagnostics", route_fixture("lens-unavailable"), LensUnavailable),
        ("ast replace", "ast_grep_replace", route_fixture("ast-replace"), AstReplace),
        ("ast structural rule", "ast_grep_replace", route_fixture("ast-structural"), AstStructural),
        ("ast empty", "ast_grep_replace", route_fixture("ast-empty"), AstEmpty),
        ("ast search", "ast_grep_search", route_fixture("ast-search"), AstSearch),
        ("mcp script", "mcpScript", route_fixture("mcp-script"), McpScript),
        ("mcp error", "mcpScript", route_fixture("mcp-error"), McpError)
    );
}

#[test]
fn legacy_directory_sweeps_round_trip_without_outcome_fields() {
    for (tool, fixture) in [
        ("lens_diagnostics", "lens-directory"),
        ("lsp_diagnostics", "lsp-directory"),
    ] {
        let legacy = route_fixture(fixture);
        let message = tool_result_with_details(tool, legacy.clone());
        assert_eq!(
            serde_json::to_value(message.details.unwrap()).unwrap(),
            legacy,
            "{tool}"
        );
    }
}

#[test]
fn diagnostics_sweeps_accept_outcomes_and_navigation_only_files() {
    for (tool, mut value) in [
        ("lens_diagnostics", route_fixture("lens-directory")),
        ("lsp_diagnostics", lsp_batch_details()),
    ] {
        let outcomes = json!([{ "file": "/tmp/example.rs", "outcome": "inconclusive" }]);
        let counts = json!({"clean":0,"findings":0,"unsupported":0,"unavailable":0,"failed":0,"too_large":0,"inconclusive":1});
        value["outcomes"] = outcomes.clone();
        value["outcomeCounts"] = counts.clone();
        value["navigationOnlyFiles"] = json!(1);
        let message = tool_result_with_details(tool, value);
        let serialized = serde_json::to_value(message.details.unwrap()).unwrap();
        assert_eq!(serialized["outcomes"], outcomes, "{tool}");
        assert_eq!(serialized["outcomeCounts"], counts, "{tool}");
        assert_eq!(serialized["navigationOnlyFiles"], 1, "{tool}");
    }
}

#[test]
fn directory_outcomes_reject_half_pairs_and_unknown_fields() {
    for (tool, value) in [
        ("lens_diagnostics", route_fixture("lens-directory")),
        ("lsp_diagnostics", route_fixture("lsp-directory")),
    ] {
        for (fields, expected) in [
            (json!({"outcomes": []}), "must occur together"),
            (json!({"unexpected": true}), "unknown field `unexpected`"),
        ] {
            let mut invalid = value.clone();
            invalid
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            let error = parse_tool_result_details(tool, invalid).unwrap_err();
            assert!(error.to_string().contains(expected), "{tool}: {error}");
        }
    }
}

#[test]
fn usage_entries_preserve_auxiliary_usage_and_optional_fields() {
    let mut value = json!({
        "type":"usage", "id":"usage1", "parentId":null, "timestamp":FIXED_TIMESTAMP,
        "kind":"web_access.openai_search", "provider":"openai-codex", "model":"gpt-5.6-terra",
        "usage":{"input":9065,"output":383,"cacheRead":3584,"cacheWrite":0,"reasoning":68,"totalTokens":13032,
            "cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},
        "note":"ChatGPT subscription: dollar cost and quota bucket are not reported."
    });
    let PiLogLine::Usage(line) = parse(value.clone()) else {
        panic!("expected usage")
    };
    assert_eq!(line.provider, Provider::OpenAiCodex);
    assert_eq!(line.usage.reasoning, 68);
    assert!(line.parent_id.is_none());
    assert!(line.note.is_some());
    value.as_object_mut().unwrap().remove("note");
    value["usage"].as_object_mut().unwrap().remove("reasoning");
    value["usage"]["cacheWrite1h"] = json!(0);
    value["usage"]["cost"]["source"] = json!("provider");
    let PiLogLine::Usage(line) = parse(value.clone()) else {
        panic!("expected usage")
    };
    assert_eq!(line.usage.reasoning, 0);
    assert_eq!(line.usage.cache_write1h, Some(0));
    assert_eq!(line.usage.cost.source.as_deref(), Some("provider"));
    assert!(line.note.is_none());
    value["unexpected"] = json!(true);
    assert!(
        parse_err(value)
            .to_string()
            .contains("unknown field `unexpected`")
    );
}

#[test]
fn shepard_journal_preserves_accepted_and_bound_payloads() {
    let accepted = json!({"kind":"accepted","parentSessionId":SESSION_ID,"subagentId":"child","runId":"run",
        "contract":{"name":"reader","revision":"hash","configuration":{"tools":["read"]},"outputSchema":{"type":"string"}},
        "prompt":"Read README.md", "cwd":"/tmp"});
    for payload in [
        accepted.clone(),
        json!({"kind":"bound","accepted":accepted,"parentEntryId":"entry","childSessionId":"child-session"}),
    ] {
        let data = json!({"version":1,"eventId":"event","writerSessionId":SESSION_ID,"timestamp":FIXED_TIMESTAMP,"payload":payload});
        let parsed = parse_custom_payload("shepard.v1", data.clone());
        let CustomPayload::ShepardV1(journal) = parsed else {
            panic!("expected shepard journal")
        };
        assert_eq!(journal.version, 1);
        assert_eq!(serde_json::to_value(journal).unwrap(), data);
        let mut invalid = custom_json("shepard.v1", data);
        invalid["data"]["unexpected"] = json!(true);
        assert!(
            parse_err(invalid)
                .to_string()
                .contains("unknown field `unexpected`")
        );
    }
}

/// Base task-protocol snapshot shared by the custom-payload and tool-result
/// fixtures.
fn shepard_task_snapshot_json() -> Value {
    json!({
        "taskId":"a5a04a2f-d13b-4bd6-a04d-4e94c94fb0bf",
        "kind":"child",
        "parentSessionId":"shp-smoke-e95d16ce-c760-410f-8737-8c34fbfbfd5a",
        "status":"queued",
        "activity":"unknown",
        "connection":"unknown",
        "children":[],
        "questions":[],
        "progress":[],
        "agent":"shepard-smoke-20261029",
        "model":"openai-codex/gpt-6.1-sol",
        "cwd":"/home/brendan/src/pi-shepard",
        "sessionId":SESSION_ID
    })
}

/// Pinned from a production line (the parse failure that motivated the
/// variant): the task protocol announces task state as an extension-owned
/// snapshot, which the parser must retain without modeling it.
#[test]
fn shepard_task_snapshot_is_preserved_opaque() {
    let data = shepard_task_snapshot_json();
    let parsed = parse_custom_payload("shepard.task.v1", data.clone());
    let CustomPayload::ShepardTaskV1(snapshot) = parsed else {
        panic!("expected shepard task snapshot")
    };
    assert_eq!(serde_json::to_value(snapshot).unwrap(), data);
}

/// Pinned from a production line (the parse failure that motivated the
/// variant): task-protocol notifications nest task/question/progress records
/// that shepard owns, so the envelope stays opaque.
#[test]
fn shepard_task_notification_is_preserved_opaque() {
    let details = json!({
        "taskId":"a5a04a2f-d13b-4bd6-a04d-4e94c94fb0bf",
        "status":"running",
        "question":{
            "taskId":"a5a04a2f-d13b-4bd6-a04d-4e94c94fb0bf",
            "questionId":"question",
            "question":"Smoke ready",
            "postTask":false,
            "state":"pending"
        },
        "progress":{
            "taskId":"a5a04a2f-d13b-4bd6-a04d-4e94c94fb0bf",
            "message":"smoke-start",
            "postTask":false
        }
    });
    let payload = parse_custom_message_payload(
        "notification",
        "shepard.notification",
        Some(details.clone()),
    );
    let CustomMessagePayload::ShepardNotification(blob) = payload else {
        panic!("expected shepard task notification")
    };
    assert_eq!(serde_json::to_value(blob).unwrap(), details);
}

#[test]
fn shepard_notice_parses_native_error_details() {
    let payload = parse_custom_message_payload(
        "needs attention",
        "shepard.notice",
        Some(json!({
            "subagentId":"child","runId":"run","noticeId":"notice","error":{"code":"runtime_error","message":"failed"}
        })),
    );
    let CustomMessagePayload::ShepardNotice(notice) = payload else {
        panic!("expected native notice")
    };
    assert_eq!(notice.notice_id, "notice");
    assert_eq!(notice.error.code, "runtime_error");
}

#[test]
fn lens_diagnostics_file_preserves_lens_metadata() {
    let Some(ToolResultDetails::LensDiagnostics(LensDiagnosticsDetails::File(details))) =
        tool_result_with_details(
            "lens_diagnostics",
            json!({
                "mode": "file",
                "filePath": "/tmp/example.py",
                "severity": "all",
                "serverScope": "all",
                "source": "lsp",
                "scope": "workspace",
                "primaryServerId": "python",
                "primaryDiagnosticsCount": 0,
                "auxiliaryDiagnosticsCount": 0,
                "diagnostics": [],
                "totalDiagnostics": 0,
                "truncated": false,
                "unconfirmed": true,
                "timedOut": false,
                "unconfirmedServerIds": ["opengrep", "typos"],
                "unavailable": "rust-analyzer not running",
                "waitMs": 1200
            }),
        )
        .details
    else {
        panic!("expected lens file details")
    };
    assert_eq!(details.source, LensDiagnosticsSource::Lsp);
    assert_eq!(details.scope, LensDiagnosticsScope::Workspace);
    assert_eq!(details.severity, LensDiagnosticsSeverity::All);
    assert_eq!(details.primary_server_id.as_deref(), Some("python"));
    assert_eq!(details.timed_out, Some(false));
    assert_eq!(
        details.unconfirmed_server_ids.as_deref(),
        Some(["opengrep".to_string(), "typos".to_string()].as_slice())
    );
    assert_eq!(
        details.unavailable.as_deref(),
        Some("rust-analyzer not running")
    );
    assert_eq!(details.wait_ms, Some(1200));
}

// Pinned from a production line (the parse failure that motivated the
// relaxation): the per-file too-large response omits the per-server counts
// and confirmation flags and instead carries the discriminated outcome.
#[test]
fn lens_diagnostics_file_accepts_too_large_outcome() {
    let value = json!({
        "mode": "file",
        "filePath": "/home/brendan/src/moriarty/crates/pi_logs/src/parser.rs",
        "severity": "all",
        "serverScope": "all",
        "outcome": "too_large",
        "tooLargeReason": "file too large for LSP diagnostics (6718 lines > 5000 limit)",
        "diagnostics": [],
        "totalDiagnostics": 0,
        "source": "lsp",
        "scope": "paths"
    });
    let Some(ToolResultDetails::LensDiagnostics(LensDiagnosticsDetails::File(details))) =
        tool_result_with_details("lens_diagnostics", value.clone()).details
    else {
        panic!("expected lens file details")
    };
    // Defaults serialize back and the mode tag is consumed by routing, so
    // the round-trip matches the payload with those keys adjusted.
    let mut expected = value.clone();
    let object = expected.as_object_mut().unwrap();
    object.remove("mode");
    object.insert("primaryDiagnosticsCount".into(), 0.into());
    object.insert("auxiliaryDiagnosticsCount".into(), 0.into());
    object.insert("truncated".into(), false.into());
    object.insert("unconfirmed".into(), false.into());
    assert_eq!(serde_json::to_value(details).unwrap(), expected);
}

#[test]
fn lens_diagnostics_batch_preserves_lens_metadata() {
    let Some(ToolResultDetails::LensDiagnostics(LensDiagnosticsDetails::Batch(details))) =
        tool_result_with_details("lens_diagnostics", lens_batch_details()).details
    else {
        panic!("expected lens batch details")
    };
    assert_eq!(details.source, LensDiagnosticsSource::Lsp);
    assert_eq!(details.scope, LensDiagnosticsScope::Paths);
    assert_eq!(details.severity, LensDiagnosticsSeverity::Warning);
    assert_eq!(details.server_scope, LensDiagnosticsServerScope::All);
    assert_eq!(details.disposition_suppressed, Some(13));
    assert_eq!(details.timed_out_files, Some(1));
}

#[test]
fn lens_diagnostics_all_preserves_optional_findings_metadata() {
    let Some(ToolResultDetails::LensDiagnostics(LensDiagnosticsDetails::All(
        LensDiagnosticsSummary::Findings(details),
    ))) = tool_result_with_details("lens_diagnostics", route_fixture("lens-all-findings")).details
    else {
        panic!("expected lens all findings details")
    };
    assert_eq!(details.total_advisories, Some(0));
    assert_eq!(details.disposition_suppressed, Some(0));
    assert_eq!(details.wait_ms, Some(0));
    assert_eq!(
        details.validation_status,
        Some(LensDiagnosticsValidationStatus::Inconclusive)
    );
    assert_eq!(
        (
            details.pending_file_count,
            details.stale_diagnostic_count,
            details.unverified_file_count,
            details.remaining_rescan_path_count,
        ),
        (Some(1), Some(0), Some(0), Some(0))
    );
    let next_check = details.next_check.expect("expected next check");
    assert_eq!(next_check.tool.as_deref(), Some("lens_diagnostics"));
    assert_eq!(next_check.paths, vec![PathBuf::from("/tmp/example.rs")]);

    let mut tool_less = route_fixture("lens-all-findings");
    tool_less["nextCheck"]
        .as_object_mut()
        .unwrap()
        .remove("tool");
    let Some(ToolResultDetails::LensDiagnostics(LensDiagnosticsDetails::All(
        LensDiagnosticsSummary::Findings(details),
    ))) = tool_result_with_details("lens_diagnostics", tool_less).details
    else {
        panic!("expected lens all findings details")
    };
    assert_eq!(details.next_check.expect("expected next check").tool, None);

    let mut legacy = route_fixture("lens-summary");
    legacy["mode"] = json!("all");
    let Some(ToolResultDetails::LensDiagnostics(LensDiagnosticsDetails::All(
        LensDiagnosticsSummary::Findings(details),
    ))) = tool_result_with_details("lens_diagnostics", legacy).details
    else {
        panic!("expected legacy lens all findings details")
    };
    assert_eq!(
        (
            details.total_advisories,
            details.disposition_suppressed,
            details.wait_ms,
            details.validation_status,
            details.pending_file_count,
            details.next_check
        ),
        (None, None, None, None, None, None)
    );
}

/// The evidence keys are one block on the wire, so half a block must fail
/// rather than read its missing counts as zero; the full and absent blocks are
/// covered by the tests above and keep parsing.
#[test]
fn lens_session_evidence_rejects_half_blocks() {
    let mut status_only = route_fixture("lens-all");
    status_only["validationStatus"] = json!("inconclusive");
    let mut counts_only = route_fixture("lens-all-findings");
    counts_only
        .as_object_mut()
        .unwrap()
        .remove("validationStatus");

    for invalid in [status_only, counts_only] {
        let error = parse_tool_result_details("lens_diagnostics", invalid).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("session-cache evidence keys must occur together"),
            "{error}"
        );
    }
}

/// A clean session read carries the same evidence block as a findings read,
/// so both summary branches must accept it.
#[test]
fn lens_diagnostics_all_clean_reads_preserve_session_evidence() {
    let Some(ToolResultDetails::LensDiagnostics(LensDiagnosticsDetails::All(
        LensDiagnosticsSummary::Clean(details),
    ))) = tool_result_with_details(
        "lens_diagnostics",
        json!({
            "mode": "all",
            "filesChecked": 2,
            "staleDropped": 0,
            "dispositionSuppressed": 2,
            "validationStatus": "no-matching-findings",
            "pendingFileCount": 0,
            "staleDiagnosticCount": 0,
            "unverifiedFileCount": 0,
            "remainingRescanPathCount": 3,
        }),
    )
    .details
    else {
        panic!("expected lens all clean details")
    };
    assert_eq!(details.disposition_suppressed, Some(2));
    assert_eq!(
        details.validation_status,
        Some(LensDiagnosticsValidationStatus::NoMatchingFindings)
    );
    assert_eq!(details.remaining_rescan_path_count, Some(3));
    assert!(details.next_check.is_none());
}

#[test]
fn lens_and_lsp_batch_shapes_remain_strictly_distinct() {
    assert!(serde_json::from_value::<LensDiagnosticsDetails>(lsp_batch_details()).is_err());
    assert!(serde_json::from_value::<LspDiagnosticsDetails>(lens_batch_details()).is_err());

    for (field, value) in [("severity", "debug"), ("serverScope", "secondary")] {
        let mut details = lens_batch_details();
        details[field] = json!(value);
        assert!(serde_json::from_value::<LensDiagnosticsDetails>(details).is_err());
    }
}

#[test]
fn effective_config_tool_result_preserves_evolving_details() {
    let details = json!({
        "summary": "effective_config ~/repo/config.yaml — 0 config file(s) · 4 server(s) selected · 6 tool(s)",
        "documents": 0,
        "provenance": 0,
        "file": "~/repo/config.yaml",
        "selectedServers": 4,
        "futureMetadata": {"enabled": true}
    });
    let tool_result = tool_result_with_details("effective_config", details.clone());
    let Some(ToolResultDetails::EffectiveConfig(JsonBlob(parsed))) = tool_result.details else {
        panic!("expected effective_config details")
    };
    assert_eq!(parsed, details);
}

#[test]
fn lsp_navigation_tool_result_accepts_success_and_future_metadata() {
    let tool_result = tool_result_with_details(
        "lsp_navigation",
        json!({"operation":"references","supported":true,"resultCount":1,"futureMetadata":true}),
    );
    let Some(ToolResultDetails::LspNavigation(JsonBlob(details))) = tool_result.details else {
        panic!("expected lsp_navigation details")
    };
    assert_eq!(
        details,
        json!({"operation":"references","supported":true,"resultCount":1,"futureMetadata":true}),
    );
}

#[test]
fn lsp_navigation_does_not_absorb_untagged_details() {
    let details: ToolResultDetails = serde_json::from_value(json!({
        "available": false,
        "staleness": "unavailable",
        "symbols": 0,
        "exports": 0,
        "callbacks": 0,
        "view": "default"
    }))
    .expect("expected module_report details");
    assert!(matches!(details, ToolResultDetails::ModuleReport(_)));
}

/// Pins the closed-enum claim on `McpScriptMode`: an unknown mode value must
/// fail loudly rather than be silently absorbed by a relaxed `String`, and
/// the required `mode` must keep an empty `{}` success payload from parsing.
#[test]
fn mcp_script_tool_result_rejects_unknown_and_missing_mode() {
    assert_parse_error_contains_any(
        "rejects unknown mcpScript mode",
        tool_result_message_json(
            "mcpScript",
            vec![json!({"type": "text", "text": "batched"})],
            false,
            Some(json!({"mode": "replay", "calls": []})),
        ),
        &["unknown variant", "did not match any variant"],
    );
    assert_parse_error_contains_any(
        "rejects mcpScript payload missing mode",
        tool_result_message_json(
            "mcpScript",
            vec![json!({"type": "text", "text": "batched"})],
            false,
            Some(json!({})),
        ),
        &["missing field"],
    );
}

/// Pins the untagged ordering invariant: with no tool-name routing available
/// (direct enum deserialization and the unknown-tool fallback), the shared
/// `{matchCount, totalMatches, truncated}` shape resolves as the earlier
/// `AstGrepReplace` variant.
#[test]
fn ast_grep_shared_shape_resolves_as_replace() {
    let details: ToolResultDetails = serde_json::from_value(json!({
        "matchCount": 1,
        "totalMatches": 1,
        "truncated": false
    }))
    .expect("shared ast_grep shape should deserialize");
    assert!(matches!(details, ToolResultDetails::AstGrepReplace(_)));
}

#[test]
fn fetch_content_tool_result_rejects_unknown_details_field() {
    assert_parse_error_contains_any(
        "fetch_content rejects unknown details field",
        tool_result_message_json(
            "fetch_content",
            vec![json!({"type": "text", "text": "fetched"})],
            false,
            Some(json!({
                "urls": ["https://example.com/a"],
                "urlCount": 1,
                "successful": 1,
                "responseId": "resp_1",
                "unexpected": true
            })),
        ),
        &["unexpected", "unknown field"],
    );
}

#[test]
fn absent_tool_result_details_field_is_treated_as_none() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "compress",
        vec![json!({"type": "text", "text": "done"})],
        false,
        None,
    ));
    assert!(tool_result.details.is_none());
}

#[test]
fn null_tool_result_details_are_treated_as_absent() {
    for tool_name in [
        "compress",
        "edit",
        "fetch_content",
        "git_read_only_log",
        "mcp",
        "web_search",
    ] {
        let tool_result = parse_tool_result_message(tool_result_message_json(
            tool_name,
            vec![json!({"type": "text", "text": "permission denied"})],
            true,
            Some(Value::Null),
        ));
        assert!(
            tool_result.details.is_none(),
            "expected null details to be dropped for {tool_name}"
        );
    }
}

#[test]
fn empty_error_tool_result_details_are_treated_as_absent() {
    for tool_name in [
        "compress",
        "edit",
        "fetch_content",
        "git_read_only_log",
        "mcp",
        "web_search",
    ] {
        let tool_result = parse_tool_result_message(tool_result_message_json(
            tool_name,
            vec![json!({"type": "text", "text": "permission denied"})],
            true,
            Some(json!({})),
        ));
        assert!(
            tool_result.details.is_none(),
            "expected empty error details to be dropped for {tool_name}"
        );
    }
}

#[test]
fn empty_success_tool_result_details_stay_strict() {
    assert_parse_error_contains_any(
        "empty success details stay strict",
        tool_result_message_json(
            "compress",
            vec![json!({"type": "text", "text": "Compressed 1 range"})],
            false,
            Some(json!({})),
        ),
        &["did not match any variant", "required field", "blockIds"],
    );
}

#[test]
fn get_search_content_preserves_paginated_result_breadcrumbs() {
    let value = json!({"url":"https://example.com","title":"Example","contentLength":128406,
        "offset":70000,"limit":30000,"returnedChars":30000,"nextOffset":100000,"truncated":true});
    let tool = tool_result_with_details("get_search_content", value.clone());
    let Some(ToolResultDetails::GetSearchContent(GetSearchContentDetails::Success(details))) =
        tool.details
    else {
        panic!("expected success")
    };
    assert_eq!(serde_json::to_value(details).unwrap(), value);
}

#[test]
fn get_search_content_tool_result_accepts_success_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "get_search_content",
        vec![json!({"type": "text", "text": "cached body"})],
        false,
        Some(json!({"url": "https://example.com", "title": "Example", "contentLength": 4096u64})),
    ));
    let Some(ToolResultDetails::GetSearchContent(GetSearchContentDetails::Success(details))) =
        tool_result.details
    else {
        panic!("expected GetSearchContent success details")
    };
    assert_eq!(details.url, "https://example.com");
    assert_eq!(details.title, "Example");
    assert_eq!(details.content_length, 4096);
}

#[test]
fn get_search_content_tool_result_accepts_find_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "get_search_content",
        vec![json!({"type": "text", "text": "no matches"})],
        false,
        Some(json!({
            "url": "https://example.com",
            "title": "Example",
            "contentLength": 2088693u64,
            "findMode": "case-insensitive",
            "matchCount": 0u64,
            "returnedMatches": 0u64,
            "queryResults": [{"query": "[\"throughput\", \"latency_\"]", "matchCount": 0u64}]
        })),
    ));
    let Some(ToolResultDetails::GetSearchContent(GetSearchContentDetails::Find(details))) =
        tool_result.details
    else {
        panic!("expected GetSearchContent find details")
    };
    assert_eq!(details.find_mode, FindMode::CaseInsensitive);
    assert_eq!(details.match_count, 0);
    assert_eq!(details.query_results.len(), 1);
    assert_eq!(details.query_results[0].match_count, 0);
}

#[test]
fn get_search_content_tool_result_accepts_provider_query_find_details() {
    let value = json!({
        "responseId": "mv06vdknwxc0uk",
        "query": "site:example.com availabilityType zone",
        "resultCount": 5,
        "contentLength": 3007,
        "findMode": "case-insensitive",
        "matchCount": 15,
        "returnedMatches": 15,
        "queryResults": [{"query": "zone", "matchCount": 15}]
    });
    let tool_result = tool_result_with_details("get_search_content", value.clone());
    let Some(ToolResultDetails::GetSearchContent(GetSearchContentDetails::QueryFind(details))) =
        tool_result.details
    else {
        panic!("expected provider-query find details")
    };
    assert_eq!(serde_json::to_value(details).unwrap(), value);
}

#[test]
fn get_search_content_tool_result_rejects_unknown_find_mode() {
    let _ = parse_err(tool_result_message_json(
        "get_search_content",
        vec![json!({"type": "text", "text": "matches"})],
        false,
        Some(json!({
            "responseId": "response_1",
            "query": "query",
            "resultCount": 1,
            "contentLength": 10,
            "findMode": "approximate",
            "matchCount": 1,
            "returnedMatches": 1,
            "queryResults": []
        })),
    ));
}

#[test]
fn web_enable_tool_result_accepts_enabled_capabilities() {
    let tool_result = tool_result_with_details("web_enable", json!({"enabled": ["web_search"]}));
    let Some(ToolResultDetails::WebEnable(WebEnableDetails::Enabled(details))) =
        tool_result.details
    else {
        panic!("expected WebEnable success details")
    };
    assert_eq!(
        serde_json::to_value(details).unwrap(),
        json!({"enabled": ["web_search"]})
    );
}

#[test]
fn web_enable_tool_result_accepts_failure_details() {
    for value in [
        json!({"unavailable": ["web_search"]}),
        json!({"missing": ["OPENAI_API_KEY"]}),
        json!({"error": "web access is unavailable"}),
    ] {
        let tool_result = tool_result_with_details("web_enable", value.clone());
        let Some(ToolResultDetails::WebEnable(details)) = tool_result.details else {
            panic!("expected WebEnable failure details")
        };
        assert_eq!(serde_json::to_value(details).unwrap(), value);
    }
}

#[test]
fn get_search_content_tool_result_accepts_error_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "get_search_content",
        vec![json!({"type": "text", "text": "URL not found. Available:\n  https://example.com"})],
        false,
        Some(json!({"error": "URL not found"})),
    ));
    let Some(ToolResultDetails::GetSearchContent(GetSearchContentDetails::Error(details))) =
        tool_result.details
    else {
        panic!("expected GetSearchContent error details")
    };
    assert_eq!(details.error, "URL not found");
    assert!(details.url.is_none());
    assert!(details.response_id.is_none());
}

#[test]
fn get_search_content_tool_result_accepts_error_details_with_url() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "get_search_content",
        vec![json!({"type": "text", "text": "HTTP 404: Not Found"})],
        false,
        Some(json!({
            "error": "HTTP 404: Not Found",
            "url": "https://example.com/missing",
        })),
    ));
    let Some(ToolResultDetails::GetSearchContent(GetSearchContentDetails::Error(details))) =
        tool_result.details
    else {
        panic!("expected GetSearchContent error details")
    };
    assert_eq!(details.error, "HTTP 404: Not Found");
    assert_eq!(details.url.as_deref(), Some("https://example.com/missing"));
    assert!(details.response_id.is_none());
}

#[test]
fn get_search_content_tool_result_accepts_error_details_with_response_id() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "get_search_content",
        vec![json!({"type": "text", "text": "Error: No stored results for \"m011\""})],
        false,
        Some(json!({"error": "Not found", "responseId": "m011"})),
    ));
    let Some(ToolResultDetails::GetSearchContent(GetSearchContentDetails::Error(details))) =
        tool_result.details
    else {
        panic!("expected GetSearchContent error details")
    };
    assert_eq!(details.error, "Not found");
    assert_eq!(details.response_id.as_deref(), Some("m011"));
}

// Pinned from a production line (the parse failure that motivated the
// variant): a character-slice replay of a stored provider search result
// carries response/query breadcrumbs with pagination, and no URL/title or
// find-match fields.
#[test]
fn get_search_content_tool_result_accepts_search_slice_details() {
    let value = json!({
        "responseId": "mva3sanuue2viv",
        "query": "POSIX printf %b backslash octal specification",
        "resultCount": 5,
        "contentLength": 3489u64,
        "offset": 0u64,
        "limit": 20000u64,
        "returnedChars": 3489u64,
        "nextOffset": null,
        "truncated": false
    });
    // nextOffset serializes only when present, matching the other
    // pagination breadcrumbs.
    let mut expected = value.clone();
    expected.as_object_mut().unwrap().remove("nextOffset");
    let tool = tool_result_with_details("get_search_content", value);
    let Some(ToolResultDetails::GetSearchContent(GetSearchContentDetails::SearchSlice(details))) =
        tool.details
    else {
        panic!("expected search-slice details")
    };
    assert_eq!(serde_json::to_value(details).unwrap(), expected);

    // Mid-slice continuations carry a populated nextOffset.
    let mut continuation = expected.as_object().unwrap().clone();
    continuation.insert("nextOffset".into(), 100000u64.into());
    continuation.insert("truncated".into(), true.into());
    let Some(ToolResultDetails::GetSearchContent(GetSearchContentDetails::SearchSlice(details))) =
        tool_result_with_details("get_search_content", Value::Object(continuation)).details
    else {
        panic!("expected search-slice details")
    };
    assert_eq!(details.next_offset, Some(100000));
    assert!(details.truncated);
}

// The stored-search slice path reports invalid offset/limit arguments
// beside the error message; those bounds must not be dropped.
#[test]
fn get_search_content_tool_result_accepts_error_details_with_argument_bounds() {
    let tool = tool_result_with_details(
        "get_search_content",
        json!({"error": "Invalid limit", "limit": 0u64, "maxLimit": 20000u64}),
    );
    let Some(ToolResultDetails::GetSearchContent(GetSearchContentDetails::Error(details))) =
        tool.details
    else {
        panic!("expected error details")
    };
    assert_eq!(details.error, "Invalid limit");
    assert_eq!(details.limit, Some(0));
    assert_eq!(details.max_limit, Some(20000));
    assert!(details.offset.is_none());
    assert!(details.content_length.is_none());
}

// Pins the strict-variant invariant of GetSearchContentDetails: a payload
// that mixes success fields with the error field must not be silently
// accepted by either inner variant. Both inner structs use
// `deny_unknown_fields`, so the untagged enum has no valid match.
#[test]
fn get_search_content_tool_result_rejects_mixed_success_and_error_details() {
    assert_parse_error_contains_any(
        "rejects mixed get_search_content details",
        tool_result_message_json(
            "get_search_content",
            vec![json!({"type": "text", "text": "ambiguous"})],
            false,
            Some(json!({
                "url": "https://example.com",
                "title": "Example",
                "contentLength": 4096u64,
                "error": "URL not found",
            })),
        ),
        &["did not match any variant", "unknown field", "error"],
    );
}

// Pins that GetSearchContentErrorDetails honors the project-wide
// `deny_unknown_fields` strictness contract so a future protocol
// extension surfaces as a loud parse error rather than silently dropping
// fields.
#[test]
fn get_search_content_tool_result_rejects_unknown_error_detail_field() {
    assert_parse_error_contains_any(
        "rejects unknown get_search_content error detail field",
        tool_result_message_json(
            "get_search_content",
            vec![json!({"type": "text", "text": "URL not found"})],
            false,
            Some(json!({
                "error": "URL not found",
                "code": "not_found",
            })),
        ),
        &["did not match any variant", "unknown field", "code"],
    );
}

// Bash is the only currently-modeled tool whose lean-ctx breadcrumb can be
// just `{compression}` with no path or pattern discriminator.
#[test]
fn bash_tool_result_accepts_compression_only_lean_ctx_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "bash",
        vec![json!({"type": "text", "text": "compressed output"})],
        false,
        Some(json!({
            "compression": {"originalTokens": 5000, "compressedTokens": 1500, "percentSaved": 70}
        })),
    ));
    let Some(ToolResultDetails::Bash(details)) = tool_result.details else {
        panic!("expected Bash details")
    };
    let compression = details.compression.expect("expected compression");
    assert_eq!(compression.original_tokens, 5000);
    assert_eq!(compression.compressed_tokens, 1500);
    assert_eq!(compression.percent_saved, 70);
    assert!(details.full_output_path.is_none());
    assert!(details.truncation.is_none());
}

#[test]
fn bash_tool_result_accepts_lean_ctx_compression_with_full_output_path() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "bash",
        vec![json!({"type": "text", "text": "compressed output"})],
        false,
        Some(json!({
            "fullOutputPath": "/tmp/bash-output.log",
            "compression": {"originalTokens": 5000, "compressedTokens": 1500, "percentSaved": 70}
        })),
    ));
    let Some(ToolResultDetails::Bash(details)) = tool_result.details else {
        panic!("expected Bash details")
    };
    let compression = details.compression.expect("expected compression");
    assert_eq!(compression.original_tokens, 5000);
    assert_eq!(compression.compressed_tokens, 1500);
    assert_eq!(compression.percent_saved, 70);
    assert_eq!(
        details.full_output_path,
        Some(PathBuf::from("/tmp/bash-output.log"))
    );
    assert!(details.truncation.is_none());
}

#[test]
fn read_tool_result_accepts_lean_ctx_only() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "read",
        vec![json!({"type": "text", "text": "lean-ctx wrapped read"})],
        false,
        Some(json!({
            "path": "src/lib.rs",
            "source": "lean-ctx",
            "mode": "full",
            "lines": 123,
            "compression": {"originalTokens": 800, "compressedTokens": 600, "percentSaved": 25}
        })),
    ));
    let Some(ToolResultDetails::Read(details)) = tool_result.details else {
        panic!("expected Read details")
    };
    assert!(details.truncation.is_none());
    assert_eq!(details.path, Some(PathBuf::from("src/lib.rs")));
    assert_eq!(details.source, Some(ToolResultSource::LeanCtx));
    assert_eq!(details.mode.as_deref(), Some("full"));
    assert_eq!(details.lines, Some(123));
    assert!(details.compression.is_some());
}

#[test]
fn read_tool_result_accepts_pattern_caps() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "read",
        vec![json!({"type": "text", "text": "pattern-limited read"})],
        false,
        Some(json!({"matchLimitReached": 50, "linesTruncated": true})),
    ));
    let Some(ToolResultDetails::Read(details)) = tool_result.details else {
        panic!("expected Read details")
    };
    assert_eq!(details.match_limit_reached, Some(50));
    assert_eq!(details.lines_truncated, Some(true));
    assert!(details.path.is_none());
    assert!(details.compression.is_none());
}

#[test]
fn ask_user_tool_result_accepts_freeform_response() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "ask_user",
        vec![json!({"type": "text", "text": "User typed: hello"})],
        false,
        Some(json!({
            "question": "What's your favorite editor?",
            "context": "Tooling preference",
            "options": [{"title": "neovim"}, {"title": "emacs"}],
            "response": {"kind": "freeform", "text": "helix"},
            "cancelled": false
        })),
    ));
    let Some(ToolResultDetails::AskUser(AskUserDetails::Single(details))) = tool_result.details
    else {
        panic!("expected single AskUser details")
    };
    match details.response {
        Some(AskUserResponse::Freeform { text }) => assert_eq!(text, "helix"),
        other => panic!("expected freeform response, got {other:?}"),
    }
}

// `ToolResultMessage` routes known tool names explicitly, so enum ordering
// only matters when `ToolResultDetails` is deserialized directly by shape.
// This pins the Grep-vs-Read overlap on `{matchLimitReached, linesTruncated}`.
#[test]
fn bare_limit_shape_lands_in_grep_during_direct_details_deserialization() {
    let details: ToolResultDetails =
        serde_json::from_value(json!({"matchLimitReached": 50, "linesTruncated": true}))
            .expect("expected direct ToolResultDetails parse");
    assert!(matches!(details, ToolResultDetails::Grep(_)));
}

#[test]
fn ctx_cache_tool_call_keeps_declared_name() {
    let tool_call = parse_tool_call(
        "ctx_cache",
        json!({
            "action": "invalidate",
            "path": "crates/moriarty/src/api_pricing/analyzer_tests.rs"
        }),
    );

    assert_eq!(tool_call.name(), "ctx_cache");
}

#[test]
fn git_read_only_tool_calls_keep_declared_names() {
    for tool_name in [
        "git_read_only_diff",
        "git_read_only_log",
        "git_read_only_show",
        "git_read_only_status",
    ] {
        let tool_call = parse_tool_call(tool_name, json!({"project_dir": "/tmp/repo", "args": []}));
        assert_eq!(tool_call.name(), tool_name);
    }
}

#[test]
fn hermes_memory_tool_calls_keep_declared_names() {
    for tool_name in ["memory", "memory_search", "session_search", "skill"] {
        let tool_call = parse_tool_call(tool_name, json!({"query": "auth"}));
        assert_eq!(tool_call.name(), tool_name);
    }
}

#[test]
fn pi_lens_tool_calls_keep_declared_names() {
    for tool_name in [
        "ast_grep_search",
        "ast_grep_replace",
        "lsp_diagnostics",
        "lsp_navigation",
    ] {
        let tool_call = parse_tool_call(tool_name, json!({"path": "src/main.rs"}));
        assert_eq!(tool_call.name(), tool_name);
    }
}

#[test]
fn git_read_only_tool_call_preserves_raw_snake_case_arguments() {
    let raw_arguments = json!({
        "project_dir": "/tmp/repo",
        "args": ["--oneline", "-n", "5"]
    });
    let tool_call = parse_tool_call("git_read_only_log", raw_arguments.clone());

    assert_eq!(tool_call.name(), "git_read_only_log");
    assert_eq!(
        serde_json::to_value(&tool_call.arguments).expect("serialize raw arguments"),
        raw_arguments
    );
}

#[test]
fn custom_plannotator_accepts_snapshot_saved_state() {
    match parse_custom_payload(
        "plannotator",
        json!({
            "phase": "planning",
            "savedState": {
                "activeTools": ["read", "bash"],
                "model": {"provider": "anthropic", "id": "claude-opus-4-6"},
                "thinkingLevel": "medium"
            }
        }),
    ) {
        CustomPayload::Plannotator(details) => {
            let Some(PlannotatorSavedState::Snapshot(snapshot)) = details.saved_state else {
                panic!("expected snapshot saved_state")
            };
            assert_eq!(
                snapshot.active_tools,
                vec!["read".to_string(), "bash".to_string()]
            );
            assert_eq!(snapshot.model.provider, Provider::Anthropic);
            assert_eq!(snapshot.model.id, "claude-opus-4-6");
            assert_eq!(snapshot.thinking_level, ThinkingLevel::Medium);
        }
        other => panic!("expected Plannotator, got {other:?}"),
    }
}

#[test]
fn custom_plannotator_accepts_snapshot_saved_state_with_minimal_thinking() {
    match parse_custom_payload(
        "plannotator",
        json!({
            "phase": "planning",
            "savedState": {
                "activeTools": ["read"],
                "model": {"provider": "openai", "id": "gpt-5.5"},
                "thinkingLevel": "minimal"
            }
        }),
    ) {
        CustomPayload::Plannotator(details) => {
            let Some(PlannotatorSavedState::Snapshot(snapshot)) = details.saved_state else {
                panic!("expected snapshot saved_state")
            };
            assert_eq!(snapshot.active_tools, vec!["read".to_string()]);
            assert_eq!(snapshot.model.provider, Provider::OpenAi);
            assert_eq!(snapshot.model.id, "gpt-5.5");
            assert_eq!(snapshot.thinking_level, ThinkingLevel::Minimal);
        }
        other => panic!("expected Plannotator, got {other:?}"),
    }
}

#[test]
fn custom_plannotator_accepts_snapshot_saved_state_with_openrouter() {
    match parse_custom_payload(
        "plannotator",
        json!({
            "phase": "planning",
            "savedState": {
                "activeTools": ["read", "bash"],
                "model": {"provider": "openrouter", "id": "openai/gpt-5.4"},
                "thinkingLevel": "medium"
            }
        }),
    ) {
        CustomPayload::Plannotator(details) => {
            let Some(PlannotatorSavedState::Snapshot(snapshot)) = details.saved_state else {
                panic!("expected snapshot saved_state")
            };
            assert_eq!(
                snapshot.active_tools,
                vec!["read".to_string(), "bash".to_string()]
            );
            assert_eq!(snapshot.model.provider, Provider::OpenRouter);
            assert_eq!(snapshot.model.id, "openai/gpt-5.4");
            assert_eq!(snapshot.thinking_level, ThinkingLevel::Medium);
        }
        other => panic!("expected Plannotator, got {other:?}"),
    }
}

#[test]
fn custom_plannotator_accepts_snapshot_saved_state_with_pi_lens_tools() {
    match parse_custom_payload(
        "plannotator",
        json!({
            "phase": "planning",
            "savedState": {
                "activeTools": [
                    "read",
                    "ast_grep_search",
                    "ast_grep_replace",
                    "lsp_diagnostics",
                    "lsp_navigation"
                ],
                "model": {"provider": "anthropic", "id": "claude-sonnet-4-5"},
                "thinkingLevel": "high"
            }
        }),
    ) {
        CustomPayload::Plannotator(details) => {
            let Some(PlannotatorSavedState::Snapshot(snapshot)) = details.saved_state else {
                panic!("expected snapshot saved_state")
            };
            assert_eq!(
                snapshot.active_tools,
                vec![
                    "read".to_string(),
                    "ast_grep_search".to_string(),
                    "ast_grep_replace".to_string(),
                    "lsp_diagnostics".to_string(),
                    "lsp_navigation".to_string(),
                ]
            );
            assert_eq!(snapshot.model.provider, Provider::Anthropic);
            assert_eq!(snapshot.model.id, "claude-sonnet-4-5");
            assert_eq!(snapshot.thinking_level, ThinkingLevel::High);
        }
        other => panic!("expected Plannotator, got {other:?}"),
    }
}

#[test]
fn custom_plannotator_accepts_snapshot_saved_state_without_active_tools() {
    match parse_custom_payload(
        "plannotator",
        json!({
            "phase": "planning",
            "lastSubmittedPath": null,
            "savedState": {
                "model": {"provider": "openrouter", "id": "anthropic/claude-fable-5"},
                "thinkingLevel": "xhigh"
            },
            "phaseAddedTools": ["grep", "find", "ls", "plannotator_submit_plan"]
        }),
    ) {
        CustomPayload::Plannotator(details) => {
            let Some(PlannotatorSavedState::Snapshot(snapshot)) = details.saved_state else {
                panic!("expected snapshot saved_state")
            };
            assert!(snapshot.active_tools.is_empty());
            assert_eq!(snapshot.model.provider, Provider::OpenRouter);
            assert_eq!(snapshot.model.id, "anthropic/claude-fable-5");
            assert_eq!(snapshot.thinking_level, ThinkingLevel::Xhigh);
            assert_eq!(
                details.phase_added_tools,
                vec![
                    "grep".to_string(),
                    "find".to_string(),
                    "ls".to_string(),
                    "plannotator_submit_plan".to_string()
                ]
            );
        }
        other => panic!("expected Plannotator, got {other:?}"),
    }
}

#[test]
fn custom_message_subagent_notify_has_no_details() {
    assert!(matches!(
        parse_custom_message_payload("Background task failed: timeout", "subagent-notify", None,),
        CustomMessagePayload::SubagentNotify
    ));
}

#[test]
fn custom_message_subagent_notify_rejects_details() {
    assert_parse_error_contains_any(
        "subagent-notify rejects details",
        custom_message_json(
            "Background task failed: timeout",
            "subagent-notify",
            Some(json!({"unexpected": true})),
        ),
        &[
            "unknown variant",
            "did not match any variant",
            "subagent-notify",
        ],
    );
}

#[test]
fn custom_message_web_search_content_ready_has_no_details() {
    assert!(matches!(
        parse_custom_message_payload(
            "Content fetched for 50/51 URLs [abc123]. Full page content now available.",
            "web-search-content-ready",
            None,
        ),
        CustomMessagePayload::WebSearchContentReady
    ));
}

#[test]
fn custom_message_web_search_content_ready_rejects_details() {
    assert_parse_error_contains_any(
        "web-search-content-ready rejects details",
        custom_message_json(
            "Content fetched for 50/51 URLs [abc123].",
            "web-search-content-ready",
            Some(json!({"unexpected": true})),
        ),
        &[
            "unknown variant",
            "did not match any variant",
            "web-search-content-ready",
        ],
    );
}

#[test]
fn custom_message_firstpick_session_summary_rpc() {
    match parse_custom_message_payload(
        "",
        "firstpick:session-summary-rpc",
        Some(json!({
            "version": 1,
            "kind": "state",
            "sessionId": "01a07a0e-b676-715a-90cb-17b0a5b3d6d5",
            "configured": false,
            "enabled": false,
            "durable": true,
        })),
    ) {
        CustomMessagePayload::FirstPickSessionSummaryRpc(details) => {
            assert_eq!(details.version, 1);
            assert_eq!(details.kind, "state");
            assert_eq!(details.session_id, "01a07a0e-b676-715a-90cb-17b0a5b3d6d5");
            assert!(!details.configured);
            assert!(!details.enabled);
            assert!(details.durable);
        }
        other => panic!("expected FirstPickSessionSummaryRpc, got {other:?}"),
    }
}

#[test]
fn custom_message_shepard_assignment_has_no_details() {
    // Pinned from a production line (the parse failure that motivated the
    // variant): shepard live-test assignments carry only outer `content`.
    assert!(matches!(
        parse_custom_message_payload(
            "Perform this one live test: ...",
            "shepard-assignment",
            None,
        ),
        CustomMessagePayload::ShepardAssignment
    ));
}

#[test]
fn custom_message_shepard_roster_has_no_details() {
    // Pinned from a production line (the parse failure that motivated the
    // variant): shepard roster announcements carry only outer `content`.
    assert!(matches!(
        parse_custom_message_payload(
            "Delegation records: /home/brendan/.pi/agent/shepard/<session>\n0 runs.",
            "shepard-roster",
            None,
        ),
        CustomMessagePayload::ShepardRoster
    ));
}

#[test]
fn custom_message_shepard_completion_reminder_has_no_details() {
    // Pinned from a production line (the parse failure that motivated the
    // variant): the completion reminder carries only outer `content`.
    assert!(matches!(
        parse_custom_message_payload(
            "Submit your final text response using shepard_complete.",
            "shepard-completion-reminder",
            None,
        ),
        CustomMessagePayload::ShepardCompletionReminder
    ));
}

#[test]
fn shepard_receipts_parse_strictly() {
    assert!(matches!(
        tool_result_with_details("shepard_complete", json!({})).details,
        Some(ToolResultDetails::Empty(_))
    ));
    for (name, details) in [
        (
            "shepard_start",
            json!({"ok":true,"subagentId":"child","runId":"run","status":"queued"}),
        ),
        ("shepard_complete", json!({"ok":true,"runId":"run"})),
        ("shepard_start", json!({"taskId":"task"})),
        (
            "shepard_complete",
            json!({"taskId":"task","status":"completed"}),
        ),
        (
            "shepard_start",
            json!({"ok":false,"error":{"code":"runtime_error","message":"failed"}}),
        ),
    ] {
        let tool = tool_result_with_details(name, details.clone());
        let Some(ToolResultDetails::ShepardReceipt(receipt)) = tool.details else {
            panic!("expected receipt")
        };
        assert_eq!(serde_json::to_value(receipt).unwrap(), details);
    }
    for invalid in [
        json!({"ok":true,"runId":"run","unexpected":true}),
        json!({"ok":true,"subagentId":"child"}),
        json!({"ok":true,"runId":"run","error":{"code":"runtime_error","message":"failed"}}),
    ] {
        let error = serde_json::from_value::<ShepardReceipt>(invalid).unwrap_err();
        assert!(error.to_string().contains("untagged enum ShepardReceipt"));
    }
}

fn shepard_inspection_run_json() -> Value {
    // Populated completed shape so the optional observation fields, the
    // nested pending-question and notice structs, and the completion result
    // are pinned by a round-trip, not only by production lines.
    json!({
        "kind": "agent",
        "parentSessionId": SESSION_ID,
        "subagentId": "7410072a-9a92-4e2d-9fdb-89e1348c7698",
        "runId": "7498a03c-8a6e-4ff3-92fa-8e528e8cfe82",
        "contract": {
            "name": "stage1-reader",
            "configuration": {"model": {"provider": "openrouter", "id": "z-ai/glm-5.3-flash"}, "tools": ["read"]},
            "outputSchema": {"type": "string"},
            "revision": "a00819f94d40a623"
        },
        "prompt": "Bounded read-only control proof.",
        "cwd": "/home/brendan/src/pi-shepard",
        "createdAt": "2026-10-16T17:21:51.780Z",
        "updatedAt": "2026-10-16T17:21:51.906Z",
        "pendingPermissions": ["bash"],
        "observationError": {"code": "busy", "message": "native observation unavailable"},
        "pendingQuestion": {"questionId": "question", "question": "LIVE_CTRL_GATE_ONE"},
        "controls": [{"controlId": "control", "operation": "interrupt", "state": "requested"}],
        "notices": [{
            "noticeId": "notice",
            "timestamp": "2026-10-16T17:21:52.123Z",
            "error": {"code": "runtime_error", "message": "notice"}
        }],
        "status": "completed",
        "result": {"answer": "done"}
    })
}

// Pinned from production lines (the parse failures that motivated these
// variants): shepard_ask answers and shepard_wait timeout rows were
// previously unrouted, so every such tool result failed to parse.

/// Per-union success payloads shared by the round-trip and rejection tests.
fn shepard_success_payload(tool: &str) -> Value {
    match tool {
        "shepard_ask" => json!({
            "ok": true,
            "questionId": "7498a03c-8a6e-4ff3-92fa-8e528e8cfe82/6811fc3f-ea58-4422-806f-2825188eeb29",
            "answer": "Proceed to LIVE_CTRL_GATE_TWO; keep work unfinished."
        }),
        "shepard_wait" => json!({
            "ok": true,
            "reason": "timeout",
            "runs": [shepard_inspection_run_json()]
        }),
        "shepard_reply" => json!({
            "ok": true,
            "questionId": "question",
            "subagentId": "child",
            "runId": "run",
            "accepted": true
        }),
        "shepard_send" => json!({
            "ok": true,
            "messageId": "message",
            "runId": "run",
            "disposition": "queued"
        }),
        "shepard_send_task" => json!({"taskId": "task", "submitted": true}),
        "shepard_reply_task" => json!({
            "taskId": "task",
            "questionId": "question",
            "replied": true
        }),
        "shepard_inspect_task" => json!({"taskId": "task", "status": "completed"}),
        "shepard_inspect" => json!({"ok": true, "run": shepard_inspection_run_json()}),
        "shepard_interrupt" => json!({
            "ok": true,
            "subagentId": "7410072a-9a92-4e2d-9fdb-89e1348c7698",
            "runId": "7498a03c-8a6e-4ff3-92fa-8e528e8cfe82",
            "controlId": "b9671b25",
            "state": "requested"
        }),
        _ => unreachable!("unknown shepard tool {tool}"),
    }
}

#[test]
fn shepard_ask_results_parse_strictly() {
    assert_shepard_round_trip::<ShepardAskDetails>(
        "shepard_ask",
        shepard_success_payload("shepard_ask"),
        "ask answer",
    );
    assert_shepard_round_trip::<ShepardAskDetails>(
        "shepard_ask",
        json!({
            "taskId": "task",
            "questionId": "question",
            "reply": "reply",
            "postTask": false
        }),
        "task ask reply",
    );
}

/// Pinned from production lines (the parse failures that motivated the
/// variants): the shepard task protocol reports progress and completion
/// with task ids instead of the older run receipts.
#[test]
fn shepard_task_protocol_results_parse_strictly() {
    assert_shepard_round_trip::<ShepardProgressDetails>(
        "shepard_progress",
        json!({"taskId": "task", "postTask": true}),
        "task progress",
    );
    // A snapshot without its task identity cannot be mistaken for one, which
    // is what keeps the opaque task shape out of the untagged global union.
    assert!(serde_json::from_value::<ShepardTaskSnapshot>(json!({"status":"running"})).is_err());
}

/// Routes a shared failure receipt through each tool name and asserts the
/// union's `Failed` variant; these arms have no production pin yet, so a
/// routing mistake would otherwise ship silently.
macro_rules! assert_failed_receipt {
    ($tool:literal, $outer:ident, $inner:ident) => {
        let tool = tool_result_with_details(
            $tool,
            json!({"ok": false, "error": {"code": "busy", "message": "failed"}}),
        );
        assert!(
            matches!(tool.details, Some(ToolResultDetails::$outer($inner::Failed { .. }))),
            $tool
        );
    };
}

#[test]
fn shepard_failure_receipts_route_to_failed_variants() {
    // Failures keep whichever known ids were resolvable.
    let failed_reply = tool_result_with_details(
        "shepard_reply",
        json!({
            "ok": false,
            "error": {"code": "question_closed", "message": "failed"},
            "questionId": "q"
        }),
    );
    let Some(ToolResultDetails::ShepardReply(details)) = failed_reply.details else {
        panic!("expected reply failure")
    };
    let ShepardReplyDetails::Failed {
        question_id: Some(ref question_id),
        ..
    } = details
    else {
        panic!("expected populated question id")
    };
    assert_eq!(question_id, "q");

    assert_failed_receipt!("shepard_ask", ShepardAsk, ShepardAskDetails);
    assert_failed_receipt!("shepard_wait", ShepardWait, ShepardWaitDetails);
    assert_failed_receipt!("shepard_reply", ShepardReply, ShepardReplyDetails);
    assert_failed_receipt!("shepard_send", ShepardSend, ShepardSendDetails);
    assert_failed_receipt!("shepard_inspect", ShepardInspect, ShepardInspectDetails);
    assert_failed_receipt!(
        "shepard_interrupt",
        ShepardInterrupt,
        ShepardInterruptDetails
    );
}

#[test]
fn shepard_wait_rows_parse_strictly() {
    let wait_value = shepard_success_payload("shepard_wait");
    let wait = tool_result_with_details("shepard_wait", wait_value.clone());
    let Some(ToolResultDetails::ShepardWait(details)) = wait.details else {
        panic!("expected shepard_wait row")
    };
    let ShepardWaitDetails::Waited { reason, runs, .. } = details else {
        panic!("expected waited receipt")
    };
    assert_eq!(reason, ShepardWaitReason::Timeout);
    assert_eq!(serde_json::to_value(runs).unwrap(), wait_value["runs"]);
}

/// Pinned from a production line (the parse failure that motivated the
/// variant): the task protocol pairs a wake reason with opaque task
/// snapshots, not run inspections.
#[test]
fn shepard_task_wait_parses_opaque_snapshots() {
    let mut task = shepard_task_snapshot_json();
    task.as_object_mut().unwrap().extend(
        json!({
            "status":"running",
            "activity":"waiting_for_parent",
            "connection":"connected",
            "questions":[{
                "taskId":"a5a04a2f-d13b-4bd6-a04d-4e94c94fb0bf",
                "questionId":"question",
                "question":"Smoke ready",
                "postTask":false,
                "state":"pending"
            }],
            "paneId":"w9:p18",
            "paneOpen":true,
            "sessionFile":"/home/brendan/.pi/agent/sessions/child.jsonl"
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    assert_shepard_round_trip::<ShepardWaitDetails>(
        "shepard_wait",
        json!({"reason":"question","tasks":[task]}),
        "task wait",
    );
}

#[test]
fn shepard_wait_unavailable_rows_parse_strictly() {
    // Per-run inspection failures keep only the run id.
    let wait = tool_result_with_details(
        "shepard_wait",
        json!({
            "ok": true,
            "reason": "finished",
            "runs": [{"runId": "run", "error": {"code": "not_found", "message": "gone"}}]
        }),
    );
    let Some(ToolResultDetails::ShepardWait(details)) = wait.details else {
        panic!("expected shepard_wait row")
    };
    let ShepardWaitDetails::Waited { runs, .. } = details else {
        panic!("expected waited receipt")
    };
    assert!(matches!(runs.as_slice(), [ShepardWaitRun::Unavailable(_)]));
}

// Success shapes without production pins yet; the round-trip helper pins
// each tool's routing arm and its serialization.
#[test]
fn remaining_shepard_tool_results_parse_strictly() {
    assert_shepard_round_trip::<ShepardReplyDetails>(
        "shepard_reply",
        shepard_success_payload("shepard_reply"),
        "reply acceptance",
    );
    assert_shepard_round_trip::<ShepardSendDetails>(
        "shepard_send",
        shepard_success_payload("shepard_send"),
        "send queued",
    );
    assert_shepard_round_trip::<ShepardInspectDetails>(
        "shepard_inspect",
        shepard_success_payload("shepard_inspect"),
        "inspect run",
    );
    // Task-protocol acknowledgements: same tools, task ids instead of runs.
    assert_shepard_round_trip::<ShepardSendDetails>(
        "shepard_send",
        shepard_success_payload("shepard_send_task"),
        "task send submitted",
    );
    assert_shepard_round_trip::<ShepardReplyDetails>(
        "shepard_reply",
        shepard_success_payload("shepard_reply_task"),
        "task reply replied",
    );
    assert_shepard_round_trip::<ShepardInspectDetails>(
        "shepard_inspect",
        shepard_success_payload("shepard_inspect_task"),
        "inspect task snapshot",
    );
    assert_shepard_round_trip::<ShepardInterruptDetails>(
        "shepard_interrupt",
        shepard_success_payload("shepard_interrupt"),
        "interrupt requested",
    );
    assert_shepard_round_trip::<ShepardInterruptDetails>(
        "shepard_stop",
        json!({"ok": true, "subagentId": "child", "runId": "run", "state": "already_finished"}),
        "stop already finished",
    );
}

// Each new union must reject mixed success+error and unknown-field
// payloads. The mixed payload pins that the Failed variant cannot absorb a
// success sibling; the complete-success-plus-unknown-key payload pins
// `deny_unknown_fields` itself — every required field is present, so only
// the unknown-key rejection can make it fail.
macro_rules! assert_rejects_mixed_and_unknown {
    ($ty:ty, $success:expr) => {{
        // The Failed variant must not absorb a success sibling.
        let mixed = json!({
            "ok": true,
            "answer": "answer",
            "error": {"code": "busy", "message": "failed"}
        });
        assert!(serde_json::from_value::<$ty>(mixed).is_err(), stringify!($ty));

        // With every required field present, only `deny_unknown_fields`
        // can reject the injected unknown key.
        let mut success = $success;
        success
            .as_object_mut()
            .unwrap()
            .insert("unexpected".into(), true.into());
        assert!(serde_json::from_value::<$ty>(success).is_err(), stringify!($ty));
    }};
}

#[test]
fn new_shepard_unions_reject_mixed_and_unknown_payloads() {
    assert_rejects_mixed_and_unknown!(ShepardAskDetails, shepard_success_payload("shepard_ask"));
    assert_rejects_mixed_and_unknown!(ShepardWaitDetails, shepard_success_payload("shepard_wait"));
    assert_rejects_mixed_and_unknown!(
        ShepardReplyDetails,
        shepard_success_payload("shepard_reply")
    );
    assert_rejects_mixed_and_unknown!(ShepardSendDetails, shepard_success_payload("shepard_send"));
    assert_rejects_mixed_and_unknown!(
        ShepardInspectDetails,
        shepard_success_payload("shepard_inspect")
    );
    assert_rejects_mixed_and_unknown!(
        ShepardInterruptDetails,
        shepard_success_payload("shepard_interrupt")
    );
}

#[test]
fn native_shepard_assignment_parse() {
    let parsed = parse_custom_message_payload(
        "Read README.md",
        "shepard.assignment",
        Some(json!({
            "parentSessionId":SESSION_ID,"subagentId":"child","runId":"run","messageId":"message"
        })),
    );
    let CustomMessagePayload::ShepardAssignmentV1(assignment) = parsed else {
        panic!("expected assignment")
    };
    assert_eq!(assignment.message_id, "message");
}

#[test]
fn shepard_contact_tool_results_parse() {
    for tool_name in ["shepard_contact", "shepard_contact_parent"] {
        let tool_result = tool_result_with_details(tool_name, json!({"id": SHEPARD_EVENT_ID}));
        let Some(ToolResultDetails::ShepardContact(details)) = tool_result.details else {
            panic!("expected ShepardContact details for {tool_name}")
        };
        assert_eq!(details.id, SHEPARD_EVENT_ID);
    }
}

#[test]
fn shepard_opaque_listing_tool_results_parse() {
    let catalog = json!({"agents": [], "workflows": [], "diagnostics": []});
    let Some(ToolResultDetails::ShepardCatalog(blob)) =
        tool_result_with_details("shepard_catalog", catalog.clone()).details
    else {
        panic!("expected ShepardCatalog details")
    };
    assert_eq!(blob.0, catalog);

    let tasks = json!({"tasks": [{"taskId": "t1"}]});
    let Some(ToolResultDetails::ShepardTaskList(blob)) =
        tool_result_with_details("shepard_list", tasks.clone()).details
    else {
        panic!("expected ShepardTaskList details")
    };
    assert_eq!(blob.0, tasks);
}

#[test]
fn custom_shepard_seen_parses() {
    assert!(matches!(
        parse_custom_payload("shepard-seen", json!({"id": SHEPARD_EVENT_ID})),
        CustomPayload::ShepardSeen(_)
    ));
}

#[test]
fn custom_rpiv_todo_snapshot_parses() {
    let payload = parse_custom_payload(
        "rpiv-todo-snapshot",
        json!({
            "action": "create",
            "params": {"action": "create", "subject": "Do the thing", "status": "pending"},
            "tasks": [{"id": 1, "subject": "Do the thing", "status": "pending"}],
            "nextId": 2
        }),
    );
    let CustomPayload::RpivTodoSnapshot(details) = payload else {
        panic!("expected RpivTodoSnapshot")
    };
    assert_eq!(details.action, "create");
    assert_eq!(details.next_id, 2);
    assert_eq!(details.tasks.len(), 1);
}

#[test]
fn custom_mode_markers_parse() {
    let CustomPayload::PiModalMode(pi_modal) =
        parse_custom_payload("pi-modal:mode", json!({"id": "oversight"}))
    else {
        panic!("expected PiModalMode")
    };
    assert_eq!(pi_modal.id, "oversight");

    let CustomPayload::PonytailMode(ponytail) =
        parse_custom_payload("ponytail-mode", json!({"mode": "off"}))
    else {
        panic!("expected PonytailMode")
    };
    assert_eq!(ponytail.mode, "off");
}

#[test]
fn custom_message_shepard_reminder_has_no_details() {
    assert!(matches!(
        parse_custom_message_payload("Delegated tasks: 6.", "shepard.reminder", None),
        CustomMessagePayload::ShepardReminder
    ));
}

#[test]
fn custom_message_shepard_event_parses() {
    assert!(matches!(
        parse_custom_message_payload(
            "Shepard progress\nRun ID (id): 76ab74cd",
            "shepard-event",
            Some(json!({"id": SHEPARD_EVENT_ID})),
        ),
        CustomMessagePayload::ShepardEvent(_)
    ));
}

#[test]
fn custom_firstpick_session_summary_name_provenance() {
    match parse_custom_payload(
        "firstpick:session-summary-name-provenance",
        json!({"version": 1, "explicit": true}),
    ) {
        CustomPayload::FirstPickSessionSummaryNameProvenance(data) => {
            assert_eq!(data.version, 1);
            assert!(data.explicit);
        }
        other => panic!("expected FirstPickSessionSummaryNameProvenance, got {other:?}"),
    }
}

#[test]
fn custom_webui_subagent_retained_runs_v1() {
    match parse_custom_payload(
        "webui-subagent-retained-runs-v1",
        json!({
            "version": 1,
            "runs": [{
                "id": "421d8070-5e9f-46c7-8797-d4c0de6ad629",
                "source": "async",
                "mode": "single",
                "status": "done",
                "startedAt": 1788753616488u64,
                "endedAt": 1788753643609u64,
                "agents": [],
            }, {
                "id": "0d2a7f60-0000-4000-8000-000000000001",
                "source": "async",
                "mode": "single",
                "status": "running",
                "startedAt": 1788753616489u64,
                "endedAt": 1788753643610u64,
                "agents": [{"agentId": "a1", "label": "worker"}],
            }],
        }),
    ) {
        CustomPayload::WebuiSubagentRetainedRuns(data) => {
            assert_eq!(data.version, 1);
            assert_eq!(data.runs.len(), 2);
            assert!(data.runs[0].agents.is_empty());
            assert_eq!(
                data.runs[1].agents,
                vec![JsonBlob(json!({"agentId": "a1", "label": "worker"}))]
            );
            let run = &data.runs[0];
            assert_eq!(run.id, "421d8070-5e9f-46c7-8797-d4c0de6ad629");
            assert_eq!(run.source, "async");
            assert_eq!(run.mode, "single");
            assert_eq!(run.status, "done");
            assert_eq!(run.started_at, 1788753616488);
            assert_eq!(run.ended_at, 1788753643609);
            assert!(run.agents.is_empty());
        }
        other => panic!("expected WebuiSubagentRetainedRuns, got {other:?}"),
    }
}

#[test]
fn custom_message_subagent_compaction_resume_has_no_details() {
    assert!(matches!(
        parse_custom_message_payload(
            "Compaction is complete. Resume the parent task now; background subagent results will arrive separately when ready.",
            "subagent-compaction-resume",
            None,
        ),
        CustomMessagePayload::SubagentCompactionResume
    ));
}

#[test]
fn custom_message_intercom_message() {
    let payload = parse_custom_message_payload(
        "subagent needs attention",
        "intercom_message",
        Some(json!({
            "from": {
                "id": "subagent-control",
                "name": "subagent-control",
                "cwd": "/Users/brendan/src/hydrogen-cloud",
                "model": "subagent-control",
                "pid": 78321,
                "startedAt": 1778087846388_i64,
                "lastActivity": 1778087846388_i64,
                "status": "needs_attention"
            },
            "message": {
                "id": "0fde0e5d-9914-4cc0-b203-54dedc736a3c",
                "timestamp": 1778087846388_i64,
                "content": { "text": "subagent needs attention" }
            },
            "replyCommand": "intercom({ action: \"reply\", message: \"...\" })",
            "bodyText": "subagent needs attention"
        })),
    );

    let CustomMessagePayload::IntercomMessage(details) = payload else {
        panic!("expected IntercomMessage payload")
    };
    assert_eq!(
        details.from.0,
        json!({
            "id": "subagent-control",
            "name": "subagent-control",
            "cwd": "/Users/brendan/src/hydrogen-cloud",
            "model": "subagent-control",
            "pid": 78321,
            "startedAt": 1778087846388_i64,
            "lastActivity": 1778087846388_i64,
            "status": "needs_attention"
        })
    );
    assert_eq!(
        details.message.0,
        json!({
            "id": "0fde0e5d-9914-4cc0-b203-54dedc736a3c",
            "timestamp": 1778087846388_i64,
            "content": { "text": "subagent needs attention" }
        })
    );
    assert_eq!(
        details.reply_command.as_deref(),
        Some("intercom({ action: \"reply\", message: \"...\" })")
    );
    assert_eq!(details.body_text, "subagent needs attention");
}

#[test]
fn custom_message_subagent_control_notice_accepts_needs_attention_event() {
    match parse_custom_message_payload(
        "Subagent needs attention: documentation-reviewer",
        "subagent_control_notice",
        Some(json!({
            "event": {
                "type": "needs_attention",
                "from": "active_long_running",
                "to": "needs_attention",
                "ts": 1777921594147_u64,
                "runId": "8784581c",
                "agent": "documentation-reviewer",
                "index": 2,
                "message": "documentation-reviewer needs attention (no observed activity for 60s)",
                "reason": "idle",
                "turns": 12,
                "tokens": 71740,
                "toolCount": 54,
                "currentPath": "review-documentation-3.md",
                "elapsedMs": 60887
            },
            "source": "foreground",
            "childIntercomTarget": "subagent-documentation-reviewer-8784581c-3",
            "noticeText": "Subagent needs attention: documentation-reviewer"
        })),
    ) {
        CustomMessagePayload::SubagentControlNotice(details) => {
            assert_eq!(details.source, "foreground");
            assert_eq!(
                details.child_intercom_target.as_deref(),
                Some("subagent-documentation-reviewer-8784581c-3")
            );
            assert_eq!(
                details.notice_text,
                "Subagent needs attention: documentation-reviewer"
            );
            let SubagentControlEvent::NeedsAttention(event) = details.event else {
                panic!("expected needs_attention event")
            };
            assert_eq!(event.from.as_deref(), Some("active_long_running"));
            assert_eq!(event.to, "needs_attention");
            assert_eq!(event.ts, 1777921594147);
            assert_eq!(event.run_id, "8784581c");
            assert_eq!(event.agent, "documentation-reviewer");
            assert_eq!(event.index, 2);
            assert_eq!(
                event.message,
                "documentation-reviewer needs attention (no observed activity for 60s)"
            );
            assert_eq!(event.reason, "idle");
            assert_eq!(event.turns, Some(12));
            assert_eq!(event.tokens, Some(71740));
            assert_eq!(event.tool_count, Some(54));
            assert_eq!(
                event.current_path,
                Some(PathBuf::from("review-documentation-3.md"))
            );
            assert_eq!(event.elapsed_ms, Some(Decimal::from(60887)));
        }
        other => panic!("expected SubagentControlNotice, got {other:?}"),
    }
}

#[test]
fn custom_message_subagent_control_notice_accepts_fractional_async_event() {
    match parse_custom_message_payload(
        "Subagent needs attention: scout",
        "subagent_control_notice",
        Some(json!({
            "event": {
                "type": "needs_attention",
                "to": "needs_attention",
                "ts": 1783963467012_u64,
                "runId": "1f2886b7",
                "agent": "scout",
                "index": 0,
                "message": "scout needs attention (no observed activity for 60s)",
                "reason": "idle",
                "elapsedMs": 60068.85791015625_f64
            },
            "source": "async",
            "asyncDir": "/tmp/pi-subagents/1f2886b7",
            "childIntercomTarget": "subagent-scout-1f2886b7-1",
            "noticeText": "Subagent needs attention: scout"
        })),
    ) {
        CustomMessagePayload::SubagentControlNotice(details) => {
            assert_eq!(details.source, "async");
            assert_eq!(
                details.async_dir,
                Some(PathBuf::from("/tmp/pi-subagents/1f2886b7"))
            );
            let SubagentControlEvent::NeedsAttention(event) = details.event else {
                panic!("expected needs_attention event")
            };
            assert_eq!(event.turns, None);
            assert_eq!(event.tokens, None);
            assert_eq!(event.tool_count, None);
            assert_eq!(
                event.elapsed_ms,
                Some(Decimal::from_str_exact("60068.85791015625").unwrap())
            );
        }
        other => panic!("expected SubagentControlNotice, got {other:?}"),
    }
}

#[test]
fn custom_message_subagent_control_notice_accepts_active_long_running_event() {
    match parse_custom_message_payload(
        "Subagent is still active: code-quality-reviewer",
        "subagent_control_notice",
        Some(json!({
            "event": {
                "type": "active_long_running",
                "to": "active_long_running",
                "ts": 1777657840252_u64,
                "runId": "b48327c8",
                "agent": "code-quality-reviewer",
                "index": 0,
                "message": "code-quality-reviewer is still active but long-running",
                "reason": "turn_threshold",
                "turns": 15,
                "tokens": 121069,
                "toolCount": 44,
                "elapsedMs": 97198
            },
            "source": "foreground",
            "noticeText": "Subagent is still active: code-quality-reviewer"
        })),
    ) {
        CustomMessagePayload::SubagentControlNotice(details) => {
            assert_eq!(details.source, "foreground");
            assert_eq!(
                details.notice_text,
                "Subagent is still active: code-quality-reviewer"
            );
            let SubagentControlEvent::ActiveLongRunning(event) = details.event else {
                panic!("expected active_long_running event")
            };
            assert_eq!(event.from, None);
            assert_eq!(event.run_id, "b48327c8");
            assert_eq!(event.agent, "code-quality-reviewer");
            assert_eq!(event.reason, "turn_threshold");
        }
        other => panic!("expected SubagentControlNotice, got {other:?}"),
    }
}

#[test]
fn custom_message_subagent_control_notice_accepts_needs_attention_without_elapsed_ms() {
    // completion_guard fires immediately when a subagent finishes without
    // edits — no elapsedMs, turns, tokens, or toolCount are present.
    match parse_custom_message_payload(
        "Subagent failed: worker",
        "subagent_control_notice",
        Some(json!({
            "event": {
                "type": "needs_attention",
                "to": "needs_attention",
                "ts": 1784680924502_u64,
                "runId": "066d4c0a-f502-4a2f-8d9d-f803beb51976",
                "agent": "worker",
                "index": 0,
                "message": "worker completed without making edits for an implementation task",
                "reason": "completion_guard"
            },
            "source": "async",
            "asyncDir": "/tmp/pi-subagents/066d4c0a",
            "childIntercomTarget": "subagent-worker-066d4c0a-f502-4a2f-8d9d-f803beb51976-1",
            "noticeText": "Subagent failed: worker"
        })),
    ) {
        CustomMessagePayload::SubagentControlNotice(details) => {
            assert_eq!(details.source, "async");
            let SubagentControlEvent::NeedsAttention(event) = details.event else {
                panic!("expected needs_attention event")
            };
            assert_eq!(event.reason, "completion_guard");
            assert_eq!(event.elapsed_ms, None);
            assert_eq!(event.turns, None);
            assert_eq!(event.tokens, None);
            assert_eq!(event.tool_count, None);
        }
        other => panic!("expected SubagentControlNotice, got {other:?}"),
    }
}

#[test]
fn custom_message_subagent_control_notice_rejects_unknown_details_field() {
    assert_parse_error_contains_any(
        "rejects unknown subagent control notice field",
        custom_message_json(
            "Subagent needs attention: documentation-reviewer",
            "subagent_control_notice",
            Some(json!({
                "event": {
                    "type": "needs_attention",
                    "to": "needs_attention",
                    "ts": 1777921594147_u64,
                    "runId": "8784581c",
                    "agent": "documentation-reviewer",
                    "index": 2,
                    "message": "documentation-reviewer needs attention (no observed activity for 60s)",
                    "reason": "idle",
                    "turns": 12,
                    "tokens": 71740,
                    "toolCount": 54,
                    "elapsedMs": 60887
                },
                "source": "foreground",
                "noticeText": "Subagent needs attention: documentation-reviewer",
                "unexpected": true
            })),
        ),
        &["unexpected"],
    );
}

#[test]
fn custom_message_subagent_control_notice_requires_details() {
    assert_parse_error_contains_any(
        "subagent control notice requires details",
        custom_message_json(
            "Subagent needs attention: documentation-reviewer",
            "subagent_control_notice",
            None,
        ),
        &["details", "subagent_control_notice"],
    );
}

#[test]
fn custom_message_subagent_steering_notice_accepts_failed_delivery() {
    match parse_custom_message_payload(
        "Steering failed for run c4048a9a: child completed before consuming steering",
        "subagent_steering_notice",
        Some(json!({
            "type": "subagent.steering.notice",
            "ts": 1789429350099_u64,
            "runId": "c4048a9a-53e3-43e9-8144-73892a8d2757",
            "requestId": "7e0e1872-8253-475a-ad57-2ef6b5e6c4cc",
            "state": "failed",
            "message": "Steering failed for run c4048a9a: child completed before consuming steering",
            "currentSessionId": "/sessions/2026-09-14T22-56-44-542Z_session.jsonl",
            "source": "async",
            "asyncDir": "/tmp/async-subagent-runs/c4048a9a",
            "noticeText": "Steering failed for run c4048a9a: child completed before consuming steering"
        })),
    ) {
        CustomMessagePayload::SubagentSteeringNotice(details) => {
            assert_eq!(details.kind, "subagent.steering.notice");
            assert_eq!(details.ts, 1789429350099);
            assert_eq!(details.run_id, "c4048a9a-53e3-43e9-8144-73892a8d2757");
            assert_eq!(details.request_id, "7e0e1872-8253-475a-ad57-2ef6b5e6c4cc");
            assert_eq!(details.state, "failed");
            assert_eq!(
                details.current_session_id,
                Some(PathBuf::from(
                    "/sessions/2026-09-14T22-56-44-542Z_session.jsonl"
                ))
            );
            assert_eq!(details.source, "async");
            assert_eq!(
                details.async_dir,
                Some(PathBuf::from("/tmp/async-subagent-runs/c4048a9a"))
            );
            assert_eq!(
                details.notice_text,
                "Steering failed for run c4048a9a: child completed before consuming steering"
            );
        }
        other => panic!("expected SubagentSteeringNotice, got {other:?}"),
    }
}

#[test]
fn custom_message_subagent_steering_notice_rejects_unknown_details_field() {
    assert_parse_error_contains_any(
        "rejects unknown subagent steering notice field",
        custom_message_json(
            "Steering failed for run c4048a9a",
            "subagent_steering_notice",
            Some(json!({
                "type": "subagent.steering.notice",
                "ts": 1789429350099_u64,
                "runId": "c4048a9a",
                "requestId": "7e0e1872",
                "state": "failed",
                "message": "steering failed",
                "source": "async",
                "noticeText": "Steering failed for run c4048a9a",
                "unexpected": true
            })),
        ),
        &["unexpected"],
    );
}

#[test]
fn custom_message_pi_loaded_tools_accepts_modeled_manifest_names() {
    let builtin_cases = ["read"];
    let intercom_cases = ["contact_supervisor"];
    let lean_ctx_cases = [
        "ctx_agent",
        "ctx_analyze",
        "ctx_architecture",
        "ctx_benchmark",
        "ctx_cache",
        "ctx_callees",
        "ctx_callers",
        "ctx_compress",
        "ctx_compress_memory",
        "ctx_context",
        "ctx_cost",
        "ctx_dedup",
        "ctx_delta",
        "ctx_discover",
        "ctx_edit",
        "ctx_execute",
        "ctx_expand",
        "ctx_feedback",
        "ctx_fill",
        "ctx_gain",
        "ctx_graph",
        "ctx_graph_diagram",
        "ctx_handoff",
        "ctx_heatmap",
        "ctx_impact",
        "ctx_intent",
        "ctx_knowledge",
        "ctx_metrics",
        "ctx_outline",
        "ctx_overview",
        "ctx_prefetch",
        "ctx_preload",
        "ctx_response",
        "ctx_routes",
        "ctx_semantic_search",
        "ctx_session",
        "ctx_share",
        "ctx_smart_read",
        "ctx_symbol",
        "ctx_task",
        "ctx_workflow",
        "ctx_wrapped",
    ];
    let git_cases = [
        "git_read_only_diff",
        "git_read_only_log",
        "git_read_only_show",
        "git_read_only_status",
    ];
    let hermes_cases = ["memory", "memory_search", "session_search", "skill"];
    let pi_lens_cases = [
        "ast_grep_search",
        "ast_grep_replace",
        "lsp_diagnostics",
        "lsp_navigation",
    ];

    let mut tools = Vec::new();
    for &wire_name in &builtin_cases {
        tools.push(json!({
            "name": wire_name,
            "description": "builtin tool",
            "active": true,
            "source": "builtin",
            "scope": "temporary",
            "origin": "top-level"
        }));
    }
    for &wire_name in &intercom_cases {
        tools.push(json!({
            "name": wire_name,
            "description": "intercom tool",
            "active": true,
            "source": "extension",
            "scope": "user",
            "origin": "package",
            "extensionPath": "npm:pi-intercom@0.6.0"
        }));
    }
    for &wire_name in &lean_ctx_cases {
        tools.push(json!({
            "name": wire_name,
            "description": "lean ctx tool",
            "active": true,
            "source": "extension",
            "scope": "user",
            "origin": "package",
            "extensionPath": "npm:pi-lean-ctx@3.3.6"
        }));
    }
    for &wire_name in &git_cases {
        tools.push(json!({
            "name": wire_name,
            "description": "git tool",
            "active": true,
            "source": "extension",
            "scope": "user",
            "origin": "package",
            "extensionPath": "npm:pi-mcp-adapter@2.5.1"
        }));
    }
    for &wire_name in &hermes_cases {
        tools.push(json!({
            "name": wire_name,
            "description": "hermes tool",
            "active": true,
            "source": "extension",
            "scope": "user",
            "origin": "package",
            "extensionPath": "npm:pi-hermes-memory@0.7.10"
        }));
    }
    for &wire_name in &pi_lens_cases {
        tools.push(json!({
            "name": wire_name,
            "description": "pi lens tool",
            "active": true,
            "source": "extension",
            "scope": "user",
            "origin": "package",
            "extensionPath": "npm:pi-lens@3.8.44"
        }));
    }

    match parse_custom_message_payload(
        "Loaded tools",
        "pi-loaded-tools",
        Some(json!({"tools": tools})),
    ) {
        CustomMessagePayload::PiLoadedTools(details) => {
            for (index, expected_name) in builtin_cases.iter().enumerate() {
                let tool = &details.tools[index];
                assert_eq!(tool.name, *expected_name);
                assert_eq!(tool.source, ToolSource::Builtin);
                assert_eq!(tool.scope, ToolScope::Temporary);
                assert_eq!(tool.origin, ToolOrigin::TopLevel);
                assert!(tool.extension_path.is_none());
            }

            let mut index = builtin_cases.len();
            for &expected_name in &intercom_cases {
                let tool = &details.tools[index];
                assert_eq!(tool.name, *expected_name);
                assert_eq!(tool.source, ToolSource::Extension);
                assert_eq!(tool.scope, ToolScope::User);
                assert_eq!(tool.origin, ToolOrigin::Package);
                assert_eq!(
                    tool.extension_path.as_deref(),
                    Some("npm:pi-intercom@0.6.0")
                );
                index += 1;
            }

            for &expected_name in &lean_ctx_cases {
                let tool = &details.tools[index];
                assert_eq!(tool.name, *expected_name);
                assert_eq!(tool.source, ToolSource::Extension);
                assert_eq!(tool.scope, ToolScope::User);
                assert_eq!(tool.origin, ToolOrigin::Package);
                assert_eq!(
                    tool.extension_path.as_deref(),
                    Some("npm:pi-lean-ctx@3.3.6")
                );
                index += 1;
            }

            for &expected_name in &git_cases {
                let tool = &details.tools[index];
                assert_eq!(tool.name, *expected_name);
                assert_eq!(tool.source, ToolSource::Extension);
                assert_eq!(tool.scope, ToolScope::User);
                assert_eq!(tool.origin, ToolOrigin::Package);
                assert_eq!(
                    tool.extension_path.as_deref(),
                    Some("npm:pi-mcp-adapter@2.5.1")
                );
                index += 1;
            }

            for &expected_name in &hermes_cases {
                let tool = &details.tools[index];
                assert_eq!(tool.name, *expected_name);
                assert_eq!(tool.source, ToolSource::Extension);
                assert_eq!(tool.scope, ToolScope::User);
                assert_eq!(tool.origin, ToolOrigin::Package);
                assert_eq!(
                    tool.extension_path.as_deref(),
                    Some("npm:pi-hermes-memory@0.7.10")
                );
                index += 1;
            }

            for &expected_name in &pi_lens_cases {
                let tool = &details.tools[index];
                assert_eq!(tool.name, *expected_name);
                assert_eq!(tool.source, ToolSource::Extension);
                assert_eq!(tool.scope, ToolScope::User);
                assert_eq!(tool.origin, ToolOrigin::Package);
                assert_eq!(tool.extension_path.as_deref(), Some("npm:pi-lens@3.8.44"));
                index += 1;
            }
        }
        other => panic!("expected PiLoadedTools, got {other:?}"),
    }
}

#[test]
fn custom_web_search_results_accepts_aborted_query_without_provider() {
    match parse_custom_payload(
        "web-search-results",
        json!({
            "id": "search_aborted",
            "timestamp": MESSAGE_TIMESTAMP,
            "type": "search",
            "queries": [{
                "query": "anything",
                "answer": "",
                "results": [],
                "error": "This operation was aborted"
            }]
        }),
    ) {
        CustomPayload::WebSearchResults(results) => {
            let WebSearchResultsPayload::Search(search) = results.payload else {
                panic!("expected Search payload")
            };
            assert!(search.queries[0].provider.is_none());
            assert_eq!(
                search.queries[0].error.as_deref(),
                Some("This operation was aborted")
            );
        }
        other => panic!("expected WebSearchResults, got {other:?}"),
    }
}

#[test]
fn assistant_thinking_without_signature_parses() {
    let content = parse_first_assistant_content(
        json!({"type": "thinking", "thinking": "Hmm..."}),
        AssistantFixture::new(
            "anthropic-messages",
            "anthropic",
            "claude-sonnet-4-5",
            "aborted",
        ),
    );
    let AssistantContentItem::Thinking(ThinkingAssistantContent {
        thinking,
        thinking_signature,
    }) = content
    else {
        panic!("expected Thinking content")
    };
    assert_eq!(thinking, "Hmm...");
    assert!(thinking_signature.is_none());
}

/// Grep also accepts the lean-ctx augmented shape
/// `{path, pattern, source, compression}` when the surrounding tool result
/// is routed by `toolName: "grep"`.
#[test]
fn grep_tool_result_accepts_full_lean_ctx_augmentation() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "grep",
        vec![json!({"type": "text", "text": "hits"})],
        false,
        Some(json!({
            "path": "crates",
            "pattern": "fn parse",
            "source": "lean-ctx",
            "compression": {
                "originalTokens": 4000,
                "compressedTokens": 1000,
                "percentSaved": 75
            }
        })),
    ));
    let Some(ToolResultDetails::Grep(details)) = tool_result.details else {
        panic!("expected Grep details")
    };
    assert_eq!(details.path, Some(PathBuf::from("crates")));
    assert_eq!(details.pattern.as_deref(), Some("fn parse"));
    assert_eq!(details.source, Some(ToolResultSource::LeanCtx));
    let compression = details.compression.expect("expected compression");
    assert_eq!(compression.original_tokens, 4000);
    assert_eq!(compression.compressed_tokens, 1000);
    assert_eq!(compression.percent_saved, 75);
}

/// ThinkingLevel::Off is a real wire value (`"off"`). High, Medium, Minimal,
/// and Low already have coverage; this pins the fifth arm so a typo in the
/// rename (e.g. `"none"`/`"disabled"`) fails noisily.
#[test]
fn thinking_level_change_xhigh() {
    let line = parse(thinking_level_change_json("m1", "xhigh"));
    match line {
        PiLogLine::ThinkingLevelChange(thinking_level) => {
            assert_eq!(thinking_level.thinking_level, ThinkingLevel::Xhigh);
        }
        other => panic!("expected ThinkingLevelChange, got {other:?}"),
    }
}

#[test]
fn thinking_level_change_off() {
    let line = parse(thinking_level_change_json("m1", "off"));
    match line {
        PiLogLine::ThinkingLevelChange(thinking_level) => {
            assert_eq!(thinking_level.thinking_level, ThinkingLevel::Off);
        }
        other => panic!("expected ThinkingLevelChange, got {other:?}"),
    }
}

/// Ls and Find overlap on the lean-ctx fields except for Find's optional
/// `pattern`. Direct `ToolResultDetails` parsing therefore depends on enum
/// order to keep a payload without `pattern` landing in `Ls`.
#[test]
fn ls_shaped_payload_lands_in_ls_during_direct_details_deserialization() {
    let details: ToolResultDetails = serde_json::from_value(json!({
        "path": "crates",
        "source": "lean-ctx",
        "truncated": false,
        "compression": {
            "originalTokens": 50,
            "compressedTokens": 25,
            "percentSaved": 50
        }
    }))
    .expect("expected direct ToolResultDetails parse");
    assert!(matches!(details, ToolResultDetails::Ls(_)));
}

#[test]
fn find_truncation_payload_lands_in_find_during_direct_details_deserialization() {
    let details: ToolResultDetails = serde_json::from_value(json!({
        "resultLimitReached": 500,
        "truncation": {
            "content": "sessions/...",
            "truncated": true,
            "truncatedBy": "bytes",
            "totalLines": 500,
            "totalBytes": 59789,
            "outputLines": 427,
            "outputBytes": 51147,
            "lastLinePartial": false,
            "firstLineExceedsLimit": false,
            "maxLines": 9007199254740991u64,
            "maxBytes": 51200
        }
    }))
    .expect("expected direct ToolResultDetails parse");
    assert!(matches!(details, ToolResultDetails::Find(_)));
}

/// MCP mode variants reject unrelated wire fields, so a silent rename of
/// `servers` / `connectedCount` / `disabledCount` / `totalTools` would fail
/// rather than silently leave status data empty. This pins that shape.
#[test]
fn mcp_tool_result_accepts_status_mode() {
    let details = parse_mcp_details(
        vec![],
        json!({
            "mode": "status",
            "servers": [
                {"name": "git-read-only", "status": "connected", "toolCount": 4},
                {"name": "flaky", "status": "failed", "toolCount": 0, "failedAgo": 12}
            ],
            "totalTools": 4,
            "connectedCount": 1,
            "disabledCount": 2
        }),
    );
    let McpModeDetails::Status(details) = details else {
        panic!("expected status-mode Mcp details")
    };
    assert_eq!(details.total_tools, 4);
    assert_eq!(details.connected_count, 1);
    assert_eq!(details.disabled_count, Some(2));
    let servers = details.servers;
    assert_eq!(servers.len(), 2);
    assert_eq!(servers[0].name, "git-read-only");
    assert_eq!(servers[0].status, "connected");
    assert_eq!(servers[0].tool_count, 4);
    assert!(servers[0].failed_ago.is_none());
    assert_eq!(servers[1].name, "flaky");
    assert_eq!(servers[1].status, "failed");
    assert_eq!(servers[1].tool_count, 0);
    assert_eq!(servers[1].failed_ago, Some(12));

    let McpModeDetails::Status(older_details) = parse_mcp_details(
        vec![],
        json!({
            "mode": "status",
            "servers": [],
            "totalTools": 0,
            "connectedCount": 0
        }),
    ) else {
        panic!("expected legacy status details")
    };
    assert_eq!(older_details.disabled_count, None);
}

/// `mode: "list"` populates `tools` and `count` instead
/// of the status fields. A field rename or a discriminator swap on either
/// would silently leave callers parsing list responses with `None` while
/// the data was on the wire.
#[test]
fn mcp_tool_result_accepts_list_mode() {
    let details = parse_mcp_details(
        vec![],
        json!({
            "mode": "list",
            "server": "git-read-only",
            "tools": ["status", "diff", "log", "show"],
            "count": 4,
            "hasInstructions": true
        }),
    );
    let McpModeDetails::List(McpListDetails::Success(details)) = details else {
        panic!("expected successful list-mode Mcp details")
    };
    assert_eq!(details.server, "git-read-only");
    assert_eq!(details.has_instructions, Some(true));
    assert_eq!(
        details.tools,
        vec![
            "status".to_string(),
            "diff".to_string(),
            "log".to_string(),
            "show".to_string()
        ]
    );
    assert_eq!(details.count, 4);
}

/// `mode: "call"` errors of kind `tool_not_found`
/// surface the missing tool name in `requested_tool`. Newer logs can also
/// attach `hintServer` to point the caller at the right server namespace.
#[test]
fn mcp_tool_result_accepts_tool_not_found_error() {
    let details = parse_mcp_call_error(
        vec![],
        json!({
            "mode": "call",
            "server": "git-read-only",
            "tool": "rebase",
            "error": "tool_not_found",
            "message": "Server 'git-read-only' does not expose tool 'rebase'",
            "requestedTool": "rebase",
            "hintServer": "git-read-only",
            "suggestions": ["git_read_only_rebase"]
        }),
    );
    assert_eq!(details.server.as_deref(), Some("git-read-only"));
    assert_eq!(details.tool.as_deref().map(McpTool::name), Some("rebase"));
    assert_eq!(details.error, "tool_not_found");
    assert_eq!(details.requested_tool.as_deref(), Some("rebase"));
    assert_eq!(details.hint_server.as_deref(), Some("git-read-only"));
    assert_eq!(
        details.suggestions,
        Some(vec!["git_read_only_rebase".to_string()])
    );
}

/// `mode: "search"` owns its result and pagination fields, so a field
/// rename cannot silently move those values into a different MCP mode.
#[test]
fn mcp_tool_result_accepts_search_mode() {
    let McpModeDetails::Search(McpSearchDetails::Success(details)) = parse_mcp_details(
        vec![],
        json!({
            "mode": "search",
            "matches": [],
            "count": 0,
            "query": "write",
            "hasMore": true,
            "nextOffset": 10
        }),
    ) else {
        panic!("expected successful search-mode Mcp details")
    };
    assert_eq!(details.query, "write");
    assert!(details.matches.is_empty());
    assert_eq!(details.count, 0);
    assert_eq!(details.pagination, McpPagination::More { next_offset: 10 });
}

#[test]
fn mcp_pagination_round_trips_valid_states() {
    for (label, wire, expected) in [
        ("none", json!({}), McpPagination::None),
        (
            "complete",
            json!({"hasMore": false, "nextOffset": null}),
            McpPagination::Complete,
        ),
        (
            "more",
            json!({"hasMore": true, "nextOffset": 10}),
            McpPagination::More { next_offset: 10 },
        ),
    ] {
        let parsed = serde_json::from_value::<McpPagination>(wire.clone())
            .expect("valid pagination should parse");
        assert_eq!(parsed, expected, "{label}");
        assert_eq!(
            serde_json::to_value(expected).expect("pagination should serialize"),
            wire,
            "{label}"
        );
    }
}

#[test]
fn mcp_pagination_rejects_inconsistent_states() {
    for wire in [
        json!({"hasMore": false, "nextOffset": 10}),
        json!({"hasMore": true, "nextOffset": null}),
        json!({"hasMore": false}),
        json!({"nextOffset": null}),
    ] {
        assert!(serde_json::from_value::<McpPagination>(wire).is_err());
    }
}

/// `mode: "instructions"` carries `length` (the length of the server
/// instructions text) alongside `server`. Pin the wire field names so a
/// silent rename cannot quietly drop production data during parsing.
#[test]
fn mcp_tool_result_accepts_instructions_mode() {
    let details = parse_mcp_details(
        vec![],
        json!({
            "mode": "instructions",
            "server": "jj-read-only",
            "length": 152
        }),
    );
    let McpModeDetails::Instructions(McpInstructionsDetails::Success(details)) = details else {
        panic!("expected successful instructions-mode Mcp details")
    };
    assert_eq!(details.server, "jj-read-only");
    assert_eq!(details.length, 152);
}

/// `mode: "auth-start"` and `"auth-complete"` use explicit wire tags because
/// their hyphens cannot be derived from the Rust variant names. Pin both so a
/// dropped tag cannot reject real MCP auth-flow log lines.
#[test]
fn mcp_tool_result_accepts_auth_modes() {
    for (wire, payload) in [
        (
            "auth-start",
            json!({"mode": "auth-start", "server": "github", "authenticated": true}),
        ),
        (
            "auth-complete",
            json!({"mode": "auth-complete", "server": "github", "authenticated": true}),
        ),
    ] {
        match (wire, parse_mcp_details(vec![], payload)) {
            ("auth-start", McpModeDetails::AuthStart(McpAuthStartDetails::Success(_)))
            | ("auth-complete", McpModeDetails::AuthComplete(McpAuthCompleteDetails::Success(_))) =>
                {}
            (_, details) => panic!("unexpected authentication details: {details:?}"),
        }
    }
}

#[test]
fn mcp_tool_result_accepts_mode_errors() {
    for (mode, error) in [
        ("connect", "connect_failed"),
        ("describe", "tool_not_found"),
        ("instructions", "no_instructions"),
        ("list", "not_found"),
        ("search", "empty_query"),
        ("auth-start", "oauth_not_supported"),
        ("auth-complete", "not_authenticated"),
    ] {
        match (
            mode,
            parse_mcp_details(vec![], json!({"mode": mode, "error": error})),
        ) {
            ("connect", McpModeDetails::Connect(_))
            | ("describe", McpModeDetails::Describe(McpDescribeDetails::Error(_)))
            | ("instructions", McpModeDetails::Instructions(McpInstructionsDetails::Error(_)))
            | ("list", McpModeDetails::List(McpListDetails::Error(_)))
            | ("search", McpModeDetails::Search(McpSearchDetails::Error(_)))
            | ("auth-start", McpModeDetails::AuthStart(McpAuthStartDetails::Error(_)))
            | ("auth-complete", McpModeDetails::AuthComplete(McpAuthCompleteDetails::Error(_))) => {
            }
            (_, details) => panic!("unexpected {mode} MCP error details: {details:?}"),
        }
    }
}

#[test]
fn mcp_tool_result_accepts_unsafe_search_error() {
    let McpModeDetails::Search(McpSearchDetails::UnsafePattern(details)) = parse_mcp_details(
        vec![],
        json!({
            "mode": "search",
            "error": "unsafe_pattern",
            "query": "grafana.*(prometheus|alert_rules|datasource|rule_group)",
            "safetyStatus": "unknown"
        }),
    ) else {
        panic!("expected unsafe search error details")
    };
    assert_eq!(details.error, McpUnsafePatternErrorKind::UnsafePattern);
    assert_eq!(
        details.query,
        "grafana.*(prometheus|alert_rules|datasource|rule_group)"
    );
    assert_eq!(details.safety_status, "unknown");
}

/// Verify that every tool name routed through `McpToolResult` in
/// `parse_tool_result_details` accepts a `{error, server}` payload.
/// The table catches accidental removal of a match arm during
/// refactoring and regressions in `McpClientError` field
/// deserialization.
#[test]
fn all_routed_mcp_tool_names_parse_client_errors() {
    for (tool_name, server) in [
        ("project_tools_run_build", "project-tools"),
        ("project_tools_run_formatter", "project-tools"),
        ("project_tools_run_lint", "project-tools"),
        ("project_tools_run_tests", "project-tools"),
        ("jj_read_only_run", "jj-read-only"),
        ("git_read_only_diff", "git-read-only"),
        ("git_read_only_log", "git-read-only"),
        ("git_read_only_show", "git-read-only"),
        ("git_read_only_status", "git-read-only"),
    ] {
        let tool_result = parse_tool_result_message(tool_result_message_json(
            tool_name,
            vec![json!({"type": "text", "text": "client error"})],
            false,
            Some(json!({"error": "call_failed", "server": server})),
        ));
        let Some(ToolResultDetails::McpToolResult(mcp)) = tool_result.details else {
            panic!("expected McpToolResult for {tool_name}")
        };
        let McpToolResult::Error(err) = mcp else {
            panic!("expected McpToolResult::Error for {tool_name}")
        };
        assert_eq!(err.error, "call_failed");
        assert_eq!(err.server, server);
    }
}

#[test]
fn project_report_tool_result_accepts_available_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "project_report",
        vec![json!({"type": "text", "text": "..."})],
        false,
        Some(json!({
            "available": true,
            "hubs": 6,
            "entryPoints": 5,
            "view": "default",
            "jsonCell": false
        })),
    ));
    let Some(ToolResultDetails::ProjectReport(details)) = tool_result.details else {
        panic!("expected ProjectReport details")
    };
    assert!(details.available);
    assert_eq!(details.hubs, Some(6));
    assert_eq!(details.entry_points, Some(5));
    assert_eq!(details.view.as_deref(), Some("default"));
}

#[test]
fn project_report_tool_result_accepts_unavailable_with_hint() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "project_report",
        vec![json!({"type": "text", "text": "No review graph cached"})],
        true,
        Some(json!({
            "available": false,
            "hint": "No review graph cached for this workspace yet — a build was kicked off in the background; retry this call shortly."
        })),
    ));
    let Some(ToolResultDetails::ProjectReport(details)) = tool_result.details else {
        panic!("expected ProjectReport details")
    };
    assert!(!details.available);
    assert!(details.hint.is_some());
}

#[test]
fn read_symbol_tool_result_accepts_found_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "read_symbol",
        vec![json!({"type": "text", "text": "function foo ..."})],
        false,
        Some(json!({
            "found": true,
            "name": "run_configured_checks",
            "kind": "function",
            "startLine": 109,
            "endLine": 254,
            "readRecorded": true
        })),
    ));
    let Some(ToolResultDetails::ReadSymbol(details)) = tool_result.details else {
        panic!("expected ReadSymbol details")
    };
    assert!(details.found);
    assert_eq!(details.name.as_deref(), Some("run_configured_checks"));
    assert_eq!(details.kind.as_deref(), Some("function"));
    assert_eq!(details.start_line, Some(109));
    assert_eq!(details.end_line, Some(254));
    assert_eq!(details.read_recorded, Some(true));
}

#[test]
fn read_symbol_tool_result_accepts_not_found_with_suggestions() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "read_symbol",
        vec![json!({"type": "text", "text": "Symbol not found"})],
        true,
        Some(json!({
            "found": false,
            "suggestions": ["run_items_parallel"]
        })),
    ));
    let Some(ToolResultDetails::ReadSymbol(details)) = tool_result.details else {
        panic!("expected ReadSymbol details")
    };
    assert!(!details.found);
    assert_eq!(
        details.suggestions,
        Some(vec!["run_items_parallel".to_string()])
    );
}

#[test]
fn read_enclosing_tool_result_accepts_found_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "read_enclosing",
        vec![json!({"type": "text", "text": "function foo ..."})],
        false,
        Some(json!({
            "found": true,
            "name": "handle_stop_hook",
            "kind": "function",
            "line": 663,
            "startLine": 651,
            "endLine": 676,
            "enclosingStartLine": 651,
            "enclosingEndLine": 676,
            "selection": {"strategy": "range-containment", "source": "tree-sitter", "confidence": "high"},
            "readRecorded": true
        })),
    ));
    let Some(ToolResultDetails::ReadEnclosing(details)) = tool_result.details else {
        panic!("expected ReadEnclosing details")
    };
    assert!(details.found);
    assert_eq!(details.name.as_deref(), Some("handle_stop_hook"));
    assert_eq!(details.kind.as_deref(), Some("function"));
    assert_eq!(details.line, Some(663));
    assert_eq!(details.start_line, Some(651));
    assert_eq!(details.end_line, Some(676));
}

#[test]
fn symbol_search_tool_result_accepts_available_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "symbol_search",
        vec![json!({"type": "text", "text": "Top 2 file(s)..."})],
        false,
        Some(json!({
            "available": true,
            "query": "rmcp mcp server",
            "count": 2,
            "coverage": {"files": 119, "truncated": false}
        })),
    ));
    let Some(ToolResultDetails::SymbolSearch(details)) = tool_result.details else {
        panic!("expected SymbolSearch details")
    };
    assert!(details.available);
    assert_eq!(details.query.as_deref(), Some("rmcp mcp server"));
    assert_eq!(details.count, Some(2));
}

#[test]
fn symbol_search_tool_result_accepts_unavailable_with_hint() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "symbol_search",
        vec![json!({"type": "text", "text": "No word index"})],
        true,
        Some(json!({
            "available": false,
            "query": "mcp server",
            "hint": "No word index for this workspace yet — retry shortly."
        })),
    ));
    let Some(ToolResultDetails::SymbolSearch(details)) = tool_result.details else {
        panic!("expected SymbolSearch details")
    };
    assert!(!details.available);
    assert_eq!(details.query.as_deref(), Some("mcp server"));
    assert!(details.hint.is_some());
}

#[test]
fn mcp_call_result_accepts_omitted_content_shape() {
    let call_json = json!({
        "isError": false,
        "omitted": true,
        "contentBlocks": [{"type": "text", "bytes": 50000}],
        "contentSummary": [{"type": "text", "text": "..."}],
        "fullResultPath": "/tmp/full-result.txt",
        "outputGuard": {"truncated": true, "originalBytes": 100000},
        "rawResultBytes": 100000,
        "reason": "oversized"
    });
    let result: McpCallResult =
        serde_json::from_value(call_json).expect("omitted content shape should parse");
    assert_eq!(result.is_error, Some(false));
    assert_eq!(result.omitted, Some(true));
    assert!(result.content.is_none());
    assert!(result.content_blocks.is_some());
    assert!(result.content_summary.is_some());
    assert_eq!(
        result.full_result_path,
        Some(PathBuf::from("/tmp/full-result.txt"))
    );
    assert!(result.output_guard.is_some());
    assert_eq!(result.raw_result_bytes, Some(100000));
    assert_eq!(result.reason.as_deref(), Some("oversized"));
}

#[test]
fn mcp_call_result_tolerates_unknown_future_fields() {
    let call_json = json!({
        "isError": false,
        "content": [{"type": "text", "text": "ok"}],
        "futureExtension": {"nested": true, "version": 2}
    });
    let result: McpCallResult =
        serde_json::from_value(call_json).expect("future fields should be tolerated");
    assert_eq!(result.is_error, Some(false));
    assert!(result.content.is_some());
}

#[test]
fn mcp_details_sessions_only_accepts_output_guard() {
    let details: McpDetails = serde_json::from_value(json!({
        "sessions": 1,
        "outputGuard": {"truncated": true, "originalBytes": 100000}
    }))
    .expect("sessions-only shape with outputGuard should parse");
    let McpDetails::SessionsOnly(details) = details else {
        panic!("expected sessions-only Mcp details")
    };
    assert_eq!(details.sessions, 1);
    assert!(details.output_guard.is_some());
}

#[test]
fn acceptance_config_accepts_missing_finalization() {
    let config: ResolvedAcceptanceConfig = serde_json::from_value(json!({
        "level": "attested",
        "explicit": false,
        "inferredReason": ["read-only/reviewer-style agent"],
        "criteria": [{
            "id": "c1",
            "must": "Return findings",
            "evidence": ["review-findings"],
            "severity": "required"
        }],
        "evidence": ["review-findings"],
        "verify": [],
        "stopRules": []
    }))
    .expect("acceptance config without finalization should parse");
    assert_eq!(config.level, "attested");
    assert!(config.finalization.is_none());
}

#[test]
fn acceptance_config_accepts_explicit_reason() {
    let config: ResolvedAcceptanceConfig = serde_json::from_value(json!({
        "level": "none",
        "explicit": true,
        "inferredReason": ["read-only/reviewer-style agent"],
        "criteria": [],
        "evidence": [],
        "verify": [],
        "stopRules": [],
        "reason": "Acceptance gates disabled by user"
    }))
    .expect("acceptance config with an explicit reason should parse");

    assert_eq!(
        config.reason.as_deref(),
        Some("Acceptance gates disabled by user")
    );
}

#[test]
fn intercom_result_accepts_active_field() {
    let details = parse_loose_intercom_details(json!({
        "messageId": "msg-1",
        "delivered": true,
        "active": true
    }));
    assert_eq!(details.message_id.as_deref(), Some("msg-1"));
    assert_eq!(details.delivered, Some(true));
    assert_eq!(details.active, Some(true));
}

/// A successful direct MCP tool call emits a `{server, tool}` breadcrumb.
/// This path was historically routed through the shape-based fallback;
/// now the direct MCP tools (`project_tools_run_*`, `jj_read_only_run`,
/// `git_read_only_*`) are explicitly dispatched to `McpToolResult`, so
/// this test ensures the breadcrumb is accepted there too.
#[test]
fn direct_mcp_tool_result_accepts_breadcrumb() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "project_tools_run_tests",
        vec![json!({"type": "text", "text": "stdout:\n\n success\n"})],
        false,
        Some(json!({"server": "project-tools", "tool": "run_tests"})),
    ));
    let Some(ToolResultDetails::McpToolResult(mcp)) = tool_result.details else {
        panic!("expected McpToolResult details")
    };
    let McpToolResult::Breadcrumb(breadcrumb) = mcp else {
        panic!("expected McpToolResult::Breadcrumb")
    };
    assert_eq!(breadcrumb.server, "project-tools");
    assert_eq!(breadcrumb.tool, "run_tests");
}

/// `jj_read_only_run` tool result parsing also routes through
/// `McpToolResult`; here a client-side error is exercised so a
/// regressed `jj_read_only_run` silently disappearing from reports
/// would be caught before it reaches the user.
#[test]
fn jj_read_only_run_client_error_is_parsed() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "jj_read_only_run",
        vec![json!({
            "type": "text",
            "text": "Failed to call tool: MCP error -32603: server disconnected"
        })],
        false,
        Some(json!({
            "error": "call_failed",
            "server": "jj-read-only"
        })),
    ));
    let Some(ToolResultDetails::McpToolResult(mcp)) = tool_result.details else {
        panic!("expected McpToolResult details")
    };
    let McpToolResult::Error(err) = mcp else {
        panic!("expected McpToolResult::Error, got Call")
    };
    assert_eq!(err.error, "call_failed");
    assert_eq!(err.server, "jj-read-only");
}

/// No other `ToolResultDetails` variant carries the `{server, tool}` or
/// `{error, server}` field sets, so untagged dispatch lands on
/// `McpToolResult`'s Breadcrumb and Error arms; this test pins that
/// matching and the loud rejection of an ambiguous combined payload.
#[test]
fn mcp_tool_result_breadcrumb_vs_error_dispatch() {
    // {server, tool} → McpToolResult::Breadcrumb (hits first because
    // no earlier untagged variant carries that exact field set).
    let details: ToolResultDetails =
        serde_json::from_value(json!({"server": "git", "tool": "status"}))
            .expect("expected direct ToolResultDetails parse");
    assert!(matches!(details, ToolResultDetails::McpToolResult(_)));

    // {error, server} → McpToolResult::Error
    let details: ToolResultDetails =
        serde_json::from_value(json!({"error": "call_failed", "server": "project-tools"}))
            .expect("expected direct ToolResultDetails parse");
    assert!(matches!(details, ToolResultDetails::McpToolResult(_)));

    // {server, tool, error} is rejected: McpClientError denies `tool`,
    // McpBreadcrumb denies `error`, McpCallResult requires `isError`. The
    // parser loudly surfaces the ambiguity.
    let err = serde_json::from_value::<ToolResultDetails>(json!({
        "server": "git",
        "tool": "status",
        "error": "oops"
    }))
    .expect_err("{server, tool, error} should be rejected as ambiguous");
    assert!(
        err.to_string().contains("did not match any variant"),
        "Error should surface the untagged-enum mismatch, got: {err}"
    );
}

#[test]
fn mcp_details_serialize_hint_server_as_camel_case() {
    let value = serde_json::to_value(McpDetails::Mode(McpModeDetails::Call(
        McpCallDetails::Error(Box::new(McpModeError {
            error: "tool_not_found".to_string(),
            server: None,
            message: Some("missing tool".to_string()),
            requested_tool: Some("rebase".to_string()),
            hint_server: Some("project-tools".to_string()),
            tool: None,
            suggestions: None,
            tools: None,
            count: None,
            has_instructions: None,
            status: None,
            mcp_result: None,
            output_guard: None,
        })),
    )))
    .expect("serialize mcp details");

    assert_eq!(value.get("hintServer"), Some(&Value::from("project-tools")));
    assert!(value.get("hint_server").is_none());
}

/// The `action: "ui-messages"` server status payload has only `sessions`.
#[test]
fn mcp_details_accepts_sessions_only_ui_messages_shape() {
    let details: McpDetails = serde_json::from_value(json!({
        "sessions": 3
    }))
    .expect("sessions-only shape should parse");

    let McpDetails::SessionsOnly(details) = details else {
        panic!("expected sessions-only Mcp details")
    };
    assert_eq!(details.sessions, 3);
    assert!(details.output_guard.is_none());
}

#[test]
fn mcp_tool_result_accepts_initialization_error() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "mcp",
        vec![],
        false,
        Some(json!({"error": "init_timeout", "timeoutMs": 1_000})),
    ));
    let Some(ToolResultDetails::McpInitializationError(details)) = tool_result.details else {
        panic!("expected MCP initialization error")
    };
    assert_eq!(details.error, "init_timeout");
    assert_eq!(details.timeout_ms, Some(1_000));
}

#[test]
fn mcp_details_sessions_only_shape_rejects_unknown_fields() {
    let error = serde_json::from_value::<McpDetails>(json!({
        "sessions": 3,
        "unexpected": true
    }))
    .expect_err("sessions-only shape should reject unknown fields");
    assert!(error.is_data());
}

#[test]
fn mcp_details_accepts_call_success_shape() {
    let details: McpDetails = serde_json::from_value(json!({
        "mode": "call",
        "server": "project-tools",
        "tool": "run_tests"
    }))
    .expect("call success shape should parse");

    assert!(matches!(
        details,
        McpDetails::Mode(McpModeDetails::Call(call))
            if matches!(call, McpCallDetails::Success(_))
    ));
}

#[test]
fn mcp_details_rejects_fields_from_other_modes() {
    for details in [
        json!({"mode": "call", "hasMore": true, "nextOffset": 10}),
        json!({
            "mode": "status",
            "servers": [],
            "totalTools": 0,
            "connectedCount": 0,
            "disabledCount": 0,
            "suggestions": []
        }),
        json!({
            "mode": "search",
            "matches": [],
            "count": 0,
            "query": "query",
            "hasMore": false,
            "nextOffset": null,
            "unexpected": true
        }),
        json!({
            "mode": "connect",
            "error": "connect_failed",
            "query": "query",
            "safetyStatus": "unknown"
        }),
        json!({"mode": "search", "error": "unsafe_pattern"}),
    ] {
        let error = serde_json::from_value::<McpDetails>(details)
            .expect_err("mode-specific fields should be rejected");
        assert!(error.is_data());
    }
}

#[test]
fn mcp_details_normal_mode_rejects_unknown_fields() {
    let error = serde_json::from_value::<McpDetails>(json!({
        "mode": "call",
        "garbage": true
    }))
    .expect_err("mode-based shape should reject unknown fields");
    assert!(error.is_data());
}

#[test]
fn mcp_details_missing_mode_without_sessions_is_rejected() {
    let error = serde_json::from_value::<McpDetails>(json!({
        "server": "git"
    }))
    .expect_err("no-mode no-sessions shape should be rejected");
    assert!(error.is_data());
}

/// Pins the routed async-only fields on subagent results.
#[test]
fn subagent_tool_result_accepts_async_progress() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "queued"})],
        false,
        Some(json!({
            "mode": "async",
            "results": [{"agent": "scout"}],
            "asyncId": "run_42",
            "asyncDir": "/tmp/scout-run",
            "launchContractDigest": "f21cc9a43e20307c1026290db8259f04761a67a2ed5a951544bfd14144d90555",
            "progress": [{
                "index": 0,
                "agent": "scout",
                "status": "running",
                "task": "inspect",
                "toolCount": 3,
                "tokens": 1024,
                "durationMs": 500,
                "recentTools": ["read", "grep"],
                "recentOutput": ["matches found"]
            }]
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    assert_eq!(details.mode, SubagentResultMode::Async);
    assert_eq!(details.async_id.as_deref(), Some("run_42"));
    assert_eq!(details.async_dir, Some(PathBuf::from("/tmp/scout-run")));
    assert_eq!(
        details.launch_contract_digest.as_deref(),
        Some("f21cc9a43e20307c1026290db8259f04761a67a2ed5a951544bfd14144d90555")
    );
    assert!(details.source_launch_contract_digest.is_none());
    assert!(details.lifecycle_status.is_none());
    assert!(details.spawn_budget.is_none());
    let serialized = serde_json::to_value(&details).expect("serialize subagent details");
    assert!(serialized.get("sourceLaunchContractDigest").is_none());
    assert!(serialized.get("lifecycleStatus").is_none());
    assert!(serialized.get("spawnBudget").is_none());
    let progress = details.progress.expect("expected progress entries");
    assert_eq!(progress.len(), 1);
    assert_eq!(progress[0].agent, "scout");
    assert_eq!(progress[0].status, "running");
    assert_eq!(progress[0].tool_count, 3);
    assert_eq!(progress[0].tokens, 1024);
    assert_eq!(progress[0].duration_ms, 500);
    assert_eq!(progress[0].recent_tools, vec!["read", "grep"]);
    assert_eq!(progress[0].recent_output, vec!["matches found"]);
    assert_eq!(progress[0].task, "inspect");
    assert_eq!(progress[0].index, 0);
}

#[test]
fn subagent_tool_result_accepts_revived_source_launch_contract_digest() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "revived"})],
        false,
        Some(json!({
            "mode": "single",
            "runId": "b01ed3eb",
            "results": [],
            "launchContractDigest": "508724e7432352281a729ec95d15c0024f28232cb5eb9ff600de7709971ce5ce",
            "sourceLaunchContractDigest": "f2d410013fef8e4e778d5422605f352c94d40542e338e5e14e52a08b6dd571d4"
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };

    assert_eq!(
        details.source_launch_contract_digest.as_deref(),
        Some("f2d410013fef8e4e778d5422605f352c94d40542e338e5e14e52a08b6dd571d4")
    );
    let serialized = serde_json::to_value(&details).expect("serialize subagent details");
    assert_eq!(
        serialized
            .get("sourceLaunchContractDigest")
            .and_then(|value| value.as_str()),
        Some("f2d410013fef8e4e778d5422605f352c94d40542e338e5e14e52a08b6dd571d4")
    );
}

#[test]
fn subagent_tool_result_rejects_unknown_outer_detail_field() {
    assert_parse_error_contains_all(
        "subagent rejects unknown outer detail field",
        tool_result_message_json(
            "subagent",
            vec![json!({"type": "text", "text": "revived"})],
            false,
            Some(json!({
                "mode": "single",
                "results": [],
                "sourceLaunchContractDigests": "unexpected"
            })),
        ),
        &["unknown field", "sourceLaunchContractDigests"],
    );
}

#[test]
fn subagent_tool_result_preserves_runtime_owned_envelopes() {
    let lifecycle_status = json!({
        "processTerminal": {
            "version": 1,
            "state": "observed",
            "runId": "run_42",
            "futureRuntimeField": true
        }
    });
    let spawn_budget = json!({
        "used": 0,
        "configuredLimit": null,
        "futureBudgetField": "preserved"
    });
    let launch_resolved_extensions = json!({
        "version": 1,
        "source": "launch-resolved",
        "disableAmbientExtensions": false,
        "runtime": ["sha256:runtime"],
        "configured": [],
        "effective": ["sha256:runtime"],
        "omitted": {"runtime": 0, "configured": 0, "effective": 0}
    });
    let mission = json!({
        "schemaVersion": 1,
        "id": "2d15e86e-3891-4147-b7b3-89969ca9cd5c",
        "title": "code-review workflow",
        "status": "active",
        "runs": [{"runId": "run_42", "mode": "workflow", "status": "active"}],
        "futureMissionField": "preserved"
    });
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "complete"})],
        false,
        Some(json!({
            "mode": "single",
            "results": [],
            "lifecycleStatus": lifecycle_status,
            "spawnBudget": spawn_budget,
            "launchResolvedExtensions": launch_resolved_extensions,
            "mission": mission
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };

    let serialized = serde_json::to_value(&details).expect("serialize subagent details");
    for (wire_key, parsed, expected) in [
        (
            "lifecycleStatus",
            details.lifecycle_status.as_ref().map(|value| &value.0),
            &lifecycle_status,
        ),
        (
            "spawnBudget",
            details.spawn_budget.as_ref().map(|value| &value.0),
            &spawn_budget,
        ),
        (
            "launchResolvedExtensions",
            details
                .launch_resolved_extensions
                .as_deref()
                .map(|value| &value.0),
            &launch_resolved_extensions,
        ),
        (
            "mission",
            details.mission.as_deref().map(|value| &value.0),
            &mission,
        ),
    ] {
        assert_eq!(parsed, Some(expected), "{wire_key} should parse");
        assert_eq!(
            serialized.get(wire_key),
            Some(expected),
            "{wire_key} should serialize"
        );
    }
}

/// `parent_session` is the Rust field, but pi writes the camelCase wire key
/// `parentSession`. This test pins that rename mapping in a successful parse.
#[test]
fn session_line_with_parent_session() {
    let line = parse(json!({
        "type": "session",
        "version": 1,
        "id": SESSION_ID,
        "timestamp": FIXED_TIMESTAMP,
        "cwd": "/home/brendan/src/moriarty",
        "parentSession": "/home/brendan/.flk/sessions/parent.jsonl"
    }));
    match line {
        PiLogLine::Session(session) => {
            assert_eq!(
                session.parent_session,
                Some(PathBuf::from("/home/brendan/.flk/sessions/parent.jsonl"))
            );
        }
        other => panic!("expected Session, got {other:?}"),
    }
}

/// Pinned from a production line (the parse failure that motivated the
/// change): herdr/shepard launches pass a non-UUID session id.
#[test]
fn session_line_accepts_non_uuid_session_id() {
    let line = parse(json!({
        "type": "session",
        "version": 3,
        "id": "shp-smoke-e95d16ce-c760-410f-8737-8c34fbfbfd5a",
        "timestamp": FIXED_TIMESTAMP,
        "cwd": "/home/brendan/src/pi-shepard"
    }));
    let PiLogLine::Session(session) = line else {
        panic!("expected Session, got {line:?}")
    };
    assert_eq!(session.id, "shp-smoke-e95d16ce-c760-410f-8737-8c34fbfbfd5a");
}

#[test]
fn session_line_serializes_parent_session_as_camel_case() {
    let value = serde_json::to_value(SessionLine {
        version: 1,
        id: SESSION_ID.to_owned(),
        timestamp: FIXED_TIMESTAMP.parse().expect("valid timestamp"),
        cwd: PathBuf::from("/home/brendan/src/moriarty"),
        parent_session: Some(PathBuf::from("/home/brendan/.flk/sessions/parent.jsonl")),
    })
    .expect("serialize session line");

    assert_eq!(
        value.get("parentSession"),
        Some(&Value::from("/home/brendan/.flk/sessions/parent.jsonl"))
    );
    assert!(value.get("parent_session").is_none());
}

// Pins the strict outer envelope on ToolCallContent: raw `arguments` do not
// relax `deny_unknown_fields` for sibling keys like `extraUnknown`.
#[test]
fn tool_call_content_rejects_unknown_top_level_field() {
    let line = assistant_message_json(
        vec![json!({
            "type": "toolCall",
            "id": "call_1",
            "name": "bash",
            "arguments": {"command": "ls"},
            "extraUnknown": "should be rejected"
        })],
        AssistantFixture::new("openai-responses", "openai", "gpt-5.4", "toolUse"),
    );
    let err = parse_err(line);
    let msg = err.to_string();
    assert!(
        msg.contains("extraUnknown"),
        "expected parse error to mention extraUnknown, got: {msg}"
    );
}

/// Pins each assistant usage field so same-typed token and cost fields cannot
/// silently swap meanings under serde rename drift.
#[test]
fn assistant_usage_preserves_field_meaning() {
    let assistant = parse_assistant_message(
        vec![json!({"type": "text", "text": "reply"})],
        AssistantFixture::new(
            "anthropic-messages",
            "anthropic",
            "claude-sonnet-4-5",
            "stop",
        ),
    );
    let usage = &assistant.usage;
    assert_eq!(usage.input, 10);
    assert_eq!(usage.output, 5);
    assert_eq!(usage.cache_read, 0);
    assert_eq!(usage.cache_write, 0);
    assert_eq!(usage.total_tokens, 15);
    // Reasoning was added later; older logs default to 0.
    assert_eq!(usage.reasoning, 0);
    // Comparing via `to_string()` keeps the test free of a fresh `FromStr`
    // import while still pinning each cost component to its exact wire repr,
    // including the trailing zeros on the zero-cost fields.
    assert_eq!(usage.cost.input.to_string(), "0.00003");
    assert_eq!(usage.cost.output.to_string(), "0.000075");
    assert_eq!(usage.cost.cache_read.to_string(), "0");
    assert_eq!(usage.cost.cache_write.to_string(), "0");
    assert_eq!(usage.cost.total.to_string(), "0.000105");
}

#[test]
fn assistant_usage_reasoning_parses_when_present() {
    let usage_with_reasoning = json!({
        "input": 10,
        "output": 5,
        "cacheRead": 0,
        "cacheWrite": 0,
        "totalTokens": 20,
        "reasoning": 42,
        "cost": {
            "input": "0.00003",
            "output": "0.000075",
            "cacheRead": "0",
            "cacheWrite": "0",
            "total": "0.000105",
        },
    });
    let message = json!({
        "type": "message",
        "id": "a1",
        "parentId": "u1",
        "timestamp": FIXED_TIMESTAMP,
        "message": {
            "role": "assistant",
            "content": [{"type": "text", "text": "reply"}],
            "api": "anthropic-messages",
            "provider": "anthropic",
            "model": "claude-sonnet-4-5",
            "usage": usage_with_reasoning,
            "stopReason": "stop",
            "timestamp": MESSAGE_TIMESTAMP,
        },
    });
    let line = parse(message);
    let PiLogLine::Message(msg) = line else {
        panic!("expected message");
    };
    let RoleMessage::Assistant(assistant) = &msg.message else {
        panic!("expected assistant, got {:?}", msg.message);
    };
    assert_eq!(assistant.usage.reasoning, 42);
    assert_eq!(assistant.usage.input, 10);
    assert_eq!(assistant.usage.total_tokens, 20);
}

/// The cancelled path through `ask_user` omits `response` entirely
/// while setting `cancelled: true`. Without an explicit test, a regression
/// that swallowed the `cancelled` flag (or made `response` required) would
/// only be caught by users hitting the cancellation path in the wild.
#[test]
fn ask_user_tool_result_accepts_cancelled() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "ask_user",
        vec![json!({"type": "text", "text": "User cancelled"})],
        false,
        Some(json!({
            "question": "Continue?",
            "options": [{"title": "Yes"}, {"title": "No"}],
            "cancelled": true
        })),
    ));
    let Some(ToolResultDetails::AskUser(AskUserDetails::Single(details))) = tool_result.details
    else {
        panic!("expected single AskUser details")
    };
    assert!(details.cancelled);
    assert!(details.response.is_none());
    assert!(details.context.is_none());
    assert_eq!(details.options.len(), 2);
}

fn ask_user_batch_json(questions: Value, answers: Value) -> Value {
    json!({
        "kind": "batch",
        "questions": questions,
        "answers": answers,
        "cancelled": false
    })
}

fn ask_user_batch_one_question_json(answers: Value) -> Value {
    ask_user_batch_json(json!([{"question": "Continue?", "options": []}]), answers)
}

/// The `questions` batch shape replaces `question`/`options`/`response` with
/// per-question entries and index-aligned answers. Real sessions hit this
/// shape; without a variant for it the whole log line failed to parse.
#[test]
fn ask_user_tool_result_accepts_question_batch() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "ask_user",
        vec![json!({
            "type": "text",
            "text": "User answered 2 of 2 questions"
        })],
        false,
        Some(ask_user_batch_json(
            json!([
                {"question": "Where should I write the review?", "options": []},
                {
                    "question": "Which file location do you prefer?",
                    "options": [{"title": "Repo: reviews/", "description": "Adds an untracked file"}]
                }
            ]),
            json!([
                {
                    "status": "answered",
                    "response": {"kind": "freeform", "text": "./reviews"}
                },
                {"status": "skipped"}
            ]),
        )),
    ));

    let Some(ToolResultDetails::AskUser(AskUserDetails::Batch(details))) = tool_result.details
    else {
        panic!("expected batch AskUser details")
    };
    assert_eq!(details.questions.len(), 2);
    assert!(details.questions[0].options.is_empty());
    assert_eq!(details.questions[1].options.len(), 1);
    assert_eq!(details.answers.len(), 2);
    assert!(matches!(
        details.answers[0],
        AskUserBatchAnswer::Answered { .. }
    ));
    assert!(matches!(
        details.answers[1],
        AskUserBatchAnswer::Skipped { .. }
    ));
    assert!(!details.cancelled);
}

#[test]
fn ask_user_batch_accepts_empty_answers() {
    let details: AskUserBatchDetails =
        serde_json::from_value(ask_user_batch_one_question_json(json!([])))
            .expect("batch with empty answers should parse");
    assert!(details.answers.is_empty());
}

#[test]
fn ask_user_batch_rejects_unknown_fields() {
    let base = || ask_user_batch_one_question_json(json!([]));
    let mut cases = [base(), base(), base(), base()];
    cases[0]["unexpected"] = json!(true);
    cases[1]["questions"][0]["unexpected"] = json!(true);
    cases[2]["answers"] = json!([{
        "status": "answered",
        "response": {"kind": "freeform", "text": "yes"},
        "unexpected": true
    }]);
    cases[3]["answers"] = json!([{"status": "skipped", "unexpected": true}]);

    for details in cases {
        let error = serde_json::from_value::<AskUserBatchDetails>(details)
            .expect_err("batch shapes should reject unknown fields");
        assert!(
            error.to_string().contains("unexpected"),
            "expected unknown-field error, got: {error}"
        );
    }
}

#[test]
fn ask_user_batch_rejects_misaligned_answers() {
    let error = serde_json::from_value::<AskUserBatchDetails>(ask_user_batch_json(
        json!([
            {"question": "Continue?", "options": []},
            {"question": "Stop?", "options": []}
        ]),
        json!([{"status": "answered", "response": {"kind": "freeform", "text": "yes"}}]),
    ))
    .expect_err("alignment must be enforced by the type's own deserializer");
    assert!(
        error
            .to_string()
            .contains("must be empty or match questions"),
        "expected index-alignment error, got: {error}"
    );
}

#[test]
fn memory_search_tool_result_accepts_search_summary() {
    for (tool_name, output) in [
        ("memory_search", None),
        ("session_search", Some("session-123")),
    ] {
        let tool_result = parse_tool_result_message(tool_result_message_json(
            tool_name,
            vec![json!({"type": "text", "text": "no results"})],
            false,
            Some(json!({
                "success": true,
                "count": 0,
                "message": "No results found.",
                "output": output
            })),
        ));
        let Some(ToolResultDetails::SearchResult(details)) = tool_result.details else {
            panic!("expected SearchResult details for {tool_name}")
        };
        assert!(details.success);
        assert_eq!(details.count, Some(0));
        assert_eq!(details.message.as_deref(), Some("No results found."));
        assert_eq!(details.output.as_deref(), output);
    }
}

#[test]
fn direct_tool_result_details_bare_error_stays_get_search_content() {
    let details = serde_json::from_value::<ToolResultDetails>(json!({
        "error": "URL not found"
    }))
    .expect("expected bare error payload to deserialize");

    let ToolResultDetails::GetSearchContent(GetSearchContentDetails::Error(error)) = details else {
        panic!("expected GetSearchContent error details")
    };
    assert_eq!(error.error, "URL not found");
}

#[test]
fn memory_tool_result_accepts_hermes_result_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "memory",
        vec![json!({"type": "text", "text": "Entry added."})],
        false,
        Some(json!({
            "success": true,
            "target": "user",
            "entries": ["Remember this."],
            "usage": "6% — 303/5000 chars",
            "entry_count": 1,
            "message": "Entry added."
        })),
    ));
    let Some(ToolResultDetails::Memory(details)) = tool_result.details else {
        panic!("expected Memory details")
    };
    assert_eq!(details.success, Some(true));
    assert_eq!(details.target.as_deref(), Some("user"));
    assert_eq!(details.entry_count, Some(1));
    assert_eq!(details.message.as_deref(), Some("Entry added."));
}

#[test]
fn memory_tool_result_routes_bare_error_to_memory_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "memory",
        vec![json!({"type": "text", "text": "memory failed"})],
        true,
        Some(json!({
            "error": "Content is required."
        })),
    ));
    let Some(ToolResultDetails::Memory(details)) = tool_result.details else {
        panic!("expected Memory details")
    };
    assert_eq!(details.error.as_deref(), Some("Content is required."));
}

#[test]
fn memory_tool_result_accepts_empty_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "memory",
        vec![json!({"type": "text", "text": "Content is required."})],
        false,
        Some(json!({})),
    ));
    assert!(matches!(
        tool_result.details,
        Some(ToolResultDetails::Empty(_))
    ));
}

#[test]
fn memory_tool_result_preserves_empty_error_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "memory",
        vec![json!({"type": "text", "text": "Content is required."})],
        true,
        Some(json!({})),
    ));
    assert!(matches!(
        tool_result.details,
        Some(ToolResultDetails::Empty(_))
    ));
}

#[test]
fn skill_tool_result_accepts_skill_index_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "skill",
        vec![json!({"type": "text", "text": "{\"success\":true,\"skills\":[]}"})],
        false,
        Some(json!({
            "skills": [
                {
                    "skillId": "global:debug-typescript-errors",
                    "scope": "global",
                    "fileName": "SKILL.md",
                    "path": "/tmp/skills/debug-typescript-errors/SKILL.md",
                    "name": "debug-typescript-errors",
                    "description": "Use when TypeScript errors need debugging"
                }
            ]
        })),
    ));
    let Some(ToolResultDetails::Skill(details)) = tool_result.details else {
        panic!("expected Skill details")
    };
    let skills = details.skills.expect("expected skills");
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].skill_id, "global:debug-typescript-errors");
    assert_eq!(skills[0].scope, "global");
    assert_eq!(skills[0].name, "debug-typescript-errors");
}

#[test]
fn skill_tool_result_accepts_skill_index_timestamps() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "skill",
        vec![json!({"type": "text", "text": "{\"success\":true,\"skills\":[]}"})],
        false,
        Some(json!({
            "skills": [
                {
                    "skillId": "global:debug-typescript-errors",
                    "scope": "global",
                    "fileName": "SKILL.md",
                    "path": "/tmp/skills/debug-typescript-errors/SKILL.md",
                    "name": "debug-typescript-errors",
                    "description": "Use when TypeScript errors need debugging",
                    "created": "2026-05-19T00:00:00.000Z",
                    "updated": "2026-05-19T01:00:00.000Z"
                }
            ]
        })),
    ));
    let Some(ToolResultDetails::Skill(details)) = tool_result.details else {
        panic!("expected Skill details")
    };
    let skills = details.skills.expect("expected skills");
    assert_eq!(skills.len(), 1);
    assert_eq!(
        skills[0].created.as_deref(),
        Some("2026-05-19T00:00:00.000Z")
    );
    assert_eq!(
        skills[0].updated.as_deref(),
        Some("2026-05-19T01:00:00.000Z")
    );
}

#[test]
fn skill_tool_result_routes_bare_error_to_skill_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "skill",
        vec![json!({"type": "text", "text": "skill failed"})],
        true,
        Some(json!({
            "error": "skill_id is required."
        })),
    ));
    let Some(ToolResultDetails::Skill(details)) = tool_result.details else {
        panic!("expected Skill details")
    };
    assert_eq!(details.error.as_deref(), Some("skill_id is required."));
}

#[test]
fn skill_tool_result_accepts_document_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "skill",
        vec![json!({"type": "text", "text": "skill document"})],
        false,
        Some(json!({
            "success": true,
            "skillId": "project:moriarty:parse-pi-sessions",
            "scope": "project",
            "fileName": "SKILL.md",
            "path": "/tmp/skills/parse-pi-sessions/SKILL.md",
            "projectName": "moriarty",
            "name": "parse-pi-sessions",
            "displayName": "Parse Pi Sessions",
            "description": "Use when replaying pi session fixtures",
            "body": "## When to Use\nWhen parsing pi sessions.",
            "version": 3,
            "created": "2026-05-19T00:00:00.000Z",
            "updated": "2026-05-19T01:00:00.000Z"
        })),
    ));
    let Some(ToolResultDetails::Skill(details)) = tool_result.details else {
        panic!("expected Skill details")
    };
    assert_eq!(details.success, Some(true));
    assert_eq!(
        details.skill_id.as_deref(),
        Some("project:moriarty:parse-pi-sessions")
    );
    assert_eq!(details.file_name.as_deref(), Some("SKILL.md"));
    assert_eq!(details.project_name.as_deref(), Some("moriarty"));
    assert_eq!(details.version, Some(3));
    assert_eq!(
        details.body.as_deref(),
        Some("## When to Use\nWhen parsing pi sessions.")
    );
}

#[test]
fn skill_tool_result_accepts_conflict_error_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "skill",
        vec![json!({"type": "text", "text": "conflict"})],
        true,
        Some(json!({
            "success": false,
            "error": "Similar skill already exists.",
            "skillId": "global:parse-pi-sessions",
            "scope": "global",
            "fileName": "SKILL.md",
            "path": "/tmp/skills/parse-pi-sessions/SKILL.md",
            "conflictType": "similar-name",
            "similarSkillIds": ["global:parse-pi-sessions-v2"],
            "suggestedAction": "patch"
        })),
    ));
    let Some(ToolResultDetails::Skill(details)) = tool_result.details else {
        panic!("expected Skill details")
    };
    assert_eq!(details.success, Some(false));
    assert_eq!(
        details.error.as_deref(),
        Some("Similar skill already exists.")
    );
    assert_eq!(details.conflict_type.as_deref(), Some("similar-name"));
    assert_eq!(
        details.similar_skill_ids,
        Some(vec!["global:parse-pi-sessions-v2".to_string()])
    );
    assert_eq!(details.suggested_action.as_deref(), Some("patch"));
}

#[test]
fn skill_tool_result_accepts_empty_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "skill",
        vec![json!({"type": "text", "text": "skill_id is required."})],
        false,
        Some(json!({})),
    ));
    assert!(matches!(
        tool_result.details,
        Some(ToolResultDetails::Empty(_))
    ));
}

#[test]
fn skill_tool_result_preserves_empty_error_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "skill",
        vec![json!({"type": "text", "text": "skill_id is required."})],
        true,
        Some(json!({})),
    ));
    assert!(matches!(
        tool_result.details,
        Some(ToolResultDetails::Empty(_))
    ));
}

#[test]
fn subagent_tool_result_accepts_all_mode_values() {
    for (wire_mode, expected_mode) in [
        ("async", SubagentResultMode::Async),
        ("chain", SubagentResultMode::Chain),
        ("management", SubagentResultMode::Management),
        ("parallel", SubagentResultMode::Parallel),
        ("single", SubagentResultMode::Single),
        ("workflow", SubagentResultMode::Workflow),
    ] {
        let tool_result = parse_tool_result_message(tool_result_message_json(
            "subagent",
            vec![json!({"type": "text", "text": "finished"})],
            false,
            Some(json!({
                "mode": wire_mode,
                "results": [{"agent": "code-quality-reviewer"}]
            })),
        ));
        let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
            panic!("expected Subagent details for mode {wire_mode}")
        };
        assert_eq!(details.mode, expected_mode);
    }
}

/// Parallel subagent runs populate the closed `mode` enum and can return
/// more than one result summary.
#[test]
fn subagent_tool_result_accepts_parallel_mode() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "parallel run complete"})],
        false,
        Some(json!({
            "mode": "parallel",
            "results": [
                {"agent": "alpha"},
                {"agent": "beta"}
            ]
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    assert_eq!(details.mode, SubagentResultMode::Parallel);
    assert_eq!(details.results.len(), 2);
    assert_eq!(details.results[0].agent.as_deref(), Some("alpha"));
    assert_eq!(details.results[1].agent.as_deref(), Some("beta"));
}

#[test]
fn subagent_tool_result_accepts_workflow_graph() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "parallel run queued"})],
        false,
        Some(json!({
            "mode": "parallel",
            "results": [{"agent": "scout"}],
            "workflowGraph": {
                "runId": "run_42",
                "mode": "parallel",
                "phases": [{"name": "review"}],
                "nodes": [{
                    "id": "group-1",
                    "kind": "parallel-group",
                    "label": "Reviewers",
                    "status": "running",
                    "stepIndex": 0,
                    "children": [{
                        "id": "agent-1",
                        "kind": "agent",
                        "status": "running",
                        "stepIndex": 1,
                        "agent": "scout",
                        "flatIndex": 0,
                        "structured": true
                    }]
                }]
            }
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };

    let graph = details.workflow_graph.expect("expected workflow graph");
    assert_eq!(graph.run_id, "run_42");
    assert_eq!(graph.mode, "parallel");
    let phases: Vec<Value> = graph.phases.into_iter().map(|b| b.0).collect();
    assert_eq!(phases, vec![json!({"name": "review"})]);

    let group = &graph.nodes[0];
    assert_eq!(group.id, "group-1");
    assert_eq!(group.kind, "parallel-group");
    assert_eq!(group.label.as_deref(), Some("Reviewers"));
    assert_eq!(group.status, "running");
    assert_eq!(group.step_index, 0);
    assert!(group.agent.is_none());
    assert!(group.flat_index.is_none());
    assert!(group.structured.is_none());

    let children = group.children.as_ref().expect("expected children");
    assert_eq!(children.len(), 1);
    let child = &children[0];
    assert_eq!(child.id, "agent-1");
    assert_eq!(child.kind, "agent");
    assert_eq!(child.agent.as_deref(), Some("scout"));
    assert_eq!(child.flat_index, Some(0));
    assert_eq!(child.structured, Some(true));
    assert_eq!(child.status, "running");
    assert_eq!(child.step_index, 1);
    assert!(child.children.is_none());
}

#[test]
fn workflow_graph_rejects_unknown_node_field() {
    let err = parse_err(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "ok"})],
        false,
        Some(json!({
            "mode": "parallel",
            "results": [{"agent": "scout"}],
            "workflowGraph": {
                "runId": "r",
                "mode": "parallel",
                "nodes": [{
                    "id": "n1",
                    "kind": "agent",
                    "status": "running",
                    "stepIndex": 0,
                    "agent": "a",
                    "flatIndex": 0,
                    "structured": false,
                    "extraField": "should be rejected"
                }]
            }
        })),
    ));
    let msg = err.to_string();
    assert!(
        msg.contains("unknown field") && msg.contains("extraField"),
        "expected unknown field rejection, got: {msg}"
    );
}

#[test]
fn workflow_graph_rejects_unknown_graph_field() {
    let err = parse_err(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "ok"})],
        false,
        Some(json!({
            "mode": "parallel",
            "results": [{"agent": "scout"}],
            "workflowGraph": {
                "runId": "r",
                "mode": "parallel",
                "unexpected": true
            }
        })),
    ));
    let msg = err.to_string();
    assert!(
        msg.contains("unknown field") && msg.contains("unexpected"),
        "expected unknown field rejection, got: {msg}"
    );
}

#[test]
fn subagent_tool_result_rejects_unknown_mode() {
    let err = parse_err(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "unknown mode"})],
        false,
        Some(json!({
            "mode": "queued",
            "results": [{"agent": "scout"}]
        })),
    ));
    let msg = err.to_string();
    assert!(
        msg.contains("queued"),
        "expected parse error to mention queued, got: {msg}"
    );
}

/// `instinct_write` emits a small `details` payload that the parser must route
/// to its own variant rather than letting the untagged dispatch fall through
/// to a different `Details` shape. Pinning the closed enum on `action` also
/// guards against silent drops if pi adds a new outcome string upstream.
#[test]
fn instinct_write_tool_result_routes_to_dedicated_details_variant() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "instinct_write",
        vec![json!({
            "type": "text",
            "text": "Created instinct: pulumi-vitest-unhandled-rejection-cascade"
        })],
        false,
        Some(json!({
            "id": "pulumi-vitest-unhandled-rejection-cascade",
            "action": "created"
        })),
    ));
    let Some(ToolResultDetails::InstinctWrite(details)) = tool_result.details else {
        panic!("expected InstinctWrite details")
    };
    assert_eq!(details.id, "pulumi-vitest-unhandled-rejection-cascade");
    assert_eq!(details.action, InstinctWriteAction::Created);
}

/// Companion to `instinct_write_tool_result_routes_to_dedicated_details_variant`:
/// the closed `InstinctWriteAction` enum has two arms (`Created`, `Updated`),
/// and a positive test that only exercises `"created"` would not catch the
/// accidental removal or rename of the `Updated` arm.
#[test]
fn instinct_write_tool_result_accepts_updated_action() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "instinct_write",
        vec![json!({
            "type": "text",
            "text": "Updated instinct: pulumi-vitest-unhandled-rejection-cascade"
        })],
        false,
        Some(json!({
            "id": "pulumi-vitest-unhandled-rejection-cascade",
            "action": "updated"
        })),
    ));
    let Some(ToolResultDetails::InstinctWrite(details)) = tool_result.details else {
        panic!("expected InstinctWrite details")
    };
    assert_eq!(details.action, InstinctWriteAction::Updated);
}

/// Pins the closed-enum claim: an unknown `action` string must fail loudly
/// rather than be silently absorbed by a relaxed `String` fallback.
#[test]
fn instinct_write_tool_result_rejects_unknown_action() {
    assert_parse_error_contains_any(
        "rejects unknown instinct_write action",
        tool_result_message_json(
            "instinct_write",
            vec![json!({"type": "text", "text": "Unknown instinct_write action"})],
            false,
            Some(json!({
                "id": "pulumi-vitest-unhandled-rejection-cascade",
                "action": "unchanged"
            })),
        ),
        &["did not match any variant", "unknown variant", "unchanged"],
    );
}

/// Pins `deny_unknown_fields` on `InstinctWriteDetails`. Without this test
/// a regression that loosened the struct (or the untagged dispatch silently
/// re-routing the payload) could pass unnoticed.
#[test]
fn instinct_write_tool_result_rejects_unknown_detail_field() {
    assert_parse_error_contains_any(
        "rejects unknown instinct_write detail field",
        tool_result_message_json(
            "instinct_write",
            vec![json!({"type": "text", "text": "Created instinct"})],
            false,
            Some(json!({
                "id": "pulumi-vitest-unhandled-rejection-cascade",
                "action": "created",
                "scope": "user"
            })),
        ),
        &["did not match any variant", "unknown field", "scope"],
    );
}

/// Pins the camelCase `outputReference` field name on subagent tool results.
#[test]
fn subagent_tool_result_accepts_output_reference() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "saved output"})],
        false,
        Some(json!({
            "mode": "parallel",
            "runId": "e6e4aed9",
            "results": [{
                "agent": "code-quality-reviewer",
                "outputMode": "inline",
                "outputReference": {
                    "path": "/tmp/review.md",
                    "bytes": 3179,
                    "lines": 62,
                    "message": "Output saved to: /tmp/review.md"
                }
            }]
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    assert_eq!(details.run_id.as_deref(), Some("e6e4aed9"));
    let summary = &details.results[0];
    assert_eq!(summary.output_mode.as_deref(), Some("inline"));
    assert_eq!(
        summary.output_reference,
        Some(SubagentOutputReference {
            path: PathBuf::from("/tmp/review.md"),
            bytes: 3179,
            lines: 62,
            message: "Output saved to: /tmp/review.md".to_string(),
        })
    );
}

#[test]
fn subagent_tool_result_accepts_active_long_running_control_event() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "3/3 succeeded"})],
        false,
        Some(json!({
            "mode": "parallel",
            "results": [{
                "agent": "code-quality-reviewer",
                "controlEvents": [{
                    "type": "active_long_running",
                    "to": "active_long_running",
                    "ts": 1777657840252_u64,
                    "runId": "b48327c8",
                    "agent": "code-quality-reviewer",
                    "index": 0,
                    "message": "code-quality-reviewer is still active but long-running",
                    "reason": "turn_threshold",
                    "turns": 15,
                    "tokens": 121069,
                    "toolCount": 44,
                    "currentTool": "read",
                    "currentToolDurationMs": 1500,
                    "currentPath": "charts/temporal/values.yaml",
                    "elapsedMs": 97198
                }]
            }]
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    let events = details.results[0]
        .control_events
        .as_ref()
        .expect("expected controlEvents");
    assert_eq!(events.len(), 1);
    let SubagentControlEvent::ActiveLongRunning(event) = &events[0] else {
        panic!("expected active_long_running event")
    };
    assert_eq!(event.from, None);
    assert_eq!(event.to, "active_long_running");
    assert_eq!(event.ts, 1777657840252);
    assert_eq!(event.run_id, "b48327c8");
    assert_eq!(event.agent, "code-quality-reviewer");
    assert_eq!(event.index, 0);
    assert_eq!(
        event.message,
        "code-quality-reviewer is still active but long-running"
    );
    assert_eq!(event.reason, "turn_threshold");
    assert_eq!(event.turns, Some(15));
    assert_eq!(event.tokens, Some(121069));
    assert_eq!(event.tool_count, Some(44));
    assert_eq!(event.current_tool.as_deref(), Some("read"));
    assert_eq!(event.current_tool_duration_ms, Some(1500));
    assert_eq!(
        event.current_path,
        Some(PathBuf::from("charts/temporal/values.yaml"))
    );
    assert_eq!(event.elapsed_ms, Some(Decimal::from(97198)));
}

#[test]
fn subagent_tool_result_accepts_needs_attention_control_event() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "needs attention"})],
        false,
        Some(json!({
            "mode": "parallel",
            "results": [{
                "agent": "documentation-reviewer",
                "controlEvents": [{
                    "type": "needs_attention",
                    "from": "active_long_running",
                    "to": "needs_attention",
                    "ts": 1777921594147_u64,
                    "runId": "8784581c",
                    "agent": "documentation-reviewer",
                    "index": 2,
                    "message": "documentation-reviewer needs attention (no observed activity for 60s)",
                    "reason": "idle",
                    "turns": 12,
                    "tokens": 71740,
                    "toolCount": 54,
                    "currentTool": "intercom",
                    "currentToolDurationMs": 60617,
                    "currentPath": "/Users/brendan/src/hydrogen-cloud/review-documentation-3.md",
                    "elapsedMs": 60887
                }]
            }]
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    let events = details.results[0]
        .control_events
        .as_ref()
        .expect("expected controlEvents");
    assert_eq!(events.len(), 1);
    let SubagentControlEvent::NeedsAttention(event) = &events[0] else {
        panic!("expected needs_attention event")
    };
    assert_eq!(event.from.as_deref(), Some("active_long_running"));
    assert_eq!(event.to, "needs_attention");
    assert_eq!(event.ts, 1777921594147);
    assert_eq!(event.run_id, "8784581c");
    assert_eq!(event.agent, "documentation-reviewer");
    assert_eq!(event.index, 2);
    assert_eq!(
        event.message,
        "documentation-reviewer needs attention (no observed activity for 60s)"
    );
    assert_eq!(event.reason, "idle");
    assert_eq!(event.turns, Some(12));
    assert_eq!(event.tokens, Some(71740));
    assert_eq!(event.tool_count, Some(54));
    assert_eq!(event.current_tool.as_deref(), Some("intercom"));
    assert_eq!(event.current_tool_duration_ms, Some(60617));
    assert_eq!(
        event.current_path,
        Some(PathBuf::from(
            "/Users/brendan/src/hydrogen-cloud/review-documentation-3.md"
        ))
    );
    assert_eq!(event.elapsed_ms, Some(Decimal::from(60887)));
}

#[test]
fn subagent_tool_result_accepts_budget_transcript_timeout_and_deadline_fields() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "complete"})],
        false,
        Some(json!({
            "mode": "parallel",
            "results": [{
                "agent": "reviewer",
                "toolBudget": {"soft": 20, "hard": 30, "block": ["bash"]},
                "turnBudget": {"maxTurns": 10, "graceTurns": 3},
                "turnBudgetExceeded": true,
                "wrapUpRequested": true,
                "transcriptPath": "/tmp/transcript.jsonl"
            }],
            "timeoutMs": 600000,
            "deadlineAt": 1783906909078u64,
            "totalChildUsage": {"input": 100, "output": 50, "cacheRead": 10, "cacheWrite": 5, "cost": "0.05", "turns": 3},
            "totalCost": {"inputTokens": 1000, "outputTokens": 500, "costUsd": 0.05}
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    let result = &details.results[0];
    let tb = result.tool_budget.as_ref().expect("expected toolBudget");
    assert_eq!(tb.soft, Some(20));
    assert_eq!(tb.hard, 30);
    assert_eq!(
        tb.block,
        Some(SubagentBlock::List(vec!["bash".to_string()]))
    );
    assert!(result.turn_budget.is_some());
    let trnb = result.turn_budget.as_ref().unwrap();
    assert_eq!(trnb.max_turns, 10);
    assert_eq!(trnb.grace_turns, 3);
    assert_eq!(result.turn_budget_exceeded, Some(true));
    assert_eq!(result.wrap_up_requested, Some(true));
    assert_eq!(
        result.transcript_path,
        Some(PathBuf::from("/tmp/transcript.jsonl"))
    );
    let cu = details.total_child_usage.as_ref().unwrap();
    assert_eq!(cu.input, 100);
    assert_eq!(cu.output, 50);
    assert_eq!(cu.cache_read, 10);
    assert_eq!(cu.cache_write, 5);
    assert_eq!(cu.cost.to_string(), "0.05");
    assert_eq!(cu.turns, 3);
    let tc = details.total_cost.as_ref().unwrap();
    assert_eq!(tc.input_tokens, 1000);
    assert_eq!(tc.output_tokens, 500);
    assert_eq!(tc.cost_usd.to_string(), "0.05");
    assert_eq!(details.timeout_ms, Some(600000));
    assert_eq!(details.deadline_at, Some(1783906909078));
}

#[test]
fn subagent_tool_result_accepts_steering_details() {
    for delivery_status in [None, Some("delivered")] {
        let mut steering = json!({
            "requestId": "c50b508f-1203-416c-a07b-390e49ea6c7a",
            "state": "delivered",
            "sourceRunId": "47ee1204-caf9-4740-bc72-0c51685e5808",
            "targets": [
                {"index": 0, "state": "delivered", "deliveredAt": 1785310395431_u64},
                {"index": 1, "state": "pending"}
            ]
        });
        if let Some(delivery_status) = delivery_status {
            steering
                .as_object_mut()
                .expect("steering is an object")
                .insert("deliveryStatus".to_string(), json!(delivery_status));
        }

        let tool_result = parse_tool_result_message(tool_result_message_json(
            "subagent",
            vec![json!({"type": "text", "text": "Steering delivered"})],
            false,
            Some(json!({
                "mode": "management",
                "results": [],
                "steering": steering
            })),
        ));
        let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
            panic!("expected Subagent details")
        };
        assert_eq!(details.mode, SubagentResultMode::Management);
        assert!(details.results.is_empty());
        let steering = details.steering.as_ref().expect("expected steering");
        assert_eq!(steering.request_id, "c50b508f-1203-416c-a07b-390e49ea6c7a");
        assert_eq!(steering.state, "delivered");
        assert_eq!(steering.delivery_status.as_deref(), delivery_status);
        assert_eq!(
            steering.source_run_id,
            "47ee1204-caf9-4740-bc72-0c51685e5808"
        );
        assert_eq!(steering.targets.len(), 2);
        assert_eq!(steering.targets[0].index, 0);
        assert_eq!(steering.targets[0].state, "delivered");
        assert_eq!(steering.targets[0].delivered_at, Some(1785310395431));
        assert_eq!(steering.targets[1].index, 1);
        assert_eq!(steering.targets[1].state, "pending");
        assert_eq!(steering.targets[1].delivered_at, None);
    }
}

#[test]
fn subagent_tool_result_rejects_unknown_steering_field() {
    // Pins `deny_unknown_fields` on `SubagentSteeringDetails` so pi-side
    // schema additions to the steering payload surface as loud errors.
    assert_parse_error_contains_any(
        "subagent rejects unknown steering field",
        tool_result_message_json(
            "subagent",
            vec![json!({"type": "text", "text": "steered"})],
            false,
            Some(json!({
                "mode": "management",
                "results": [],
                "steering": {
                    "requestId": "req",
                    "state": "delivered",
                    "sourceRunId": "run",
                    "bogus": true,
                    "targets": []
                }
            })),
        ),
        &["bogus", "unknown field", "did not match any variant"],
    );
}

#[test]
fn subagent_tool_result_rejects_unknown_steering_target_field() {
    // Pins `deny_unknown_fields` on `SubagentSteeringTarget` so pi-side
    // schema additions inside a target entry surface as loud errors.
    assert_parse_error_contains_any(
        "subagent rejects unknown steering target field",
        tool_result_message_json(
            "subagent",
            vec![json!({"type": "text", "text": "steered"})],
            false,
            Some(json!({
                "mode": "management",
                "results": [],
                "steering": {
                    "requestId": "req",
                    "state": "delivered",
                    "sourceRunId": "run",
                    "targets": [
                        {"index": 0, "state": "pending", "bogus": true}
                    ]
                }
            })),
        ),
        &["bogus", "unknown field", "did not match any variant"],
    );
}

#[test]
fn subagent_wait_tool_result_accepts_management_completions() {
    for (archive_path, expected_archive_path) in [
        (None, None),
        (
            Some("/tmp/output-archives/8ed59eb6.json"),
            Some(PathBuf::from("/tmp/output-archives/8ed59eb6.json")),
        ),
    ] {
        let mut completion = json!({
            "runId": "8ed59eb6-c8f5-4814-9b93-bace8d289649",
            "agent": "workflow",
            "mode": "workflow",
            "state": "complete",
            "success": true,
            "results": [
                {
                    "agent": "code-reviewer",
                    "runId": "6fdd5244",
                    "success": true,
                    "outputState": "present",
                    "artifactPaths": {"outputPath": "/sessions/6fdd5244/run-0/session.jsonl"}
                },
                {
                    "agent": "code-reviewer",
                    "runId": "8b898e80",
                    "success": false,
                    "outputState": "present"
                },
                {
                    "success": false,
                    "outputState": "present"
                },
                {
                    "agent": "code-quality-reviewer",
                    "success": true,
                    "outputState": "present",
                    "model": "openai-codex/gpt-5.6-sol:high",
                    "artifactPaths": {
                        "inputPath": "/artifacts/0c1574bd_input.md",
                        "outputPath": "/artifacts/0c1574bd_output.md",
                        "jsonlPath": "/artifacts/0c1574bd.jsonl",
                        "transcriptPath": "/artifacts/0c1574bd_transcript.jsonl",
                        "metadataPath": "/artifacts/0c1574bd_meta.json"
                    }
                }
            ]
        });
        if let Some(archive_path) = archive_path {
            completion
                .as_object_mut()
                .expect("completion is an object")
                .insert("archivePath".to_string(), json!(archive_path));
        }

        let tool_result = parse_tool_result_message(tool_result_message_json(
            "subagent_wait",
            vec![json!({"type": "text", "text": "Waited 2m34s; done. Outcome: 1 complete."})],
            false,
            Some(json!({
                "mode": "management",
                "results": [],
                "completions": [completion]
            })),
        ));
        let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
            panic!("expected Subagent details")
        };
        assert_eq!(details.mode, SubagentResultMode::Management);
        assert!(details.results.is_empty());
        let Some(SubagentWaitOutcome::Completed(completions)) = details.wait_outcome() else {
            panic!("expected completed wait outcome")
        };
        let [completion] = completions.as_slice() else {
            panic!("expected exactly one completion")
        };
        assert_eq!(completion.run_id, "8ed59eb6-c8f5-4814-9b93-bace8d289649");
        assert_eq!(completion.agent, "workflow");
        assert_eq!(completion.mode, SubagentResultMode::Workflow);
        assert_eq!(completion.state, "complete");
        assert!(completion.success);
        assert_eq!(completion.archive_path, expected_archive_path);
        let [succeeded, failed, unidentified, full_artifacts] = completion.results.as_slice()
        else {
            panic!("expected four child results")
        };
        assert_eq!(succeeded.agent.as_deref(), Some("code-reviewer"));
        assert_eq!(succeeded.run_id.as_deref(), Some("6fdd5244"));
        assert!(succeeded.success);
        assert_eq!(succeeded.output_state, "present");
        assert_eq!(succeeded.model, None);
        let succeeded_paths = succeeded
            .artifact_paths
            .as_ref()
            .expect("successful child has an output path");
        assert_eq!(
            succeeded_paths.output_path,
            PathBuf::from("/sessions/6fdd5244/run-0/session.jsonl")
        );
        assert_eq!(succeeded_paths.input_path, None);
        assert_eq!(succeeded_paths.jsonl_path, None);
        assert_eq!(succeeded_paths.metadata_path, None);
        assert_eq!(succeeded_paths.transcript_path, None);
        assert!(!failed.success);
        assert_eq!(failed.artifact_paths, None);
        assert_eq!(unidentified.agent, None);
        assert_eq!(unidentified.run_id, None);
        assert!(!unidentified.success);
        assert_eq!(unidentified.artifact_paths, None);
        assert_eq!(
            full_artifacts.agent.as_deref(),
            Some("code-quality-reviewer")
        );
        assert_eq!(full_artifacts.run_id, None);
        assert_eq!(
            full_artifacts.model.as_deref(),
            Some("openai-codex/gpt-5.6-sol:high")
        );
        let full_paths = full_artifacts
            .artifact_paths
            .as_ref()
            .expect("expected the full artifact path set");
        assert_eq!(
            full_paths.output_path,
            PathBuf::from("/artifacts/0c1574bd_output.md")
        );
        assert_eq!(
            full_paths.input_path,
            Some(PathBuf::from("/artifacts/0c1574bd_input.md"))
        );
        assert_eq!(
            full_paths.jsonl_path,
            Some(PathBuf::from("/artifacts/0c1574bd.jsonl"))
        );
        assert_eq!(
            full_paths.metadata_path,
            Some(PathBuf::from("/artifacts/0c1574bd_meta.json"))
        );
        assert_eq!(
            full_paths.transcript_path,
            Some(PathBuf::from("/artifacts/0c1574bd_transcript.jsonl"))
        );
    }
}

#[test]
fn subagent_details_passthroughs_extension_owned_fields() {
    let expected = json!({
        "mode": "workflow",
        "results": [],
        "agentCapabilities": {"sentinel": true},
        "preflight": {"version": 1, "lanes": [{"key": "repo-map"}]},
        "activeAsyncCapacity": {"used": 0, "limit": 0},
        "runFanoutBudget": {"used": 0, "limit": 2, "remaining": 2},
        "workflowChildren": {"version": 1, "children": []},
        "workflow": {"trace": [], "emits": [], "console": []},
        "workflowReceiptPath": "/tmp/run/workflow-receipt.json"
    });
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "Run fan-out: 0/2 used"})],
        false,
        Some(expected.clone()),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    assert_eq!(
        serde_json::to_value(&details).expect("serialize subagent details"),
        expected
    );
}

#[test]
fn is_subagent_transcript_artifact_matches_by_suffix_location_agnostically() {
    // Positive: any `<runId>_<agent>_transcript.jsonl` basename matches.
    assert!(is_subagent_transcript_artifact(Path::new(
        "/sessions/proj/subagent-artifacts/00e44314_scout_transcript.jsonl"
    )));
    assert!(is_subagent_transcript_artifact(Path::new(
        "00e44314_scout_transcript.jsonl"
    )));
    // Negatives: the child run's own transcript must still parse, a name
    // without the `_`-separated prefix is not an artifact, and non-UTF8
    // basenames fail closed (no skip) rather than matching.
    assert!(!is_subagent_transcript_artifact(Path::new(
        "/sessions/proj/run-0/session.jsonl"
    )));
    assert!(!is_subagent_transcript_artifact(Path::new(
        "/sessions/proj/transcript.jsonl"
    )));
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let non_utf8 = Path::new(std::ffi::OsStr::from_bytes(b"/tmp/ff\xff_transcript.jsonl"));
        assert!(!is_subagent_transcript_artifact(non_utf8));
    }
}

#[test]
fn tool_result_message_parses_optional_usage() {
    // `usage` is threaded by hand through the custom deserializer, so the
    // test pins both the present and absent cases to catch a dropped field.
    let mut with_usage = tool_result_message_json(
        "bg_wait",
        vec![json!({"type": "text", "text": "Waited 2m10s; done."})],
        false,
        None,
    );
    with_usage["message"]["usage"] = json!({
        "input": 275087,
        "output": 30956,
        "cacheRead": 954304,
        "cacheWrite": 0,
        "totalTokens": 1260347,
        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": "0.3793"}
    });
    let tool_result = parse_tool_result_message(with_usage);
    let usage = tool_result.usage.expect("expected usage");
    assert_eq!(usage.input, 275087);
    assert_eq!(usage.output, 30956);
    assert_eq!(usage.total_tokens, 1260347);
    assert_eq!(usage.cost.total, Decimal::from_str_exact("0.3793").unwrap());

    let without_usage = parse_tool_result_message(tool_result_message_json(
        "bg_wait",
        vec![json!({"type": "text", "text": "done"})],
        false,
        None,
    ));
    assert_eq!(without_usage.usage, None);
}

#[test]
fn custom_message_subagent_incremental_child_notify_parses_without_details() {
    match parse_custom_message_payload(
        "Workflow child completed: **host-config**",
        "subagent-incremental-child-notify",
        None,
    ) {
        CustomMessagePayload::SubagentIncrementalChildNotify => {}
        other => panic!("expected SubagentIncrementalChildNotify, got {other:?}"),
    }
}

#[test]
fn subagent_supervisor_request_accepts_async_correlation_fields() {
    let line = parse(json!({
        "type": "custom_message",
        "customType": "subagent_supervisor_request",
        "content": "Progress update",
        "display": false,
        "details": {
            "id": "req-9",
            "reason": "interview_request",
            "expectsReply": false,
            "runId": "run-7",
            "agent": "researcher",
            "childIndex": 0,
            "requestId": "00e190ab-4d82-413a-b79d-9390544ac39c",
            "childTarget": "subagent-researcher-run-7-1",
            "requestBody": "UPDATE: research complete",
            "replyHint": "subagent_supervisor({ action: \"reply\", replyTo: \"req-9\" })",
            "interview": {
                "blocking_issue": "All mcp tool calls are rejected by auto-approval",
                "questions": [{"question": "Retry the diff call?"}],
            },
        },
        "id": "cm-9",
        "parentId": "msg-9",
        "timestamp": FIXED_TIMESTAMP,
    }));
    let PiLogLine::CustomMessage(msg) = line else {
        panic!("expected custom_message")
    };
    let CustomMessagePayload::SubagentSupervisorRequest(req) = &msg.payload else {
        panic!("expected SubagentSupervisorRequest")
    };
    assert_eq!(
        req.request_id.as_deref(),
        Some("00e190ab-4d82-413a-b79d-9390544ac39c")
    );
    assert_eq!(
        req.child_target.as_deref(),
        Some("subagent-researcher-run-7-1")
    );
    assert_eq!(
        req.request_body.as_deref(),
        Some("UPDATE: research complete")
    );
    assert_eq!(
        req.reply_hint.as_deref(),
        Some("subagent_supervisor({ action: \"reply\", replyTo: \"req-9\" })")
    );
    // The interview payload is extension-defined (pi-subagents types it
    // `unknown`), so it must round-trip untouched rather than being
    // shape-checked.
    assert_eq!(
        req.interview,
        Some(JsonBlob(json!({
            "blocking_issue": "All mcp tool calls are rejected by auto-approval",
            "questions": [{"question": "Retry the diff call?"}],
        })))
    );
}

// The parent's answer to the request above, recorded as its own custom line.
#[test]
fn subagent_supervisor_reply_parses() {
    let payload = parse_custom_payload(
        "subagent_supervisor_reply",
        json!({
            "requestId": "00e190ab-4d82-413a-b79d-9390544ac39c",
            "reason": "need_decision",
            "runId": "run-7",
            "agent": "researcher",
            "childIndex": 0,
            "childTarget": "subagent-researcher-run-7-1",
            "message": "Approved: one fresh retry.",
            "createdAt": 1789492170348_u64
        }),
    );
    let CustomPayload::SubagentSupervisorReply(reply) = payload else {
        panic!("expected SubagentSupervisorReply")
    };
    assert_eq!(reply.request_id, "00e190ab-4d82-413a-b79d-9390544ac39c");
    assert_eq!(
        reply.child_target.as_deref(),
        Some("subagent-researcher-run-7-1")
    );
    assert_eq!(reply.message, "Approved: one fresh retry.");
    assert_eq!(reply.created_at, 1789492170348);
}

#[test]
fn subagent_control_event_accepts_newer_optional_fields() {
    match parse_custom_message_payload(
        "Subagent needs attention: test-quality-reviewer",
        "subagent_control_notice",
        Some(json!({
            "event": {
                "type": "needs_attention",
                "to": "needs_attention",
                "ts": 1777921594147_u64,
                "runId": "f62935d9",
                "agent": "test-quality-reviewer",
                "index": 0,
                "message": "tool mcp open for 240s",
                "reason": "tool_held_open",
                "workflowKey": "review-test-quality",
                "taskPreview": "[prompt redacted]",
                "toolCallId": "call_3wtSYa6Qj9Wb9bkWWPJZMIcS"
            },
            "source": "async",
            "noticeText": "Subagent needs attention"
        })),
    ) {
        CustomMessagePayload::SubagentControlNotice(details) => {
            let SubagentControlEvent::NeedsAttention(event) = details.event else {
                panic!("expected needs_attention event")
            };
            assert_eq!(event.workflow_key.as_deref(), Some("review-test-quality"));
            assert_eq!(event.task_preview.as_deref(), Some("[prompt redacted]"));
            assert_eq!(
                event.tool_call_id.as_deref(),
                Some("call_3wtSYa6Qj9Wb9bkWWPJZMIcS")
            );
        }
        other => panic!("expected SubagentControlNotice, got {other:?}"),
    }
}

// A wait that returns while background work is still running reports why it stopped instead of
// the completions a finished wait carries.
#[test]
fn bg_wait_reports_early_return_status() {
    let tool_result = tool_result_with_details(
        "bg_wait",
        json!({
            "mode": "management",
            "results": [],
            "wait": {
                "reason": "supervisor_request",
                "timedOut": false,
                "activeRunIds": ["3ae4bda9-09e6-4d2e-b347-fd94c87f4e63"],
                "activeProviderItems": []
            }
        }),
    );
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    let Some(SubagentWaitOutcome::EarlyReturn(wait)) = details.wait_outcome() else {
        panic!("expected early-return wait outcome")
    };
    assert_eq!(
        wait,
        SubagentWaitStatus {
            reason: "supervisor_request".to_string(),
            timed_out: false,
            active_run_ids: vec!["3ae4bda9-09e6-4d2e-b347-fd94c87f4e63".to_string()],
            active_provider_items: vec![],
        }
    );
    let serialized = serde_json::to_value(details).expect("subagent details serialize");
    assert!(serialized.get("waitOutcome").is_none());
    assert_eq!(serialized["wait"]["reason"], "supervisor_request");
}

#[test]
fn bg_wait_rejects_completed_and_early_return_outcomes() {
    let err = parse_tool_result_details(
        "bg_wait",
        json!({
            "mode": "management",
            "results": [],
            "completions": [],
            "wait": {
                "reason": "supervisor_request",
                "timedOut": false,
                "activeRunIds": [],
                "activeProviderItems": []
            }
        }),
    )
    .expect_err("bg_wait cannot be both completed and an early return");
    assert!(err.to_string().contains("mutually exclusive"));
}

#[test]
fn subagent_timeout_recovery_rejects_unknown_statuses() {
    let base = json!({"termination": "stopped", "changedFiles": []});
    serde_json::from_value::<SubagentTimeoutRecovery>(base.clone())
        .expect("optional recovery fields may be absent");

    let mut with_status = base.clone();
    with_status["reportStatus"] = json!("not-requested");
    serde_json::from_value::<SubagentTimeoutRecovery>(with_status)
        .expect("not-requested report status should parse");

    for (field, value) in [("termination", "expired"), ("reportStatus", "pending")] {
        let mut invalid = base.clone();
        invalid[field] = json!(value);
        assert!(serde_json::from_value::<SubagentTimeoutRecovery>(invalid).is_err());
    }
}

#[test]
fn subagent_wait_completion_accepts_workflow_and_usage_fields() {
    let completions = parse_subagent_wait_completions_for_tool(
        "bg_wait",
        json!([{
            "runId": "f077ede7",
            "agent": "workflow",
            "mode": "workflow",
            "workflowReceiptPath": "/tmp/run/workflow-receipt.json",
            "workflowChildren": {"version": 1, "children": []},
            "state": "complete",
            "success": true,
            "results": [{
                "agent": "strong_worker",
                "runId": "a0d3ac26",
                "success": true,
                "outputState": "present",
                "usage": {"input": 83806, "output": 8008, "cacheRead": 923392, "cacheWrite": 0, "cost": "2.161852", "turns": 17},
                "sessionFile": "/sessions/a0d3ac26/run-0/session.jsonl",
                "structuredOutput": {"verdict": "pass"},
                "timeoutRecovery": {
                    "termination": "timed-out",
                    "changedFiles": ["/tmp/changed.rs"],
                    "truncated": true,
                    "recoveryNeeded": true,
                    "reason": "timed-out-with-dirty-worktree",
                    "reportStatus": "missing"
                }
            }]
        }]),
    );
    let [completion] = completions.as_slice() else {
        panic!("expected exactly one completion")
    };
    assert_eq!(
        completion.workflow_receipt_path,
        Some(PathBuf::from("/tmp/run/workflow-receipt.json"))
    );
    let [child] = completion.results.as_slice() else {
        panic!("expected one child result")
    };
    assert_eq!(
        child.usage.as_ref().expect("expected child usage").turns,
        17
    );
    assert_eq!(
        child.session_file,
        Some(PathBuf::from("/sessions/a0d3ac26/run-0/session.jsonl"))
    );
    assert_eq!(
        child.structured_output.as_deref().map(|blob| &blob.0),
        Some(&json!({"verdict": "pass"}))
    );
    assert_eq!(
        child.timeout_recovery,
        Some(SubagentTimeoutRecovery {
            termination: SubagentTimeoutTermination::TimedOut,
            changed_files: vec!["/tmp/changed.rs".into()],
            truncated: Some(true),
            recovery_needed: Some(true),
            reason: Some(SubagentTimeoutRecoveryReason::TimedOutWithDirtyWorktree),
            report_status: Some(SubagentTimeoutReportStatus::Missing),
        })
    );
}

#[test]
fn subagent_wait_completion_accepts_structured_output_path() {
    // Newer completions record where the structured output was persisted
    // beside the inline payload; both may appear at once (observed on a
    // documentation-reviewer bg_wait completion).
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "bg_wait",
        vec![json!({"type": "text", "text": "Waited 35.1s; done."})],
        false,
        Some(json!({
            "mode": "management",
            "results": [],
            "completions": [{
                "runId": "47deace6",
                "agent": "documentation-reviewer",
                "mode": "single",
                "state": "complete",
                "success": true,
                "results": [{
                    "agent": "documentation-reviewer",
                    "success": true,
                    "outputState": "present",
                    "structuredOutput": {"status": "PASS"},
                    "structuredOutputPath": "/tmp/run/structured-output/output.json"
                }]
            }]
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    let Some(SubagentWaitOutcome::Completed(completions)) = details.wait_outcome() else {
        panic!("expected completed wait outcome")
    };
    let [child] = completions[0].results.as_slice() else {
        panic!("expected one child result")
    };
    assert_eq!(
        child.structured_output_path,
        Some(PathBuf::from("/tmp/run/structured-output/output.json"))
    );
}

#[test]
fn subagent_wait_tool_result_rejects_unknown_completion_field() {
    // Pins `deny_unknown_fields` on `SubagentWaitCompletion` so pi-side
    // schema additions to a wait completion surface as loud errors.
    assert_parse_error_contains_any(
        "subagent_wait rejects unknown completion field",
        tool_result_message_json(
            "subagent_wait",
            vec![json!({"type": "text", "text": "done"})],
            false,
            Some(json!({
                "mode": "management",
                "results": [],
                "completions": [{
                    "runId": "run",
                    "agent": "workflow",
                    "mode": "workflow",
                    "state": "complete",
                    "success": true,
                    "results": [],
                    "archivePath": "/tmp/archive.json",
                    "bogus": true
                }]
            })),
        ),
        &["bogus", "unknown field", "did not match any variant"],
    );
}

/// A detached `mode: "workflow"` launch echoes the spawning call's id plus
/// the mission bookkeeping (`chatProgress`, `missionId`, `missionPath`) into
/// the details; this pins the typed fields those additions map onto.
#[test]
fn subagent_tool_result_accepts_detached_workflow_launch_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "Async workflow [run_42]"})],
        false,
        Some(json!({
            "mode": "workflow",
            "runId": "run_42",
            "toolCallId": "call_abc|fc_def",
            "asyncId": "run_42",
            "asyncDir": "/tmp/pi-subagents/async-subagent-runs/run_42",
            "results": [],
            "chatProgress": {
                "mode": "off",
                "repoRelation": "same",
                "repoLabel": "pi-subagents"
            },
            "missionId": "2d15e86e-3891-4147-b7b3-89969ca9cd5c",
            "missionPath": "/repo/.pi/subagents/missions/2d15e86e.json"
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    assert_eq!(details.mode, SubagentResultMode::Workflow);
    assert_eq!(details.tool_call_id.as_deref(), Some("call_abc|fc_def"));
    let chat_progress = details.chat_progress.expect("expected chat progress");
    assert_eq!(chat_progress.mode, "off");
    assert_eq!(chat_progress.repo_relation, "same");
    assert_eq!(chat_progress.repo_label.as_deref(), Some("pi-subagents"));
    assert_eq!(
        details.mission_id.as_deref(),
        Some("2d15e86e-3891-4147-b7b3-89969ca9cd5c")
    );
    assert_eq!(
        details.mission_path,
        Some(PathBuf::from("/repo/.pi/subagents/missions/2d15e86e.json"))
    );
}

#[test]
fn subagent_tool_result_rejects_unknown_chat_progress_field() {
    // Pins `deny_unknown_fields` on `SubagentChatProgress` so pi-side schema
    // additions to the chat-progress payload surface as loud errors.
    assert_parse_error_contains_any(
        "subagent rejects unknown chat progress field",
        tool_result_message_json(
            "subagent",
            vec![json!({"type": "text", "text": "queued"})],
            false,
            Some(json!({
                "mode": "workflow",
                "results": [],
                "chatProgress": {
                    "mode": "off",
                    "repoRelation": "other",
                    "bogus": true
                }
            })),
        ),
        &["bogus", "unknown field", "did not match any variant"],
    );
}

#[test]
fn subagent_tool_result_accepts_wildcard_block() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "complete"})],
        false,
        Some(json!({
            "mode": "single",
            "results": [{
                "agent": "reviewer",
                "toolBudget": {"soft": 10, "hard": 20, "block": "*"}
            }]
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    let tb = details.results[0].tool_budget.as_ref().unwrap();
    assert_eq!(tb.soft, Some(10));
    assert_eq!(tb.hard, 20);
    assert_eq!(tb.block, Some(SubagentBlock::All));
}

#[test]
fn subagent_tool_result_accepts_tool_budget_without_soft() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "complete"})],
        false,
        Some(json!({
            "mode": "single",
            "results": [{
                "agent": "reviewer",
                "toolBudget": {"hard": 20}
            }]
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    let budget = details.results[0]
        .tool_budget
        .as_ref()
        .expect("expected toolBudget");
    assert_eq!(budget.soft, None);
    assert_eq!(budget.hard, 20);
}

#[test]
fn subagent_tool_result_omits_block_when_not_set() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "complete"})],
        false,
        Some(json!({
            "mode": "single",
            "results": [{
                "agent": "reviewer",
                "toolBudget": {"soft": 10, "hard": 20}
            }]
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    let tb = details.results[0].tool_budget.as_ref().unwrap();
    assert_eq!(tb.block, None);
}

#[test]
fn subagent_block_round_trips_list_and_wildcard() {
    let cases = [
        (SubagentBlock::List(vec!["bash".into()]), json!(["bash"])),
        (SubagentBlock::List(vec![]), json!([])),
        (SubagentBlock::All, json!("*")),
    ];
    for (block, expected) in cases {
        let value = serde_json::to_value(&block).unwrap();
        assert_eq!(value, expected, "serialize mismatch");
        let round_tripped: SubagentBlock =
            serde_json::from_value(value).expect("round-trip failed");
        assert_eq!(round_tripped, block, "deserialized value mismatch");
    }
}

#[test]
fn subagent_block_rejects_invalid_inputs() {
    assert!(serde_json::from_value::<SubagentBlock>(json!("bash")).is_err());
    assert!(serde_json::from_value::<SubagentBlock>(json!(42)).is_err());
    assert!(serde_json::from_value::<SubagentBlock>(json!({})).is_err());
    assert!(serde_json::from_value::<SubagentBlock>(json!(null)).is_err());
    assert!(serde_json::from_value::<SubagentBlock>(json!(["bash", 1])).is_err());
}

#[test]
fn subagent_tool_result_block_null_parses_as_none() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "complete"})],
        false,
        Some(json!({
            "mode": "single",
            "results": [{
                "agent": "reviewer",
                "toolBudget": {"soft": 10, "hard": 20, "block": null}
            }]
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    let tb = details.results[0].tool_budget.as_ref().unwrap();
    assert_eq!(tb.block, None);

    let value = serde_json::to_value(tb).unwrap();
    assert!(value.get("block").is_none());
}

#[test]
fn thinking_level_max_serializes_and_rejects_invalid() {
    assert_eq!(
        serde_json::to_value(ThinkingLevel::Max).unwrap(),
        json!("max")
    );
    assert!(serde_json::from_value::<ThinkingLevel>(json!("maximum")).is_err());
}

#[test]
fn subagent_result_summary_serializes_control_events_as_camel_case() {
    let value = serde_json::to_value(SubagentResultSummary {
        agent: Some("code-quality-reviewer".to_string()),
        task: None,
        response: None,
        exit_code: None,
        timed_out: None,
        usage: None,
        model: None,
        artifact_paths: None,
        error: None,
        progress_summary: None,
        final_output: None,
        saved_output_path: None,
        output_mode: None,
        output_reference: None,
        attempted_models: None,
        model_attempts: None,
        session_file: None,
        tool_calls: None,
        tool_budget: None,
        turn_budget: None,
        turn_budget_exceeded: None,
        wrap_up_requested: None,
        detached: None,
        detached_reason: None,
        transcript_path: None,
        control_events: Some(vec![SubagentControlEvent::ActiveLongRunning(
            SubagentControlEventPayload {
                to: "active_long_running".to_string(),
                from: None,
                ts: 1777657840252,
                run_id: "b48327c8".to_string(),
                agent: "code-quality-reviewer".to_string(),
                index: 0,
                message: "still active".to_string(),
                reason: "turn_threshold".to_string(),
                turns: Some(15),
                tokens: Some(121069),
                tool_count: Some(44),
                current_tool: None,
                current_tool_duration_ms: None,
                tool_call_id: None,
                current_path: Some(PathBuf::from("charts/temporal/values.yaml")),
                elapsed_ms: Some(Decimal::from(97198)),
                workflow_key: None,
                task_preview: None,
            },
        )]),
        acceptance: None,
        context: None,
        launch_contract_digest: None,
        effects: None,
        thinking: None,
    })
    .expect("serialize subagent result summary");

    let events = value
        .get("controlEvents")
        .and_then(Value::as_array)
        .expect("expected controlEvents array");
    assert_eq!(events[0].get("runId"), Some(&Value::from("b48327c8")));
    assert!(events[0].get("from").is_none());
    assert_eq!(events[0].get("toolCount"), Some(&Value::from(44)));
    assert_eq!(
        events[0].get("currentPath"),
        Some(&Value::from("charts/temporal/values.yaml"))
    );
    assert!(value.get("control_events").is_none());
    assert!(value.get("acceptance").is_none());
}

/// Pins the `timedOut` camelCase wire key mapping on subagent result
/// summaries, covering both `true` and `false` values.
#[test]
fn subagent_tool_result_deserializes_timed_out() {
    for expected in [true, false] {
        let tool_result = parse_tool_result_message(tool_result_message_json(
            "subagent",
            vec![json!({"type": "text", "text": "done"})],
            false,
            Some(json!({
                "mode": "single",
                "results": [{"agent": "scout", "timedOut": expected}]
            })),
        ));
        let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
            panic!("expected Subagent details")
        };
        assert_eq!(details.results[0].timed_out, Some(expected));
    }
}

#[test]
fn subagent_tool_result_deserializes_context_launch_digest_effects_thinking() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "done"})],
        false,
        Some(json!({
            "mode": "single",
            "results": [{
                "agent": "reviewer",
                "context": "fork",
                "launchContractDigest": "sha256:abc",
                "thinking": "medium",
                "effects": {
                    "fileMutation": {
                        "status": "mutated",
                        "expected": true,
                        "attempted": true
                    }
                }
            }]
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    let r = &details.results[0];
    assert_eq!(r.context.as_deref(), Some("fork"));
    assert_eq!(r.launch_contract_digest.as_deref(), Some("sha256:abc"));
    assert_eq!(r.thinking.as_deref(), Some("medium"));
    let fm = r.effects.as_ref().unwrap().file_mutation.as_ref().unwrap();
    assert_eq!(fm.status, "mutated");
    assert!(fm.expected);
    assert!(fm.attempted);
}

/// Pins strict rejection of extra fields on `SubagentEffects`.
#[test]
fn subagent_tool_result_rejects_unknown_effects_field() {
    assert_parse_error_contains_any(
        "rejects unknown effects field",
        tool_result_message_json(
            "subagent",
            vec![json!({"type": "text", "text": "test"})],
            false,
            Some(json!({
                "mode": "single",
                "results": [{
                    "agent": "reviewer",
                    "effects": {
                        "fileMutation": {
                            "status": "mutated",
                            "expected": false,
                            "attempted": false
                        },
                        "unexpected": true
                    }
                }]
            })),
        ),
        &["unknown field `unexpected`"],
    );
}

/// Pins strict rejection of extra fields on `SubagentFileMutation`.
#[test]
fn subagent_tool_result_rejects_unknown_file_mutation_field() {
    assert_parse_error_contains_any(
        "rejects unknown file mutation field",
        tool_result_message_json(
            "subagent",
            vec![json!({"type": "text", "text": "test"})],
            false,
            Some(json!({
                "mode": "single",
                "results": [{
                    "agent": "reviewer",
                    "effects": {
                        "fileMutation": {
                            "status": "mutated",
                            "expected": false,
                            "attempted": false,
                            "unexpected": true
                        }
                    }
                }]
            })),
        ),
        &["unknown field `unexpected`"],
    );
}

/// Pins strict rejection of extra fields on `SubagentControlEventPayload`.
#[test]
fn subagent_tool_result_rejects_unknown_active_long_running_control_event_field() {
    assert_parse_error_contains_any(
        "rejects unknown subagent active_long_running control event field",
        tool_result_message_json(
            "subagent",
            vec![json!({"type": "text", "text": "still running"})],
            false,
            Some(json!({
                "mode": "parallel",
                "results": [{
                    "agent": "code-quality-reviewer",
                    "controlEvents": [{
                        "type": "active_long_running",
                        "to": "active_long_running",
                        "ts": 1777657840252_u64,
                        "runId": "b48327c8",
                        "agent": "code-quality-reviewer",
                        "index": 0,
                        "message": "code-quality-reviewer is still active but long-running",
                        "reason": "turn_threshold",
                        "turns": 15,
                        "tokens": 121069,
                        "toolCount": 44,
                        "elapsedMs": 97198,
                        "unexpected": true
                    }]
                }]
            })),
        ),
        &["did not match any variant", "unknown field", "unexpected"],
    );
}

#[test]
fn subagent_tool_result_rejects_unknown_needs_attention_control_event_field() {
    assert_parse_error_contains_any(
        "rejects unknown subagent needs_attention control event field",
        tool_result_message_json(
            "subagent",
            vec![json!({"type": "text", "text": "needs attention"})],
            false,
            Some(json!({
                "mode": "parallel",
                "results": [{
                    "agent": "documentation-reviewer",
                    "controlEvents": [{
                        "type": "needs_attention",
                        "to": "needs_attention",
                        "ts": 1777921594147_u64,
                        "runId": "8784581c",
                        "agent": "documentation-reviewer",
                        "index": 2,
                        "message": "documentation-reviewer needs attention (no observed activity for 60s)",
                        "reason": "idle",
                        "turns": 12,
                        "tokens": 71740,
                        "toolCount": 54,
                        "elapsedMs": 60887,
                        "unexpected": true
                    }]
                }]
            })),
        ),
        &["did not match any variant", "unknown field", "unexpected"],
    );
}

/// Pins the closed-`type` contract on the `SubagentControlEvent` enum so
/// that a new upstream variant (for example a hypothetical `"paused"`
/// transition) surfaces as a loud parse failure rather than a silent drop.
#[test]
fn subagent_tool_result_rejects_unknown_control_event_type() {
    assert_parse_error_contains_any(
        "rejects unknown subagent control event type",
        tool_result_message_json(
            "subagent",
            vec![json!({"type": "text", "text": "unknown control event"})],
            false,
            Some(json!({
                "mode": "parallel",
                "results": [{
                    "agent": "code-quality-reviewer",
                    "controlEvents": [{
                        "type": "paused",
                        "to": "paused",
                        "ts": 1777657840252_u64,
                        "runId": "b48327c8",
                        "agent": "code-quality-reviewer",
                        "index": 0,
                        "message": "paused",
                        "reason": "manual",
                        "turns": 15,
                        "tokens": 121069,
                        "toolCount": 44,
                        "elapsedMs": 97198
                    }]
                }]
            })),
        ),
        &["did not match any variant", "unknown variant", "paused"],
    );
}

// ---------------------------------------------------------------------------
// Unknown tool-name acceptance — pi does not validate tool names.
// ---------------------------------------------------------------------------

#[test]
fn assistant_tool_call_accepts_unknown_name() {
    let raw_arguments = json!({"opaque": true});
    let tool_call = parse_tool_call("extra_argle_bargle", raw_arguments.clone());

    assert_eq!(tool_call.name(), "extra_argle_bargle");
    assert_eq!(
        serde_json::to_value(&tool_call.arguments).expect("serialize raw arguments"),
        raw_arguments
    );
}

#[test]
fn tool_result_accepts_unknown_name_without_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "extra_argle_bargle",
        vec![json!({"type": "text", "text": "done"})],
        false,
        None,
    ));

    assert_eq!(tool_result.tool_name, "extra_argle_bargle");
    assert!(tool_result.details.is_none());
}

#[test]
fn tool_result_accepts_unknown_name_with_null_details() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "extra_argle_bargle",
        vec![json!({"type": "text", "text": "done"})],
        false,
        Some(Value::Null),
    ));

    assert_eq!(tool_result.tool_name, "extra_argle_bargle");
    assert!(tool_result.details.is_none());
}

#[test]
fn custom_plannotator_accepts_unknown_active_tool_name() {
    match parse_custom_payload(
        "plannotator",
        json!({
            "phase": "planning",
            "savedState": {
                "activeTools": ["read", "extra_argle_bargle"],
                "model": {"provider": "anthropic", "id": "claude-sonnet-4-5"},
                "thinkingLevel": "medium"
            }
        }),
    ) {
        CustomPayload::Plannotator(details) => {
            let Some(PlannotatorSavedState::Snapshot(snapshot)) = details.saved_state else {
                panic!("expected snapshot saved_state")
            };
            assert_eq!(
                snapshot.active_tools,
                vec!["read".to_string(), "extra_argle_bargle".to_string()]
            );
        }
        other => panic!("expected Plannotator, got {other:?}"),
    }
}

// --- Acceptance ledger tests ---

#[test]
fn subagent_tool_result_parse_acceptance_ledger() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "accepted"})],
        false,
        Some(json!({
            "mode": "parallel",
            "results": [{
                "agent": "code-quality-reviewer",
                "acceptance": {
                    "status": "accepted",
                    "evidenceStatus": "attested",
                    "explicit": true,
                    "effectiveAcceptance": {
                        "level": "strict",
                        "explicit": true,
                        "inferredReason": [],
                        "criteria": [{
                            "id": "tests",
                            "must": "Tests cover the new behavior",
                            "evidence": ["cargo nextest run"],
                            "severity": "high"
                        }],
                        "evidence": ["tests"],
                        "verify": [{
                            "id": "nextest",
                            "command": "cargo nextest run",
                            "timeoutMs": 120000,
                            "cwd": ".",
                            "env": {"RUST_BACKTRACE": "1"},
                            "allowFailure": false
                        }],
                        "review": {
                            "agent": "test-quality-reviewer",
                            "focus": "tests",
                            "required": true
                        },
                        "stopRules": ["no critical"],
                        "finalization": {
                            "mode": "self-review-loop",
                            "maxTurns": 3
                        }
                    },
                    "inferredReason": [],
                    "criteria": [{
                        "id": "tests",
                        "must": "Tests cover the new behavior",
                        "evidence": ["cargo nextest run"],
                        "severity": "high"
                    }],
                    "childReport": {
                        "criteriaSatisfied": [{
                            "id": "tests",
                            "status": "satisfied",
                            "evidence": "passed"
                        }],
                        "changedFiles": ["crates/pi_logs/src/parser.rs"],
                        "commandsRun": [{
                            "command": "cargo nextest run",
                            "result": "passed",
                            "summary": "ok"
                        }]
                    },
                    "runtimeChecks": [{
                        "id": "criteria",
                        "status": "passed",
                        "message": "all criteria satisfied"
                    }],
                    "verifyRuns": [{
                        "id": "nextest",
                        "command": "cargo nextest run",
                        "cwd": ".",
                        "exitCode": 0,
                        "status": "passed",
                        "stdout": "ok",
                        "durationMs": 1234
                    }],
                    "reviewResult": {
                        "status": "no-blockers",
                        "findings": [{
                            "severity": "non-blocking",
                            "file": "tests.rs",
                            "issue": "minor",
                            "rationale": "covered"
                        }]
                    },
                    "finalization": {
                        "mode": "self-review-loop",
                        "status": "completed",
                        "maxTurns": 1,
                        "turns": [{
                            "turn": 1,
                            "prompt": "review and fix",
                            "status": "accepted",
                            "report": {
                                "criteriaSatisfied": [{
                                    "id": "tests",
                                    "status": "satisfied",
                                    "evidence": "ok"
                                }],
                                "changedFiles": [],
                                "commandsRun": [],
                                "manualNotes": "done"
                            },
                            "runtimeChecks": [],
                            "verifyRuns": []
                        }]
                    },
                    "parentDecision": {
                        "status": "accepted",
                        "at": "2026-06-07T00:00:00Z",
                        "reason": "all checks passed"
                    }
                }
            }]
        })),
    ));

    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };

    let acceptance = details.results[0]
        .acceptance
        .as_ref()
        .expect("expected acceptance ledger");

    assert_eq!(acceptance.status, "accepted");
    assert_eq!(acceptance.evidence_status.as_deref(), Some("attested"));
    assert!(acceptance.explicit);
    assert_eq!(acceptance.effective_acceptance.level, "strict");
    assert_eq!(acceptance.criteria[0].id, "tests");
    assert_eq!(acceptance.runtime_checks[0].status, "passed");
    assert_eq!(acceptance.verify_runs[0].cwd, Some(PathBuf::from(".")));
    assert_eq!(acceptance.verify_runs[0].duration_ms, 1234);
    assert_eq!(
        acceptance.parent_decision.as_ref().unwrap().status,
        "accepted"
    );

    let ea = &acceptance.effective_acceptance;
    assert_eq!(ea.verify[0].id, "nextest");
    assert_eq!(ea.verify[0].cwd, Some(PathBuf::from(".")));
    assert_eq!(
        ea.verify[0]
            .env
            .as_ref()
            .unwrap()
            .get("RUST_BACKTRACE")
            .unwrap(),
        "1"
    );
    assert_eq!(
        ea.review.as_ref().unwrap().agent.as_deref(),
        Some("test-quality-reviewer")
    );
    let fin = ea.finalization.as_ref().unwrap();
    assert_eq!(fin.mode, "self-review-loop");
    assert_eq!(fin.max_turns, 3);

    let report = acceptance.child_report.as_ref().unwrap();
    assert_eq!(
        report.criteria_satisfied.as_ref().unwrap()[0].status,
        "satisfied"
    );
    assert_eq!(
        report.changed_files.as_deref(),
        Some(&["crates/pi_logs/src/parser.rs".to_string()][..])
    );

    let review = acceptance.review_result.as_ref().unwrap();
    assert_eq!(review.status, "no-blockers");
    assert_eq!(review.findings[0].severity, "non-blocking");

    let fin = acceptance.finalization.as_ref().unwrap();
    assert_eq!(fin.status, "completed");
    assert_eq!(fin.turns.len(), 1);
    assert_eq!(fin.turns[0].turn, 1);
    assert_eq!(fin.turns[0].status, "accepted");
}

/// Pins that an acceptance ledger without `evidenceStatus` (older pi
/// output) deserializes with `evidence_status == None`.
#[test]
fn subagent_tool_result_acceptance_ledger_evidence_status_absent() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent",
        vec![json!({"type": "text", "text": "test"})],
        false,
        Some(json!({
            "mode": "single",
            "results": [{
                "agent": "code-quality-reviewer",
                "acceptance": {
                    "status": "accepted",
                    "explicit": false,
                    "effectiveAcceptance": {
                        "level": "none",
                        "explicit": false,
                        "inferredReason": [],
                        "criteria": [],
                        "evidence": [],
                        "verify": [],
                        "stopRules": []
                    },
                    "inferredReason": [],
                    "criteria": [],
                    "runtimeChecks": [],
                    "verifyRuns": []
                }
            }]
        })),
    ));
    let Some(ToolResultDetails::Subagent(details)) = tool_result.details else {
        panic!("expected Subagent details")
    };
    let acceptance = details.results[0]
        .acceptance
        .as_ref()
        .expect("expected acceptance ledger");
    assert_eq!(acceptance.evidence_status, None);
}

#[test]
fn subagent_tool_result_rejects_unknown_acceptance_field() {
    assert_parse_error_contains_any(
        "rejects unknown acceptance ledger field",
        tool_result_message_json(
            "subagent",
            vec![json!({"type": "text", "text": "test"})],
            false,
            Some(json!({
                "mode": "parallel",
                "results": [{
                    "agent": "code-quality-reviewer",
                    "acceptance": {
                        "status": "not-required",
                        "explicit": false,
                        "effectiveAcceptance": {
                            "level": "none",
                            "explicit": false,
                            "inferredReason": [],
                            "criteria": [],
                            "evidence": [],
                            "verify": [],
                            "stopRules": [],
                            "finalization": {
                                "mode": "none",
                                "maxTurns": 0
                            }
                        },
                        "inferredReason": [],
                        "criteria": [],
                        "runtimeChecks": [],
                        "verifyRuns": [],
                        "unexpected": true
                    }
                }]
            })),
        ),
        &["unknown field `unexpected`"],
    );
}

#[test]
fn subagent_tool_result_rejects_unknown_nested_acceptance_field() {
    assert_parse_error_contains_any(
        "rejects unknown nested acceptance field",
        tool_result_message_json(
            "subagent",
            vec![json!({"type": "text", "text": "test"})],
            false,
            Some(json!({
                "mode": "parallel",
                "results": [{
                    "agent": "code-quality-reviewer",
                    "acceptance": {
                        "status": "not-required",
                        "explicit": false,
                        "effectiveAcceptance": {
                            "level": "none",
                            "explicit": false,
                            "inferredReason": [],
                            "criteria": [],
                            "evidence": [],
                            "verify": [],
                            "stopRules": [],
                            "finalization": {
                                "mode": "none",
                                "maxTurns": 0
                            },
                            "unexpected": true
                        },
                        "inferredReason": [],
                        "criteria": [],
                        "runtimeChecks": [],
                        "verifyRuns": []
                    }
                }]
            })),
        ),
        &["unknown field `unexpected`"],
    );
}

#[test]
fn subagent_supervisor_request_custom_message_parses() {
    let line = parse(json!({
        "type": "custom_message",
        "customType": "subagent_supervisor_request",
        "content": "Child needs a decision",
        "display": true,
        "details": {
            "id": "req-1",
            "reason": "need_decision",
            "expectsReply": true,
            "runId": "run-42",
            "agent": "reviewer",
            "childIndex": 2
        },
        "id": "cm-1",
        "parentId": "msg-1",
        "timestamp": FIXED_TIMESTAMP,
    }));

    let PiLogLine::CustomMessage(msg) = line else {
        panic!("expected custom_message");
    };
    let CustomMessagePayload::SubagentSupervisorRequest(req) = &msg.payload else {
        panic!("expected SubagentSupervisorRequest");
    };
    assert_eq!(req.id, "req-1");
    assert_eq!(req.reason, "need_decision");
    assert!(req.expects_reply);
    assert_eq!(req.run_id, "run-42");
    assert_eq!(req.agent, "reviewer");
    assert_eq!(req.child_index, 2);
}

#[test]
fn subagent_supervisor_tool_result_parses() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent_supervisor",
        vec![json!({"type": "text", "text": "Replied to supervisor request"})],
        false,
        Some(json!({
            "replyTo": "req-1",
            "runId": "run-42",
            "agent": "reviewer"
        })),
    ));
    let Some(ToolResultDetails::SubagentSupervisor(SubagentSupervisorResultDetails::Reply(
        details,
    ))) = tool_result.details
    else {
        panic!("expected SubagentSupervisor reply details")
    };
    assert_eq!(details.reply_to, "req-1");
    assert_eq!(details.run_id, "run-42");
    assert_eq!(details.agent, "reviewer");
}

#[test]
fn subagent_supervisor_status_result_parses() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent_supervisor",
        vec![json!({"type": "text", "text": "Native supervisor channel active"})],
        false,
        Some(json!({
            "active": true,
            "pending": 0,
            "root": "/tmp/pi-subagents/supervisor-channels"
        })),
    ));
    let Some(ToolResultDetails::SubagentSupervisor(SubagentSupervisorResultDetails::Status(
        details,
    ))) = tool_result.details
    else {
        panic!("expected SubagentSupervisor status details")
    };
    assert!(details.active);
    assert_eq!(details.pending, 0);
    assert_eq!(
        details.root,
        PathBuf::from("/tmp/pi-subagents/supervisor-channels")
    );
}

#[test]
fn subagent_supervisor_pending_result_parses() {
    let tool_result = parse_tool_result_message(tool_result_message_json(
        "subagent_supervisor",
        vec![json!({"type": "text", "text": "Pending supervisor requests"})],
        false,
        Some(json!({
            "pending": [{
                "id": "req-1",
                "runId": "run-42",
                "agent": "reviewer",
                "childIndex": 2,
                "reason": "need_decision",
                "expectsReply": true
            }]
        })),
    ));
    let Some(ToolResultDetails::SubagentSupervisor(SubagentSupervisorResultDetails::Pending(
        details,
    ))) = tool_result.details
    else {
        panic!("expected SubagentSupervisor pending details")
    };
    assert_eq!(details.pending[0].id, "req-1");
    assert_eq!(details.pending[0].run_id, "run-42");
    assert_eq!(details.pending[0].child_index, 2);
    assert!(details.pending[0].expects_reply);
}

#[test]
fn intercom_result_accepts_request_id() {
    let details = parse_loose_intercom_details(json!({
        "messageId": "msg-1",
        "delivered": true,
        "requestId": "req-42"
    }));
    assert_eq!(details.message_id.as_deref(), Some("msg-1"));
    assert_eq!(details.delivered, Some(true));
    assert_eq!(details.request_id.as_deref(), Some("req-42"));
}

#[test]
fn intercom_result_accepts_sessions_field() {
    let session_entry = json!({"id": "session-1", "metadata": {"active": true}});
    let details = parse_loose_intercom_details(json!({
        "sessions": [session_entry.clone()]
    }));
    assert_eq!(details.sessions, vec![JsonBlob::from(session_entry)]);

    let empty = parse_loose_intercom_details(json!({"sessions": []}));
    assert!(empty.sessions.is_empty());
}

/// `pending` is a new optional field added in newer pi versions for
/// subagent runs awaiting a parent decision via intercom. Pin the
/// camelCase wire names and the required-vs-optional field split so a
/// rename or attribute drop cannot silently reject real production
/// intercom tool results.
#[test]
fn intercom_result_accepts_pending_items() {
    let details = parse_loose_intercom_details(json!({
        "pending": [
            {
                "id": "req-1",
                "runId": "run-42",
                "agent": "reviewer",
                "childIndex": 2,
                "reason": "need_decision",
                "expectsReply": true
            },
            {
                "id": "req-2",
                "runId": "run-43",
                "agent": "worker",
                "reason": "ask"
            }
        ]
    }));
    let pending = details.pending.expect("pending should be present");
    assert_eq!(pending[0].id, "req-1");
    assert_eq!(pending[0].run_id, "run-42");
    assert_eq!(pending[0].agent, "reviewer");
    assert_eq!(pending[0].child_index, Some(2));
    assert_eq!(pending[0].reason, "need_decision");
    assert_eq!(pending[0].expects_reply, Some(true));
    // Sparse item: optional fields omitted from the wire must default to None.
    assert_eq!(pending[1].id, "req-2");
    assert_eq!(pending[1].run_id, "run-43");
    assert_eq!(pending[1].agent, "worker");
    assert_eq!(pending[1].reason, "ask");
    assert_eq!(pending[1].child_index, None);
    assert_eq!(pending[1].expects_reply, None);
}

/// The `intercom` tool result also carries the native supervisor status
/// payload (`{"active":true,"pending":0,"root":...}`) when the
/// pi-intercom extension delegates to the supervisor channel: `pending` is
/// an integer count rather than an items list, and `root` names the channel
/// directory. Pinned from a real production line (the parse failure this
/// struct originally tripped on).
#[test]
fn intercom_result_accepts_supervisor_status_payload() {
    const CHANNEL_ROOT: &str = "/tmp/nix-shell.hEIGDt/pi-subagents-uid-1000/supervisor-channels";
    let details = serde_json::from_value::<IntercomResultDetails>(json!({
        "active": true,
        "pending": 0,
        "root": CHANNEL_ROOT
    }))
    .expect("intercom result with supervisor status payload should parse");
    let IntercomResultDetails::SupervisorStatus(status) = details else {
        panic!("expected supervisor status variant");
    };
    assert!(status.active);
    assert_eq!(status.pending, 0);
    assert_eq!(status.root, PathBuf::from(CHANNEL_ROOT));
}

/// Half-present supervisor status payloads (the count without the channel
/// root) must fail loudly rather than parse into partially-populated loose
/// details.
#[test]
fn intercom_result_rejects_half_present_status() {
    let error = serde_json::from_value::<IntercomResultDetails>(json!({
        "active": true,
        "pending": 0
    }))
    .expect_err("half-present supervisor status payload must be rejected");
    assert!(error.is_data());
}

/// A `pending` value matching neither shape (not an items list, not a
/// count) must fail loudly instead of silently defaulting.
#[test]
fn intercom_result_rejects_unknown_pending_shape() {
    let error = serde_json::from_value::<IntercomResultDetails>(json!({"pending": "many"}))
        .expect_err("pending matching neither shape must be rejected");
    assert!(error.is_data());
}

#[test]
fn custom_message_plannotator_framing() {
    match parse_custom_message_payload(
        "Planning phase framing",
        "plannotator-framing",
        Some(json!({"phase": "planning"})),
    ) {
        CustomMessagePayload::PlannotatorFraming(details) => {
            assert_eq!(details.phase, PlannotatorPhase::Planning);
        }
        other => panic!("expected PlannotatorFraming, got {other:?}"),
    }
}

#[test]
fn subagent_wait_tool_result_accepts_completion_without_results() {
    let completions = parse_subagent_wait_completions(json!([{
        "runId": "run-1",
        "agent": "workflow",
        "mode": "workflow",
        "state": "failed",
        "success": false,
        "archivePath": "/tmp/archive.json"
    }]));
    let [completion] = completions.as_slice() else {
        panic!("expected exactly one completion")
    };
    assert!(
        completion.results.is_empty(),
        "omitted results must default to empty"
    );
}

#[test]
fn subagent_wait_tool_result_accepts_error_on_completion_result() {
    let completions = parse_subagent_wait_completions(json!([{
        "runId": "run-1",
        "agent": "crate-researcher",
        "mode": "single",
        "state": "failed",
        "success": false,
        "results": [{
            "agent": "crate-researcher",
            "success": false,
            "outputState": "absent",
            "error": "No API key found for anthropic.",
            "model": "anthropic/claude-sonnet-4-6:medium"
        }],
        "archivePath": "/tmp/archive.json"
    }]));
    let [completion] = completions.as_slice() else {
        panic!("expected exactly one completion")
    };
    let [child] = completion.results.as_slice() else {
        panic!("expected one child result")
    };
    assert!(!child.success);
    assert_eq!(child.output_state, "absent");
    assert_eq!(
        child.error.as_deref(),
        Some("No API key found for anthropic.")
    );
    assert_eq!(
        child.model.as_deref(),
        Some("anthropic/claude-sonnet-4-6:medium")
    );
}

#[test]
fn custom_plannotator_accepts_framing_delivered() {
    match parse_custom_payload(
        "plannotator",
        json!({"phase": "idle", "framingDelivered": true}),
    ) {
        CustomPayload::Plannotator(details) => {
            assert!(details.framing_delivered);
        }
        other => panic!("expected Plannotator, got {other:?}"),
    }
}

#[test]
fn custom_plannotator_accepts_idle_notice_pending() {
    // Emitted by the plannotator extension alongside framingDelivered.
    match parse_custom_payload(
        "plannotator",
        json!({"phase": "idle", "idleNoticePending": true}),
    ) {
        CustomPayload::Plannotator(details) => {
            assert!(details.idle_notice_pending);
        }
        other => panic!("expected Plannotator, got {other:?}"),
    }
}
