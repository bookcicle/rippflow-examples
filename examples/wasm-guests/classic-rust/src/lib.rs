//! WASI 0.2 Component Model Rust WASM handler for classic Rippflow examples.
//!
//! Replaces legacy subprocess stdin/stdout scripts across:
//! - `examples/hello` (`start`, `finish`)
//! - `examples/media`, `examples/resume`, `examples/failure`, `examples/fintech-reconciliation`,
//!   and the Rust stages of `examples/polyglot`
//! - `examples/local-async-tools` (`finish` fan-in phase)
//! - `examples/multi-model-review` (`publish_pr`, `decision`, `human_gate` sync orchestration phases)
//! - `examples/async-research-agent` (`ingest-corpus`, `publish-brief`)
//!
//! Runs strictly inside `wasm-micro` (`httpOutbound: false`, 0 filesystem preopens, 0 env vars).

use serde_json::{json, Value};
use wasm_guest_common::{canonicalize_json, sha256_hex};

#[derive(Debug, Clone, PartialEq)]
pub struct DispatchResult {
    pub outcome: String,
    pub output_pointer: Option<String>,
    pub payload: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DispatchError {
    pub code: String,
    pub message: String,
}

fn find_phase_payload<'a>(payload: &'a Value, phase_name: &str) -> Option<&'a Value> {
    if let Some(v) = payload.get("reviews").and_then(|r| r.get(phase_name)) {
        return Some(v.get("resultPayload").unwrap_or(v));
    }
    if let Some(v) = payload.get("inputs").and_then(|i| i.get(phase_name)) {
        return Some(v.get("resultPayload").unwrap_or(v));
    }
    if let Some(v) = payload.get(phase_name) {
        return Some(v.get("resultPayload").unwrap_or(v));
    }
    None
}

pub fn dispatch_classic_phase(
    workflow_name: &str,
    execution_id: &str,
    phase: &str,
    service: &str,
    shard: Option<&str>,
    loop_count: u32,
    options: &Value,
    payload: &Value,
) -> Result<DispatchResult, DispatchError> {
    // 1. Hello quick-start example
    if service == "hello" || workflow_name == "hello-docs" {
        return Ok(DispatchResult {
            outcome: "completed".to_string(),
            output_pointer: None,
            payload: json!({
                "runtime": "wasm-rust",
                "sandbox": "wasm-micro",
                "phase": phase,
                "options": options,
            }),
        });
    }

    // 2. Local async tools terminal join phase (`finish`)
    if service == "finish" || (workflow_name == "local-async-tools" && phase == "finish") {
        let review_a = find_phase_payload(payload, "review_a").cloned();
        let review_b = find_phase_payload(payload, "review_b").cloned();
        return Ok(DispatchResult {
            outcome: "completed".to_string(),
            output_pointer: None,
            payload: json!({
                "callbacksJoined": true,
                "runtime": "wasm-rust",
                "sandbox": "wasm-micro",
                "reviewA": review_a,
                "reviewB": review_b,
            }),
        });
    }

    // 3. Multi-model review sync orchestration phases (`publish_pr`, `decision`, `human_gate`)
    if workflow_name == "multi-model-review"
        || matches!(service, "publish_pr" | "decision" | "human_gate")
    {
        return dispatch_multi_model_review(phase, loop_count, payload);
    }

    // 4. Async research agent WASM phases (`ingest-corpus`, `publish-brief`)
    if workflow_name == "async-research-document-analysis"
        || matches!(
            service,
            "tenant_research_corpus_ingest" | "tenant_research_publish_brief"
        )
    {
        return dispatch_async_research(execution_id, phase, options, payload);
    }

    // 5. Classic simulated examples (`media`, `resume`, `failure`, `fintech-reconciliation`, `polyglot`)
    let shard_str = shard.unwrap_or("default");

    if shard_str == "fatal-crash.bin" && phase == "process-item" {
        return Err(DispatchError {
            code: "SIMULATED_FATAL_CRASH".to_string(),
            message:
                "SIMULATED_FATAL_CRASH: unrecoverable WASM worker fault for shard 'fatal-crash.bin'"
                    .to_string(),
        });
    }

    let (outcome, reason): (&str, Option<&str>) =
        if phase == "verify-balance" && shard_str == "stmt-feb.pdf" && loop_count == 0 {
            ("rework", Some("balance_mismatch_low_dpi"))
        } else if phase == "loudness-qa" && shard_str == "scene-02.mp4" && loop_count == 0 {
            ("rework", Some("loudness_outside_target"))
        } else if phase == "audit-item" && shard_str == "corrupt-item.bin" {
            ("rework", Some("persistent_checksum_corruption"))
        } else if phase == "audit-item" && shard_str == "recoverable-item.bin" && loop_count == 0 {
            ("rework", Some("transient_checksum_drift"))
        } else {
            ("completed", None)
        };

    let canonical_opts = canonicalize_json(options.clone()).to_string();
    let digest = sha256_hex(
        format!("{execution_id}:{phase}:{shard_str}:{loop_count}:{canonical_opts}").as_bytes(),
    );

    Ok(DispatchResult {
        outcome: outcome.to_string(),
        output_pointer: Some(format!(
            "wasm://rippflow-examples/{execution_id}/{phase}-{shard_str}-loop{loop_count}.json"
        )),
        payload: json!({
            "simulated": true,
            "runtime": "wasm-rust",
            "sandbox": "wasm-micro",
            "service": service,
            "phase": phase,
            "shard": shard_str,
            "loopCount": loop_count,
            "reason": reason,
            "sha256": digest,
            "optionsEcho": options,
        }),
    })
}

