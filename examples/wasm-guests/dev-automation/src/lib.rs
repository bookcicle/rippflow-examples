//! WASI 0.2 Rust WASM Handler for deterministic inline orchestration & outcome routing across
//! `examples/pr-pipeline`, `examples/release-train`, and `examples/nightwatch`.
//!
//! Security & Architectural Separation:
//! - Runs strictly inside `wasm-micro` (`httpOutbound: false`, 0 filesystem preopens, 0 env vars).
//! - Owns deterministic shard binding (`bind_shard`) and bounded rework/escalation outcome routing
//!   (`route_test_outcome`, `route_review_outcome`) straight from upstream `async_tool` callback
//!   payloads.
//! - All host filesystem, git worktree, shell test, LLM agent, and OS notification side effects
//!   execute strictly outside the WASM sandbox via authenticated `type: async_tool` host workers.

use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq)]
pub struct AutomationOutcome {
    pub outcome: String,
    pub payload: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AutomationError {
    pub code: String,
    pub message: String,
}

fn unwrap_upstream<'a>(payload: &'a Value, phase_key: &str) -> &'a Value {
    if let Some(v) = payload.get("inputs").and_then(|i| i.get(phase_key)) {
        return v.get("resultPayload").unwrap_or(v);
    }
    if let Some(v) = payload.get(phase_key) {
        return v.get("resultPayload").unwrap_or(v);
    }
    payload.get("resultPayload").unwrap_or(payload)
}