fn dispatch_multi_model_review(
    phase: &str,
    loop_count: u32,
    payload: &Value,
) -> Result<DispatchResult, DispatchError> {
    match phase {
        "publish_pr" => {
            let build_rec = find_phase_payload(payload, "build").unwrap_or(payload);
            let commit_sha = build_rec
                .get("commitSha")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("commit-r{loop_count:02}"));
            Ok(DispatchResult {
                outcome: "completed".to_string(),
                output_pointer: None,
                payload: json!({
                    "round": loop_count,
                    "prNumber": 400 + loop_count,
                    "commitSha": commit_sha,
                    "runtime": "wasm-rust",
                    "sandbox": "wasm-micro",
                }),
            })
        }
        "decision" => {
            let rev_a = find_phase_payload(payload, "reviewer_a").ok_or_else(|| DispatchError {
                code: "MISSING_REVIEWER_A_CALLBACK".to_string(),
                message: format!(
                    "decision reached at round {loop_count} without reviewer_a callback payload"
                ),
            })?;
            let rev_b = find_phase_payload(payload, "reviewer_b").ok_or_else(|| DispatchError {
                code: "MISSING_REVIEWER_B_CALLBACK".to_string(),
                message: format!(
                    "decision reached at round {loop_count} without reviewer_b callback payload"
                ),
            })?;
            let verdict_a = rev_a
                .get("verdict")
                .and_then(Value::as_str)
                .unwrap_or("changes_requested");
            let verdict_b = rev_b
                .get("verdict")
                .and_then(Value::as_str)
                .unwrap_or("changes_requested");
            let all_approved = verdict_a == "approved" && verdict_b == "approved";
            let outcome = if all_approved {
                "approved"
            } else {
                "changes_requested"
            };
            Ok(DispatchResult {
                outcome: outcome.to_string(),
                output_pointer: None,
                payload: json!({
                    "round": loop_count,
                    "outcome": outcome,
                    "reviewerA": verdict_a,
                    "reviewerB": verdict_b,
                    "runtime": "wasm-rust",
                    "sandbox": "wasm-micro",
                }),
            })
        }
        "human_gate" => {
            let dec = find_phase_payload(payload, "decision").unwrap_or(payload);
            let approved_round = dec
                .get("round")
                .and_then(Value::as_u64)
                .unwrap_or(loop_count as u64);
            Ok(DispatchResult {
                outcome: "completed".to_string(),
                output_pointer: None,
                payload: json!({
                    "status": "ready_for_human_merge",
                    "approvedAtRound": approved_round,
                    "totalRounds": approved_round + 1,
                    "runtime": "wasm-rust",
                    "sandbox": "wasm-micro",
                }),
            })
        }
        other => Err(DispatchError {
            code: "UNSUPPORTED_MULTI_MODEL_PHASE".to_string(),
            message: format!("unsupported multi-model-review WASM phase: {other}"),
        }),
    }
}

fn dispatch_async_research(
    execution_id: &str,
    phase: &str,
    options: &Value,
    payload: &Value,
) -> Result<DispatchResult, DispatchError> {
    let topic = payload
        .get("topic")
        .or_else(|| options.get("topic"))
        .and_then(Value::as_str)
        .unwrap_or("quarterly SEC 10-K risk factor synthesis");
    match phase {
        "ingest-corpus" => {
            let corpus_digest = sha256_hex(format!("{execution_id}:{topic}").as_bytes());
            Ok(DispatchResult {
                outcome: "completed".to_string(),
                output_pointer: None,
                payload: json!({
                    "topic": topic,
                    "documentsIndexed": 12,
                    "corpusDigestSha256": corpus_digest,
                    "runtime": "wasm-rust",
                    "sandbox": "wasm-micro",
                }),
            })
        }
        "publish-brief" => {
            let synthesis = find_phase_payload(payload, "deep-research")
                .cloned()
                .unwrap_or_else(|| payload.clone());
            Ok(DispatchResult {
                outcome: "completed".to_string(),
                output_pointer: None,
                payload: json!({
                    "published": true,
                    "topic": topic,
                    "synthesis": synthesis,
                    "runtime": "wasm-rust",
                    "sandbox": "wasm-micro",
                }),
            })
        }
        other => Err(DispatchError {
            code: "UNSUPPORTED_RESEARCH_PHASE".to_string(),
            message: format!("unsupported async-research-agent WASM phase: {other}"),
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

    struct ClassicExamplesRustHandler;

    impl Guest for ClassicExamplesRustHandler {
        fn handle(ctx: InvocationContext) -> Result<HandlerOutcome, HandlerError> {
            let options: Value =
                serde_json::from_str(&ctx.options_json).unwrap_or_else(|_| json!({}));
            let payload: Value = ctx
                .payload_json
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_else(|| json!({}));

            let res = dispatch_classic_phase(
                &ctx.metadata.workflow_name,
                &ctx.metadata.execution_id,
                &ctx.metadata.phase,
                &ctx.metadata.service,
                ctx.metadata.shard.as_deref(),
                ctx.metadata.loop_count,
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
                    "wasm-rust phase={} service={} outcome={}",
                    ctx.metadata.phase, ctx.metadata.service, res.outcome
                ),
                None,
            );

            Ok(HandlerOutcome {
                outcome: res.outcome,
                output_pointer: res.output_pointer,
                payload_json: Some(res.payload.to_string()),
                context_mutations_json: None,
                async_continuation: None,
            })
        }
    }

    export!(ClassicExamplesRustHandler);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_echoes_options_in_wasm() {
        let out = dispatch_classic_phase(
            "hello-docs",
            "exec-1",
            "start",
            "hello",
            None,
            0,
            &json!({"greeting": "wasm"}),
            &json!({}),
        )
        .expect("hello succeeds");
        assert_eq!(out.outcome, "completed");
        assert_eq!(out.payload["runtime"], "wasm-rust");
        assert_eq!(out.payload["options"]["greeting"], "wasm");
    }

    #[test]
    fn failure_rework_and_fatal_crash_parity() {
        let r0 = dispatch_classic_phase(
            "deliberate-failure-retry",
            "r1",
            "audit-item",
            "simulated.auditor",
            Some("recoverable-item.bin"),
            0,
            &json!({}),
            &json!({}),
        )
        .expect("loop 0 rework");
        assert_eq!(r0.outcome, "rework");

        let r1 = dispatch_classic_phase(
            "deliberate-failure-retry",
            "r1",
            "audit-item",
            "simulated.auditor",
            Some("recoverable-item.bin"),
            1,
            &json!({}),
            &json!({}),
        )
        .expect("loop 1 complete");
        assert_eq!(r1.outcome, "completed");

        let corrupt = dispatch_classic_phase(
            "deliberate-failure-retry",
            "r1",
            "audit-item",
            "simulated.auditor",
            Some("corrupt-item.bin"),
            2,
            &json!({}),
            &json!({}),
        )
        .expect("corrupt keeps reworking");
        assert_eq!(corrupt.outcome, "rework");

        let fatal = dispatch_classic_phase(
            "deliberate-failure-retry",
            "r1",
            "process-item",
            "simulated.processor",
            Some("fatal-crash.bin"),
            0,
            &json!({}),
            &json!({}),
        )
        .unwrap_err();
        assert_eq!(fatal.code, "SIMULATED_FATAL_CRASH");
    }

    #[test]
    fn media_and_fintech_rework_at_loop_zero() {
        let stmt = dispatch_classic_phase(
            "fintech-statement-reconciliation",
            "r1",
            "verify-balance",
            "auditor.reconcile_math",
            Some("stmt-feb.pdf"),
            0,
            &json!({}),
            &json!({}),
        )
        .unwrap();
        assert_eq!(stmt.outcome, "rework");

        let media = dispatch_classic_phase(
            "media-segment-transcoder",
            "r1",
            "loudness-qa",
            "audio.check_lufs",
            Some("scene-02.mp4"),
            0,
            &json!({}),
            &json!({}),
        )
        .unwrap();
        assert_eq!(media.outcome, "rework");
    }

    #[test]
    fn multi_model_review_decision_requires_unanimous_approval() {
        let split = dispatch_classic_phase(
            "multi-model-review",
            "r1",
            "decision",
            "decision",
            None,
            0,
            &json!({}),
            &json!({
                "inputs": {
                    "reviewer_a": {"verdict": "approved"},
                    "reviewer_b": {"verdict": "changes_requested"}
                }
            }),
        )
        .unwrap();
        assert_eq!(split.outcome, "changes_requested");

        let unanimous = dispatch_classic_phase(
            "multi-model-review",
            "r1",
            "decision",
            "decision",
            None,
            1,
            &json!({}),
            &json!({
                "inputs": {
                    "reviewer_a": {"verdict": "approved"},
                    "reviewer_b": {"verdict": "approved"}
                }
            }),
        )
        .unwrap();
        assert_eq!(unanimous.outcome, "approved");
    }
}