pub fn dispatch_automation_phase(
    execution_id: &str,
    phase: &str,
    service: &str,
    shard: Option<&str>,
    options: &Value,
    payload: &Value,
) -> Result<AutomationOutcome, AutomationError> {
    let shard_str = shard
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| payload.get("shard").and_then(Value::as_str))
        .unwrap_or("");

    match service {
        "bind_shard" => {
            if shard_str.is_empty() {
                return Err(AutomationError {
                    code: "MISSING_SHARD".to_string(),
                    message: "bind_shard requires a non-empty shard name".to_string(),
                });
            }
            // Pull optional shard metadata forwarded by root async_tool prep phase
            let root_meta = payload
                .get("shards")
                .and_then(|m| m.get(shard_str))
                .or_else(|| {
                    payload
                        .get("inputs")
                        .and_then(Value::as_object)
                        .and_then(|m| {
                            m.values().find_map(|v| {
                                v.get("resultPayload")
                                    .unwrap_or(v)
                                    .get("shards")
                                    .and_then(|s| s.get(shard_str))
                            })
                        })
                });
            let mut out = serde_json::Map::new();
            out.insert("requestId".to_string(), json!(execution_id));
            out.insert("shard".to_string(), json!(shard_str));
            out.insert("runtime".to_string(), json!("wasm-rust"));
            out.insert("sandbox".to_string(), json!("wasm-micro"));
            if let Some(meta_obj) = root_meta.and_then(Value::as_object) {
                for (k, v) in meta_obj {
                    out.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
            Ok(AutomationOutcome {
                outcome: "completed".to_string(),
                payload: Value::Object(out),
            })
        }

        "route_test_outcome" => {
            let src = unwrap_upstream(payload, "local_test_suite");
            let tests_passed = src
                .get("testsPassed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let status = src.get("status").and_then(Value::as_str).unwrap_or("");
            let next_decision = src.get("nextDecision").and_then(Value::as_str);
            let turn = src
                .get("turn")
                .or_else(|| src.get("turnsUsed"))
                .and_then(Value::as_u64)
                .unwrap_or(1);
            let max_turns = src
                .get("maxTurns")
                .or_else(|| options.get("maxTurns"))
                .and_then(Value::as_u64)
                .unwrap_or(15);

            let outcome = if let Some(nd) = next_decision {
                if nd == "rework" {
                    "rework"
                } else {
                    "completed"
                }
            } else if tests_passed || status == "escalated" || turn >= max_turns {
                "completed"
            } else {
                "rework"
            };

            Ok(AutomationOutcome {
                outcome: outcome.to_string(),
                payload: json!({
                    "shard": if shard_str.is_empty() { src.get("shard").and_then(Value::as_str).unwrap_or("") } else { shard_str },
                    "turn": turn,
                    "testsPassed": tests_passed,
                    "status": if status.is_empty() { if tests_passed { "tests_passed" } else { "rework" } } else { status },
                    "prUrl": src.get("prUrl").cloned().unwrap_or(Value::Null),
                    "escalationReason": src.get("escalationReason").cloned().unwrap_or(Value::Null),
                    "runtime": "wasm-rust",
                    "sandbox": "wasm-micro",
                }),
            })
        }

        "route_review_outcome" => {
            let src = unwrap_upstream(payload, "codex_review");
            let status = src.get("status").and_then(Value::as_str).unwrap_or("");
            let next_decision = src.get("nextDecision").and_then(Value::as_str);
            let turn = src
                .get("turn")
                .or_else(|| src.get("turnsUsed"))
                .and_then(Value::as_u64)
                .unwrap_or(1);
            let max_turns = src
                .get("maxTurns")
                .or_else(|| options.get("maxTurns"))
                .and_then(Value::as_u64)
                .unwrap_or(15);

            let outcome = if let Some(nd) = next_decision {
                if nd == "rework" {
                    "rework"
                } else {
                    "completed"
                }
            } else if status == "approved" || status == "escalated" || turn >= max_turns {
                "completed"
            } else {
                "rework"
            };

            Ok(AutomationOutcome {
                outcome: outcome.to_string(),
                payload: json!({
                    "shard": if shard_str.is_empty() { src.get("shard").and_then(Value::as_str).unwrap_or("") } else { shard_str },
                    "turn": turn,
                    "status": status,
                    "reviewerIdentity": src.get("reviewerIdentity").cloned().unwrap_or(Value::Null),
                    "commentCount": src.get("commentCount").cloned().unwrap_or(json!(0)),
                    "prUrl": src.get("prUrl").cloned().unwrap_or(Value::Null),
                    "escalationReason": src.get("escalationReason").cloned().unwrap_or(Value::Null),
                    "runtime": "wasm-rust",
                    "sandbox": "wasm-micro",
                }),
            })
        }

        other => Err(AutomationError {
            code: "UNSUPPORTED_AUTOMATION_SERVICE".to_string(),
            message: format!("unsupported dev-automation WASM service '{other}' on phase '{phase}'"),
        }),
    }
}

#[cfg(target_arch = "wasm32")]
mod wasm_entry {
    use super::*;

    wit_bindgen::generate!({
        path: "../wit/rippflow-handler-1.0.0.wit",
        world: "rippflow-handler",
    });

    use exports::rippflow::handler::guest::Guest;
    use rippflow::handler::host;
    use rippflow::handler::types::{
        ErrorKind, HandlerError, HandlerOutcome, InvocationContext, LogLevel,
    };

    struct DevAutomationWasmHandler;

    impl Guest for DevAutomationWasmHandler {
        fn handle(ctx: InvocationContext) -> Result<HandlerOutcome, HandlerError> {
            let options: Value =
                serde_json::from_str(&ctx.options_json).unwrap_or_else(|_| json!({}));
            let payload: Value = ctx
                .payload_json
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_else(|| json!({}));

            let res = dispatch_automation_phase(
                &ctx.metadata.execution_id,
                &ctx.metadata.phase,
                &ctx.metadata.service,
                ctx.metadata.shard.as_deref(),
                &options,
                &payload,
            )
            .map_err(|err| HandlerError {
                kind: ErrorKind::Permanent,
                code: err.code,
                message: err.message,
                retry_after_ms: None,
                details_json: None,
            })?;

            let _ = host::emit_log(
                LogLevel::Info,
                &format!(
                    "dev-automation-wasm service={} shard={:?} outcome={}",
                    ctx.metadata.service, ctx.metadata.shard, res.outcome
                ),
                None,
            );

            Ok(HandlerOutcome {
                outcome: res.outcome,
                output_pointer: None,
                payload_json: Some(res.payload.to_string()),
                context_mutations_json: None,
                async_continuation: None,
            })
        }
    }

    export!(DevAutomationWasmHandler);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_shard_extracts_metadata_without_host_fs() {
        let out = dispatch_automation_phase(
            "run-42",
            "bind_shard",
            "bind_shard",
            Some("repo-alpha"),
            &json!({}),
            &json!({"shards": {"repo-alpha": {"branchName": "feat/demo", "worktreePath": "/tmp/wt"}}}),
        )
        .unwrap();
        assert_eq!(out.outcome, "completed");
        assert_eq!(out.payload["shard"], "repo-alpha");
        assert_eq!(out.payload["branchName"], "feat/demo");
        assert_eq!(out.payload["runtime"], "wasm-rust");
    }

    #[test]
    fn route_test_and_review_outcomes_route_rework_approved_and_escalated() {
        let fail_test = dispatch_automation_phase(
            "run-42",
            "route_test_outcome",
            "route_test_outcome",
            Some("repo-alpha"),
            &json!({}),
            &json!({"testsPassed": false, "turn": 1, "maxTurns": 15, "nextDecision": "rework"}),
        )
        .unwrap();
        assert_eq!(fail_test.outcome, "rework");

        let pass_test = dispatch_automation_phase(
            "run-42",
            "route_test_outcome",
            "route_test_outcome",
            Some("repo-alpha"),
            &json!({}),
            &json!({"testsPassed": true, "turn": 2, "maxTurns": 15, "nextDecision": "completed"}),
        )
        .unwrap();
        assert_eq!(pass_test.outcome, "completed");

        let changes = dispatch_automation_phase(
            "run-42",
            "route_review_outcome",
            "route_review_outcome",
            Some("repo-alpha"),
            &json!({}),
            &json!({"status": "changes_requested", "turn": 2, "nextDecision": "rework"}),
        )
        .unwrap();
        assert_eq!(changes.outcome, "rework");

        let approved = dispatch_automation_phase(
            "run-42",
            "route_review_outcome",
            "route_review_outcome",
            Some("repo-alpha"),
            &json!({}),
            &json!({"status": "approved", "turn": 3, "nextDecision": "completed"}),
        )
        .unwrap();
        assert_eq!(approved.outcome, "completed");
    }
}
