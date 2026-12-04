//! Rippflow WASM-first Autonomous Software Engineering Agent (`ai/software-engineering-agent`).
//!
//! Compiles to a WASI 0.2 Component Model artifact (`wasm32-wasip2`) targeting the frozen
//! `rippflow:handler@1.0.0` (`world rippflow-handler`) contract under strict `wasm-micro`
//! resource bounds (32 MiB linear memory, 50M fuel, 5s timeout, max 4 outbound HTTP calls,
//! zero filesystem preopens, zero environment variables).

wit_bindgen::generate!({
    path: "wit/rippflow-handler-1.0.0.wit",
    world: "rippflow-handler",
});

use exports::rippflow::handler::guest::Guest;
use rippflow::handler::host;
use rippflow::handler::types::{
    ErrorKind, HandlerError, HandlerOutcome, HttpHeader, HttpRequest, HttpResponse,
    InvocationContext, LogLevel,
};
use serde_json::{json, Map, Value};
use wasm_guest_common::{extract_config_str, extract_config_u64, extract_config_val};

const HTTP_TIMEOUT_MS: u32 = 2_900;
const MAX_TEST_STREAM_BYTES: usize = 4_096;

struct SweAgentGuest;

impl Guest for SweAgentGuest {
    fn handle(ctx: InvocationContext) -> Result<HandlerOutcome, HandlerError> {
        let options: Value = serde_json::from_str(&ctx.options_json).unwrap_or_else(|_| json!({}));
        let payload: Value = ctx
            .payload_json
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!({}));

        let stage = logic::resolve_stage(&options, &ctx.metadata.phase);
        emit_info(
            &format!("executing swe-agent stage '{stage}'"),
            json!({
                "phase": ctx.metadata.phase,
                "stage": stage,
                "attempt": ctx.metadata.attempt,
                "loopCount": ctx.metadata.loop_count,
                "ownershipEpoch": ctx.metadata.ownership_epoch,
                "isReplay": ctx.metadata.is_replay,
            }),
        );

        let cfg = logic::RunConfig::from_inputs(&payload, &options, &ctx.metadata.execution_id)
            .map_err(|msg| permanent_error(ErrorKind::InvalidInput, "INVALID_WORKFLOW_INPUT", msg))?;

        match stage.as_str() {
            // Canonical external async_tool (`tool: llm_inference`) stages (workflow.yaml)
            "prepare-plan" => handle_prepare_plan(&ctx, &cfg, &payload, &options),
            "prepare-patch" => handle_prepare_patch(&ctx, &cfg, &payload, &options),
            "apply-and-test" => handle_apply_and_test(&ctx, &cfg, &payload, &options),
            "publish-review-draft" => handle_publish_review_draft(&ctx, &cfg, &payload),
            // Legacy inline broker stages preserved for workflow.json & workflow.edge.json
            "analyze-and-plan" => handle_analyze_and_plan(&ctx, &cfg, &payload, &options),
            "generate-and-patch" => handle_generate_and_patch(&ctx, &cfg, &payload),
            "execute-tests-and-verify" => handle_execute_tests_and_verify(&ctx, &cfg, &payload),
            "generate-code-review" => handle_generate_code_review(&ctx, &cfg, &payload),
            "finalize-after-approval" => handle_finalize_after_approval(&ctx, &cfg, &payload),
            other => Err(permanent_error(
                ErrorKind::InvalidInput,
                "UNKNOWN_SWE_STAGE",
                format!("unsupported SWE agent stage '{other}'"),
            )),
        }
    }
}

export!(SweAgentGuest);

fn resolve_mock_fault_for_phase(payload: &Value, options: &Value, phase_name: &str) -> Option<Value> {
    if let Some(by_phase) = extract_config_val(payload, options, "mockFaultByPhase")
        .and_then(Value::as_object)
    {
        if let Some(fault) = by_phase.get(phase_name) {
            if !fault.is_null() {
                return Some(fault.clone());
            }
        }
    }
    extract_config_val(payload, options, "mockFault")
        .filter(|v| !v.is_null())
        .cloned()
}

fn attach_mock_fault_propagation(out: &mut Map<String, Value>, payload: &Value, options: &Value) {
    if let Some(by_phase) = extract_config_val(payload, options, "mockFaultByPhase") {
        if !by_phase.is_null() {
            out.insert("mockFaultByPhase".into(), by_phase.clone());
        }
    }
}

fn handle_prepare_plan(
    ctx: &InvocationContext,
    cfg: &logic::RunConfig,
    payload: &Value,
    options: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let inspect_files = logic::resolve_inspect_files(payload, options);

    // Call 1: Inspect isolated synthetic repository files via authorized broker endpoint
    let inspect_url = format!("{}/v1/swe/inspect", cfg.broker_url);
    let inspect_resp = broker_post(&inspect_url, &json!({ "files": inspect_files }), None)?;
    let inspect_json = parse_swe_tool_response("swe_inspect", inspect_resp)?;

    let swe_fixture_files = inspect_json
        .get("files")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let task: Value = swe_fixture_files
        .get("task.json")
        .and_then(Value::as_str)
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| {
            json!({
                "taskId": "ENG-4021",
                "targetFile": "src/calibrator.py",
                "title": "Fix cryogenic drift compensation sign error and floor clamp"
            })
        });

    let task_id = task["taskId"].as_str().unwrap_or("ENG-4021");
    let target_file = task["targetFile"].as_str().unwrap_or("src/calibrator.py");
    let job_key = format!("{}:swe-plan", cfg.run_id);

    let mut llm_job = json!({
        "jobKey": job_key,
        "role": "primary",
        "taskDomain": "swe_plan",
        "prompt": format!("Analyze synthetic task {task_id} and plan minimal fix for {target_file}"),
        "iteration": 0,
        "correlationId": ctx.metadata.correlation_id,
        "maxOutputTokens": 256,
        "context": {
            "task": task,
            "inspectedFiles": inspect_files,
            "sweFixtureFiles": swe_fixture_files,
        }
    });
    if let Some(mf) = resolve_mock_fault_for_phase(payload, options, "llm-plan") {
        llm_job["mockFault"] = mf;
    }

    let mut out = cfg.base_propagation_map();
    attach_mock_fault_propagation(&mut out, payload, options);
    out.insert("task".into(), task);
    out.insert("sweFixtureFiles".into(), swe_fixture_files);
    out.insert("llmJobRequest".into(), llm_job);
    Ok(completed_outcome(Value::Object(out)))
}

fn handle_prepare_patch(
    ctx: &InvocationContext,
    cfg: &logic::RunConfig,
    payload: &Value,
    options: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let iteration = ctx.metadata.loop_count;
    let task = payload.get("task").cloned().unwrap_or_else(|| json!({}));
    let swe_fixture_files = payload
        .get("sweFixtureFiles")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let prior_test_failure = payload
        .get("priorTestFailure")
        .cloned()
        .unwrap_or(Value::Null);

    // On iteration 0 we arrive directly from `llm-plan`; validate the async callback result strictly.
    // On rework iterations (loop_count > 0) we arrive from `apply-and-test`, carrying the validated `plan`.
    let (plan, plan_llm_meta) = if iteration == 0 {
        let validated = logic::validate_llm_result(payload, "swe_plan")
            .map_err(|(code, msg)| permanent_error(ErrorKind::Permanent, code, msg))?;
        let plan_obj = validated["structuredOutput"].clone();
        let meta = json!({
            "provider": validated["provider"],
            "model": validated["model"],
            "mode": validated["mode"],
            "responseId": validated["responseId"],
            "inferenceLatencyMs": validated["inferenceLatencyMs"],
            "usage": validated["usage"],
        });
        (plan_obj, meta)
    } else {
        (
            payload.get("plan").cloned().unwrap_or_else(|| json!({})),
            payload
                .get("planLlmMeta")
                .cloned()
                .unwrap_or_else(|| json!({})),
        )
    };

    let job_key = format!("{}:swe-patch:{}", cfg.run_id, iteration);
    let mut llm_job = json!({
        "jobKey": job_key,
        "role": "primary",
        "taskDomain": "swe_patch",
        "prompt": format!(
            "Generate deterministic minimal patch for iteration {} addressing task {}",
            iteration,
            task["taskId"].as_str().unwrap_or("ENG-4021")
        ),
        "iteration": iteration,
        "correlationId": ctx.metadata.correlation_id,
        "maxOutputTokens": 1024,
        "context": {
            "simulatePartialFirstAttempt": cfg.simulate_partial_first_attempt,
            "priorTestFailure": prior_test_failure,
            "plan": plan,
            "sweFixtureFiles": swe_fixture_files,
        }
    });
    if let Some(mf) = resolve_mock_fault_for_phase(payload, options, "llm-patch") {
        llm_job["mockFault"] = mf;
    }

    let mut out = cfg.base_propagation_map();
    attach_mock_fault_propagation(&mut out, payload, options);
    out.insert("task".into(), task);
    out.insert("plan".into(), plan);
    out.insert("planLlmMeta".into(), plan_llm_meta);
    out.insert("sweFixtureFiles".into(), swe_fixture_files);
    out.insert("iteration".into(), json!(iteration));
    out.insert("llmJobRequest".into(), llm_job);
    Ok(completed_outcome(Value::Object(out)))
}

fn handle_apply_and_test(
    ctx: &InvocationContext,
    cfg: &logic::RunConfig,
    payload: &Value,
    options: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let iteration = ctx.metadata.loop_count;
    let task = payload.get("task").cloned().unwrap_or_else(|| json!({}));
    let plan = payload.get("plan").cloned().unwrap_or_else(|| json!({}));
    let swe_fixture_files = payload
        .get("sweFixtureFiles")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let validated = logic::validate_llm_result(payload, "swe_patch")
        .map_err(|(code, msg)| permanent_error(ErrorKind::Permanent, code, msg))?;
    let structured = &validated["structuredOutput"];
    let target_file = cfg
        .target_file_override
        .as_deref()
        .or_else(|| structured.get("targetFile").and_then(Value::as_str))
        .unwrap_or("src/calibrator.py");
    let patched_content = structured
        .get("patchedContent")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            permanent_error(
                ErrorKind::Permanent,
                "MISSING_PATCH_CONTENT",
                "async LLM swe_patch result omitted non-empty patchedContent".into(),
            )
        })?;

    // Call 1: Apply patch inside isolated synthetic workspace via authorized broker endpoint
    let patch_url = format!("{}/v1/swe/apply-patch", cfg.broker_url);
    let patch_resp = broker_post(
        &patch_url,
        &json!({
            "targetFile": target_file,
            "patchedContent": patched_content,
        }),
        Some(format!("{}:apply-patch:{}", cfg.run_id, iteration)),
    )?;
    let patch_result = parse_swe_tool_response("swe_apply_patch", patch_resp)?;

    // Call 2: Execute authorized test suite inside isolated synthetic workspace
    let tests_url = format!("{}/v1/swe/run-tests", cfg.broker_url);
    let test_resp = broker_post(&tests_url, &json!({ "tool": cfg.test_tool }), None)?;
    let test_json = parse_swe_tool_response("swe_run_tests", test_resp)?;

    let passed = test_json
        .get("passed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let exit_code = test_json
        .get("exitCode")
        .and_then(Value::as_i64)
        .unwrap_or(-1);
    let stdout = logic::truncate_utf8(
        test_json.get("stdout").and_then(Value::as_str).unwrap_or(""),
        MAX_TEST_STREAM_BYTES,
    );
    let stderr = logic::truncate_utf8(
        test_json.get("stderr").and_then(Value::as_str).unwrap_or(""),
        MAX_TEST_STREAM_BYTES,
    );

    let test_result = json!({
        "tool": cfg.test_tool,
        "iteration": iteration,
        "passed": passed,
        "exitCode": exit_code,
        "stdout": stdout,
        "stderr": stderr,
    });

    let mut out = cfg.base_propagation_map();
    attach_mock_fault_propagation(&mut out, payload, options);
    out.insert("task".into(), task.clone());
    out.insert("plan".into(), plan);
    if let Some(m) = payload.get("planLlmMeta") {
        out.insert("planLlmMeta".into(), m.clone());
    }
    out.insert("sweFixtureFiles".into(), swe_fixture_files);
    out.insert("iteration".into(), json!(iteration));
    out.insert("patchResult".into(), patch_result.clone());
    out.insert(
        "patchLlmMeta".into(),
        json!({
            "provider": validated["provider"],
            "model": validated["model"],
            "mode": validated["mode"],
            "responseId": validated["responseId"],
            "inferenceLatencyMs": validated["inferenceLatencyMs"],
            "usage": validated["usage"],
        }),
    );
    out.insert("testsPassed".into(), json!(passed));
    out.insert("testResult".into(), test_result.clone());

    if !passed {
        emit_info(
            "unit tests failed; requesting rework loop back to prepare-patch",
            json!({
                "iteration": iteration,
                "exitCode": exit_code,
            }),
        );
        out.insert("priorTestFailure".into(), test_result);
        return Ok(HandlerOutcome {
            outcome: "rework".into(),
            output_pointer: None,
            payload_json: Some(Value::Object(out).to_string()),
            context_mutations_json: None,
            async_continuation: None,
        });
    }

    let task_id = task["taskId"].as_str().unwrap_or("ENG-4021");
    let mut review_job = json!({
        "jobKey": format!("{}:swe-review", cfg.run_id),
        "role": "primary",
        "taskDomain": "swe_review",
        "prompt": format!("Review verified patch and passing unit tests for task {task_id}"),
        "iteration": iteration,
        "correlationId": ctx.metadata.correlation_id,
        "maxOutputTokens": 512,
        "context": {
            "task": task,
            "patchResult": patch_result,
            "testResult": test_result,
        }
    });
    if let Some(mf) = resolve_mock_fault_for_phase(payload, options, "llm-review") {
        review_job["mockFault"] = mf;
    }
    out.insert("llmJobRequest".into(), review_job);

    emit_info(
        "authorized unit test suite passed; dispatching async code review",
        json!({
            "iteration": iteration,
            "exitCode": exit_code,
        }),
    );
    Ok(completed_outcome(Value::Object(out)))
}

fn handle_publish_review_draft(
    _ctx: &InvocationContext,
    cfg: &logic::RunConfig,
    payload: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let validated = logic::validate_llm_result(payload, "swe_review")
        .map_err(|(code, msg)| permanent_error(ErrorKind::Permanent, code, msg))?;
    let code_review = validated["structuredOutput"].clone();

    let task = payload.get("task").cloned().unwrap_or_else(|| json!({}));
    let task_id = task["taskId"].as_str().unwrap_or("ENG-4021");
    let patch_result = payload
        .get("patchResult")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let test_result = payload
        .get("testResult")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let draft_payload = json!({
        "runId": cfg.run_id,
        "taskId": task_id,
        "approvalGateId": cfg.approval_gate_id,
        "codeReview": code_review,
        "patchResult": patch_result,
        "testResult": test_result,
        "llmExecution": {
            "transport": "async_tool:llm_inference",
            "plan": payload.get("planLlmMeta").cloned().unwrap_or(Value::Null),
            "patch": payload.get("patchLlmMeta").cloned().unwrap_or(Value::Null),
            "review": {
                "provider": validated["provider"],
                "model": validated["model"],
                "mode": validated["mode"],
                "responseId": validated["responseId"],
                "inferenceLatencyMs": validated["inferenceLatencyMs"],
                "usage": validated["usage"],
            }
        }
    });
    let write_url = format!("{}/v1/artifacts/write-json", cfg.broker_url);
    let write_resp = broker_post(
        &write_url,
        &json!({
            "relPath": "swe-review-draft.json",
            "data": draft_payload,
        }),
        Some(format!("{}:write-review-draft", cfg.run_id)),
    )?;
    let write_json = parse_json_200("write_review_draft", write_resp)?;

    let mut out = cfg.base_propagation_map();
    out.insert("task".into(), task);
    if let Some(plan) = payload.get("plan") {
        out.insert("plan".into(), plan.clone());
    }
    out.insert("patchResult".into(), patch_result);
    out.insert("testResult".into(), test_result);
    out.insert("testsPassed".into(), json!(true));
    out.insert("codeReview".into(), code_review);
    out.insert("reviewDraftArtifact".into(), write_json);
    Ok(completed_outcome(Value::Object(out)))
}

fn handle_analyze_and_plan(
    ctx: &InvocationContext,
    cfg: &logic::RunConfig,
    payload: &Value,
    options: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let inspect_files = logic::resolve_inspect_files(payload, options);

    // Call 1: Inspect isolated synthetic repository files via authorized broker endpoint
    let inspect_url = format!("{}/v1/swe/inspect", cfg.broker_url);
    let inspect_resp = broker_post(&inspect_url, &json!({ "files": inspect_files }), None)?;
    let inspect_json = parse_swe_tool_response("swe_inspect", inspect_resp)?;

    let task: Value = inspect_json
        .get("files")
        .and_then(|f| f.get("task.json"))
        .and_then(Value::as_str)
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| {
            json!({
                "taskId": "ENG-4021",
                "targetFile": "src/calibrator.py",
                "title": "Fix cryogenic drift compensation sign error and floor clamp"
            })
        });

    let task_id = task["taskId"].as_str().unwrap_or("ENG-4021");
    let target_file = task["targetFile"].as_str().unwrap_or("src/calibrator.py");

    // Call 2: Invoke LLM planner with durable run-scoped idempotencyKey so crash recovery
    // hits the provider idempotency cache rather than repeating a completed LLM request.
    let base_key = format!("{}:swe-plan", cfg.run_id);
    let llm_body = json!({
        "provider": cfg.provider,
        "model": cfg.model,
        "taskDomain": "swe_plan",
        "prompt": format!("Analyze synthetic task {task_id} and plan minimal fix for {target_file}"),
        "iteration": 0,
        "correlationId": ctx.metadata.correlation_id,
        "maxOutputTokens": 256,
        "context": {
            "task": task,
            "inspectedFiles": inspect_files,
        }
    });
    let llm_resp = invoke_llm_with_idempotency(
        &cfg.broker_url,
        &base_key,
        ctx.metadata.attempt,
        llm_body,
    )?;

    let plan = llm_resp
        .get("structuredOutput")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let cache_hit = llm_resp
        .get("idempotencyCacheHit")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let response_id = llm_resp
        .get("responseId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    emit_info(
        "completed swe_plan LLM invocation",
        json!({
            "idempotencyKey": base_key,
            "idempotencyCacheHit": cache_hit,
            "responseId": response_id,
            "ownershipEpoch": ctx.metadata.ownership_epoch,
        }),
    );

    // Deterministic crash-injection boundary for Scenario 5 (edge run --db + edge recover --db):
    // terminates AFTER the swe_plan LLM call has succeeded and BEFORE SQLite commits the phase.
    if cfg.crash_after_plan_llm_on_epoch == Some(ctx.metadata.ownership_epoch) {
        return Err(permanent_error(
            ErrorKind::Permanent,
            "WORKER_TERMINATED_AFTER_LLM_BEFORE_CHECKPOINT",
            format!(
                "simulated worker termination on ownership epoch {} after completed swe_plan LLM call '{}'",
                ctx.metadata.ownership_epoch, response_id
            ),
        ));
    }

    let mut out = cfg.base_propagation_map();
    out.insert("task".into(), task);
    out.insert("plan".into(), plan);
    out.insert(
        "planLlmUsage".into(),
        llm_resp.get("usage").cloned().unwrap_or_else(|| json!({})),
    );
    out.insert("planCacheHit".into(), json!(cache_hit));
    out.insert("planResponseId".into(), json!(response_id));

    Ok(completed_outcome(Value::Object(out)))
}

fn handle_generate_and_patch(
    ctx: &InvocationContext,
    cfg: &logic::RunConfig,
    payload: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let iteration = ctx.metadata.loop_count;
    let plan = payload.get("plan").cloned().unwrap_or_else(|| json!({}));
    let task = payload.get("task").cloned().unwrap_or_else(|| json!({}));
    let prior_test_failure = payload
        .get("priorTestFailure")
        .cloned()
        .unwrap_or(Value::Null);

    // Call 1: Generate patch via LLM broker with iteration-scoped durable idempotencyKey
    let base_key = format!("{}:swe-patch:{}", cfg.run_id, iteration);
    let llm_body = json!({
        "provider": cfg.provider,
        "model": cfg.model,
        "taskDomain": "swe_patch",
        "prompt": format!(
            "Generate deterministic minimal patch for iteration {} addressing task {}",
            iteration,
            task["taskId"].as_str().unwrap_or("ENG-4021")
        ),
        "iteration": iteration,
        "correlationId": ctx.metadata.correlation_id,
        "maxOutputTokens": 384,
        "context": {
            "simulatePartialFirstAttempt": cfg.simulate_partial_first_attempt,
            "priorTestFailure": prior_test_failure,
            "plan": plan,
        }
    });
    let llm_resp = invoke_llm_with_idempotency(
        &cfg.broker_url,
        &base_key,
        ctx.metadata.attempt,
        llm_body,
    )?;

    let structured = llm_resp
        .get("structuredOutput")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let target_file = cfg
        .target_file_override
        .as_deref()
        .or_else(|| structured.get("targetFile").and_then(Value::as_str))
        .unwrap_or("src/calibrator.py");
    let patched_content = structured
        .get("patchedContent")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            permanent_error(
                ErrorKind::Permanent,
                "MISSING_PATCH_CONTENT",
                "LLM swe_patch response omitted patchedContent".into(),
            )
        })?;

    // Call 2: Apply patch inside isolated synthetic workspace via authorized broker endpoint
    let patch_url = format!("{}/v1/swe/apply-patch", cfg.broker_url);
    let patch_resp = broker_post(
        &patch_url,
        &json!({
            "targetFile": target_file,
            "patchedContent": patched_content,
        }),
        Some(format!("{}:apply-patch:{}", cfg.run_id, iteration)),
    )?;
    let patch_result = parse_swe_tool_response("swe_apply_patch", patch_resp)?;

    emit_info(
        "applied isolated repository patch",
        json!({
            "iteration": iteration,
            "targetFile": target_file,
            "afterSha256": patch_result.get("afterSha256"),
        }),
    );

    let mut out = cfg.base_propagation_map();
    out.insert("task".into(), task);
    out.insert("plan".into(), plan);
    out.insert("iteration".into(), json!(iteration));
    out.insert("patchResult".into(), patch_result);
    out.insert(
        "patchRationale".into(),
        structured
            .get("rationale")
            .cloned()
            .unwrap_or_else(|| json!("")),
    );
    out.insert(
        "patchLlmUsage".into(),
        llm_resp.get("usage").cloned().unwrap_or_else(|| json!({})),
    );
    out.insert(
        "patchCacheHit".into(),
        llm_resp
            .get("idempotencyCacheHit")
            .cloned()
            .unwrap_or(json!(false)),
    );

    Ok(completed_outcome(Value::Object(out)))
}

fn handle_execute_tests_and_verify(
    ctx: &InvocationContext,
    cfg: &logic::RunConfig,
    payload: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let iteration = ctx.metadata.loop_count;

    // Call 1: Execute authorized test suite inside isolated synthetic workspace
    let tests_url = format!("{}/v1/swe/run-tests", cfg.broker_url);
    let test_resp = broker_post(&tests_url, &json!({ "tool": cfg.test_tool }), None)?;
    let test_json = parse_swe_tool_response("swe_run_tests", test_resp)?;

    let passed = test_json
        .get("passed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let exit_code = test_json
        .get("exitCode")
        .and_then(Value::as_i64)
        .unwrap_or(-1);
    let stdout = logic::truncate_utf8(
        test_json.get("stdout").and_then(Value::as_str).unwrap_or(""),
        MAX_TEST_STREAM_BYTES,
    );
    let stderr = logic::truncate_utf8(
        test_json.get("stderr").and_then(Value::as_str).unwrap_or(""),
        MAX_TEST_STREAM_BYTES,
    );

    let test_result = json!({
        "tool": cfg.test_tool,
        "iteration": iteration,
        "passed": passed,
        "exitCode": exit_code,
        "stdout": stdout,
        "stderr": stderr,
    });

    let mut out = cfg.base_propagation_map();
    if let Some(task) = payload.get("task") {
        out.insert("task".into(), task.clone());
    }
    if let Some(plan) = payload.get("plan") {
        out.insert("plan".into(), plan.clone());
    }
    if let Some(patch_result) = payload.get("patchResult") {
        out.insert("patchResult".into(), patch_result.clone());
    }
    out.insert("iteration".into(), json!(iteration));
    out.insert("testsPassed".into(), json!(passed));
    out.insert("testResult".into(), test_result.clone());

    if !passed {
        emit_info(
            "unit tests failed; requesting rework loop back to generate-and-patch",
            json!({
                "iteration": iteration,
                "exitCode": exit_code,
            }),
        );
        out.insert("priorTestFailure".into(), test_result);
        return Ok(HandlerOutcome {
            outcome: "rework".into(),
            output_pointer: None,
            payload_json: Some(Value::Object(out).to_string()),
            context_mutations_json: None,
            async_continuation: None,
        });
    }

    emit_info(
        "authorized unit test suite passed",
        json!({
            "iteration": iteration,
            "exitCode": exit_code,
        }),
    );

    Ok(completed_outcome(Value::Object(out)))
}

fn handle_generate_code_review(
    ctx: &InvocationContext,
    cfg: &logic::RunConfig,
    payload: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let task = payload.get("task").cloned().unwrap_or_else(|| json!({}));
    let task_id = task["taskId"].as_str().unwrap_or("ENG-4021");
    let patch_result = payload
        .get("patchResult")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let test_result = payload
        .get("testResult")
        .cloned()
        .unwrap_or_else(|| json!({}));

    // Call 1: Generate structured code review via LLM broker
    let base_key = format!("{}:swe-review", cfg.run_id);
    let llm_body = json!({
        "provider": cfg.provider,
        "model": cfg.model,
        "taskDomain": "swe_review",
        "prompt": format!("Review verified patch and passing unit tests for task {task_id}"),
        "iteration": ctx.metadata.loop_count,
        "correlationId": ctx.metadata.correlation_id,
        "maxOutputTokens": 256,
        "context": {
            "task": task,
            "patchResult": patch_result,
            "testResult": test_result,
        }
    });
    let llm_resp = invoke_llm_with_idempotency(
        &cfg.broker_url,
        &base_key,
        ctx.metadata.attempt,
        llm_body,
    )?;
    let code_review = llm_resp
        .get("structuredOutput")
        .cloned()
        .unwrap_or_else(|| json!({}));

    // Call 2: Persist draft code review artifact for human reviewer inspection
    let draft_payload = json!({
        "runId": cfg.run_id,
        "taskId": task_id,
        "approvalGateId": cfg.approval_gate_id,
        "codeReview": code_review,
        "patchResult": patch_result,
        "testResult": test_result,
    });
    let write_url = format!("{}/v1/artifacts/write-json", cfg.broker_url);
    let write_resp = broker_post(
        &write_url,
        &json!({
            "relPath": "swe-review-draft.json",
            "data": draft_payload,
        }),
        Some(format!("{}:write-review-draft", cfg.run_id)),
    )?;
    let write_json = parse_json_200("write_review_draft", write_resp)?;

    let mut out = cfg.base_propagation_map();
    out.insert("task".into(), task);
    if let Some(plan) = payload.get("plan") {
        out.insert("plan".into(), plan.clone());
    }
    out.insert("patchResult".into(), patch_result);
    out.insert("testResult".into(), test_result);
    out.insert("testsPassed".into(), json!(true));
    out.insert("codeReview".into(), code_review);
    out.insert("reviewDraftArtifact".into(), write_json);

    Ok(completed_outcome(Value::Object(out)))
}

fn handle_finalize_after_approval(
    _ctx: &InvocationContext,
    cfg: &logic::RunConfig,
    payload: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    // Call 1: Verify authoritative human approval state from host capability broker
    let status_url = format!(
        "{}/v1/approvals/status?gateId={}",
        cfg.broker_url,
        logic::encode_query_component(&cfg.approval_gate_id)
    );
    let status_resp = broker_get(&status_url)?;
    let status_json = parse_json_200("approval_status", status_resp)?;

    let approval = logic::verify_human_approval(
        &cfg.approval_gate_id,
        &status_json,
        payload.get("approval"),
    )
    .map_err(|(code, message)| permanent_error(ErrorKind::Permanent, code, message))?;

    let task = payload.get("task").cloned().unwrap_or_else(|| json!({}));
    let task_id = task["taskId"].as_str().unwrap_or("ENG-4021");
    let code_review = payload.get("codeReview").cloned().unwrap_or_else(|| json!({}));
    let patch_result = payload
        .get("patchResult")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let test_result = payload
        .get("testResult")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let final_package = logic::build_final_package(
        &cfg.run_id,
        task_id,
        &code_review,
        &approval,
        &patch_result,
        &test_result,
    );

    // Call 2: Persist final approved SWE package atomically
    let write_url = format!("{}/v1/artifacts/write-json", cfg.broker_url);
    let write_resp = broker_post(
        &write_url,
        &json!({
            "relPath": "swe-final-package.json",
            "data": final_package,
        }),
        Some(format!("{}:write-final-package", cfg.run_id)),
    )?;
    let artifact = parse_json_200("write_final_package", write_resp)?;

    emit_info(
        "finalized approved SWE package",
        json!({
            "runId": cfg.run_id,
            "taskId": task_id,
            "gateId": approval.gate_id,
            "actor": approval.actor,
            "duplicatesRejected": approval.duplicates_rejected,
        }),
    );

    Ok(completed_outcome(json!({
        "status": "approved_and_finalized",
        "runId": cfg.run_id,
        "taskId": task_id,
        "finalPackage": final_package,
        "artifact": artifact,
    })))
}

fn invoke_llm_with_idempotency(
    broker_url: &str,
    base_key: &str,
    attempt: u32,
    mut req_body: Value,
) -> Result<Value, HandlerError> {
    let url = format!("{broker_url}/v1/llm/invoke");
    req_body["idempotencyKey"] = json!(base_key);
    let resp = broker_post(&url, &req_body, Some(base_key.to_string()))?;

    match logic::classify_llm_http_response(resp.status, &resp.body, attempt) {
        logic::LlmCallDecision::Success(val) => Ok(val),
        logic::LlmCallDecision::RetryWithAttemptKey => {
            // Prior attempt failed pre-execution (e.g. HTTP 429/503) and released the base
            // budget reservation without populating the LLM idempotency cache. Issue the
            // retry under an attempt-qualified key so the shared budget ledger admits it.
            let attempt_key = format!("{base_key}:attempt-{attempt}");
            req_body["idempotencyKey"] = json!(attempt_key);
            let retry_resp = broker_post(&url, &req_body, Some(attempt_key))?;
            match logic::classify_llm_http_response(retry_resp.status, &retry_resp.body, 1) {
                logic::LlmCallDecision::Success(val) => Ok(val),
                logic::LlmCallDecision::Retryable {
                    code,
                    message,
                    retry_after_ms,
                } => Err(HandlerError {
                    kind: ErrorKind::Retryable,
                    code,
                    message,
                    retry_after_ms,
                    details_json: None,
                }),
                logic::LlmCallDecision::Permanent { code, message } => {
                    Err(permanent_error(ErrorKind::Permanent, &code, message))
                }
                logic::LlmCallDecision::RetryWithAttemptKey => Err(permanent_error(
                    ErrorKind::Permanent,
                    "BUDGET_EXHAUSTED",
                    "budget ledger rejected retry reservation".into(),
                )),
            }
        }
        logic::LlmCallDecision::Retryable {
            code,
            message,
            retry_after_ms,
        } => Err(HandlerError {
            kind: ErrorKind::Retryable,
            code,
            message,
            retry_after_ms,
            details_json: None,
        }),
        logic::LlmCallDecision::Permanent { code, message } => {
            Err(permanent_error(ErrorKind::Permanent, &code, message))
        }
    }
}

fn broker_post(
    url: &str,
    body: &Value,
    idempotency_key: Option<String>,
) -> Result<HttpResponse, HandlerError> {
    let bytes = serde_json::to_vec(body).map_err(|e| {
        permanent_error(
            ErrorKind::Permanent,
            "JSON_SERIALIZE_ERROR",
            format!("serialize request body for '{url}': {e}"),
        )
    })?;
    host::http_invoke(&HttpRequest {
        method: "POST".into(),
        url: url.into(),
        headers: vec![HttpHeader {
            name: "content-type".into(),
            value: "application/json".into(),
        }],
        body: bytes,
        timeout_ms: Some(HTTP_TIMEOUT_MS),
        idempotency_key,
        sign_rippflow_auth: false,
    })
}

fn broker_get(url: &str) -> Result<HttpResponse, HandlerError> {
    host::http_invoke(&HttpRequest {
        method: "GET".into(),
        url: url.into(),
        headers: Vec::new(),
        body: Vec::new(),
        timeout_ms: Some(HTTP_TIMEOUT_MS),
        idempotency_key: None,
        sign_rippflow_auth: false,
    })
}

fn parse_swe_tool_response(op: &str, resp: HttpResponse) -> Result<Value, HandlerError> {
    let parsed: Value = serde_json::from_slice(&resp.body).unwrap_or_else(|_| {
        json!({ "error": String::from_utf8_lossy(&resp.body).to_string() })
    });
    if resp.status == 403 {
        let msg = parsed["error"]
            .as_str()
            .unwrap_or("unauthorized tool operation rejected by broker")
            .to_string();
        return Err(permanent_error(
            ErrorKind::Permanent,
            "UNAUTHORIZED_TOOL_OPERATION",
            msg,
        ));
    }
    if resp.status != 200 {
        let msg = parsed["error"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| format!("{op} failed with HTTP {}", resp.status));
        return Err(permanent_error(
            ErrorKind::Permanent,
            "SWE_TOOL_ERROR",
            msg,
        ));
    }
    Ok(parsed)
}

fn parse_json_200(op: &str, resp: HttpResponse) -> Result<Value, HandlerError> {
    let parsed: Value = serde_json::from_slice(&resp.body).unwrap_or_else(|_| {
        json!({ "error": String::from_utf8_lossy(&resp.body).to_string() })
    });
    if resp.status != 200 {
        let msg = parsed["error"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| format!("{op} failed with HTTP {}", resp.status));
        return Err(permanent_error(
            ErrorKind::Permanent,
            "BROKER_HTTP_ERROR",
            msg,
        ));
    }
    Ok(parsed)
}

fn emit_info(message: &str, fields: Value) {
    let _ = host::emit_log(LogLevel::Info, message, Some(&fields.to_string()));
}

fn completed_outcome(payload: Value) -> HandlerOutcome {
    HandlerOutcome {
        outcome: "completed".into(),
        output_pointer: None,
        payload_json: Some(payload.to_string()),
        context_mutations_json: None,
        async_continuation: None,
    }
}

fn permanent_error(kind: ErrorKind, code: &str, message: String) -> HandlerError {
    HandlerError {
        kind,
        code: code.into(),
        message,
        retry_after_ms: None,
        details_json: None,
    }
}

/// Pure deterministic logic tested natively via `cargo test` and compiled into `wasm32-wasip2`.
pub mod logic {
    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct RunConfig {
        pub broker_url: String,
        pub run_id: String,
        pub provider: String,
        pub model: String,
        pub simulate_partial_first_attempt: bool,
        pub test_tool: String,
        pub approval_gate_id: String,
        pub target_file_override: Option<String>,
        pub test_local_async_duplicate_callback: bool,
        pub crash_after_plan_llm_on_epoch: Option<u64>,
    }

    impl RunConfig {
        pub fn from_inputs(
            payload: &Value,
            options: &Value,
            fallback_execution_id: &str,
        ) -> Result<Self, String> {
            let broker_url = extract_config_str(payload, options, "brokerUrl")
                .map(|s| s.trim_end_matches('/').to_string())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "missing required 'brokerUrl' in workflow payload/options".to_string())?;

            let run_id = extract_config_str(payload, options, "runId")
                .filter(|s| !s.is_empty())
                .unwrap_or(fallback_execution_id)
                .to_string();

            let provider = extract_config_str(payload, options, "provider")
                .filter(|s| !s.is_empty())
                .unwrap_or("mock-alpha")
                .to_string();

            let model = extract_config_str(payload, options, "model")
                .filter(|s| !s.is_empty())
                .unwrap_or("meridian-fast-v1")
                .to_string();

            let simulate_partial_first_attempt =
                extract_config_val(payload, options, "simulatePartialFirstAttempt")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);

            let test_tool = extract_config_str(payload, options, "testTool")
                .filter(|s| !s.is_empty())
                .unwrap_or("python_unittest")
                .to_string();

            let approval_gate_id = extract_config_str(payload, options, "approvalGateId")
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("gate-{run_id}"));

            let target_file_override = extract_config_str(payload, options, "targetFileOverride")
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            let test_local_async_duplicate_callback =
                extract_config_val(payload, options, "testLocalAsyncDuplicateCallback")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);

            let crash_after_plan_llm_on_epoch =
                extract_config_u64(payload, options, "crashAfterPlanLlmOnEpoch");

            Ok(Self {
                broker_url,
                run_id,
                provider,
                model,
                simulate_partial_first_attempt,
                test_tool,
                approval_gate_id,
                target_file_override,
                test_local_async_duplicate_callback,
                crash_after_plan_llm_on_epoch,
            })
        }

        /// Builds propagated workflow context fields. Intentionally omits `stage` so downstream
        /// EdgeExecutor phases resolve their stage from authoritative `ctx.metadata.phase`.
        pub fn base_propagation_map(&self) -> Map<String, Value> {
            let mut m = Map::new();
            m.insert("brokerUrl".into(), json!(self.broker_url));
            m.insert("runId".into(), json!(self.run_id));
            m.insert("provider".into(), json!(self.provider));
            m.insert("model".into(), json!(self.model));
            m.insert(
                "simulatePartialFirstAttempt".into(),
                json!(self.simulate_partial_first_attempt),
            );
            m.insert("testTool".into(), json!(self.test_tool));
            m.insert("approvalGateId".into(), json!(self.approval_gate_id));
            if let Some(ref ov) = self.target_file_override {
                m.insert("targetFileOverride".into(), json!(ov));
            }
            if self.test_local_async_duplicate_callback {
                m.insert("testLocalAsyncDuplicateCallback".into(), json!(true));
            }
            m
        }
    }

    pub fn resolve_stage(options: &Value, metadata_phase: &str) -> String {
        options
            .get("stage")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(metadata_phase)
            .to_string()
    }

    pub fn resolve_inspect_files(payload: &Value, options: &Value) -> Vec<String> {
        if let Some(arr) = extract_config_val(payload, options, "inspectFiles")
            .and_then(Value::as_array)
        {
            let files: Vec<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            if !files.is_empty() {
                return files;
            }
        }
        vec![
            "task.json".into(),
            "src/calibrator.py".into(),
            "tests/test_calibrator.py".into(),
        ]
    }

    #[derive(Debug, PartialEq)]
    pub enum LlmCallDecision {
        Success(Value),
        RetryWithAttemptKey,
        Retryable {
            code: String,
            message: String,
            retry_after_ms: Option<u64>,
        },
        Permanent {
            code: String,
            message: String,
        },
    }

    pub fn classify_llm_http_response(
        status: u16,
        body: &[u8],
        attempt: u32,
    ) -> LlmCallDecision {
        let parsed: Value = serde_json::from_slice(body).unwrap_or_else(|_| {
            json!({ "message": String::from_utf8_lossy(body).to_string() })
        });
        if status == 200 {
            return LlmCallDecision::Success(parsed);
        }
        let code = parsed["code"]
            .as_str()
            .unwrap_or(match status {
                402 => "BUDGET_EXHAUSTED",
                429 => "LLM_RATE_LIMITED",
                503 => "LLM_PROVIDER_OUTAGE",
                504 => "LLM_TIMEOUT_UNKNOWN_OUTCOME",
                _ => "LLM_INVOCATION_FAILED",
            })
            .to_string();
        let message = parsed["message"]
            .as_str()
            .or_else(|| parsed["error"].as_str())
            .unwrap_or("LLM broker returned non-200 response")
            .to_string();
        let retry_after_ms = parsed["retryAfterMs"].as_u64();

        match status {
            402 => {
                // Distinguish a budget reservation previously released on HTTP 429/503 from
                // genuine budget exhaustion or conservative unknown-outcome retention.
                if attempt > 1 && message.contains("(Released)") {
                    LlmCallDecision::RetryWithAttemptKey
                } else {
                    LlmCallDecision::Permanent {
                        code: "BUDGET_EXHAUSTED".into(),
                        message,
                    }
                }
            }
            429 => LlmCallDecision::Retryable {
                code: "LLM_RATE_LIMITED".into(),
                message,
                retry_after_ms: retry_after_ms.or(Some(100)),
            },
            503 | 504 => LlmCallDecision::Retryable {
                code,
                message,
                retry_after_ms: retry_after_ms.or(Some(200)),
            },
            _ => LlmCallDecision::Permanent { code, message },
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct VerifiedApproval {
        pub gate_id: String,
        pub decision: String,
        pub actor: String,
        pub callback_id: String,
        pub duplicates_rejected: u64,
        pub delivery_count: u64,
    }

    pub fn verify_human_approval(
        expected_gate_id: &str,
        broker_status: &Value,
        callback_approval: Option<&Value>,
    ) -> Result<VerifiedApproval, (&'static str, String)> {
        let found = broker_status
            .get("found")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !found {
            return Err((
                "APPROVAL_REQUIRED",
                format!(
                    "human approval gate '{expected_gate_id}' has no committed approval decision"
                ),
            ));
        }

        let record = broker_status.get("record").unwrap_or(&Value::Null);
        let decision = record
            .get("decision")
            .and_then(Value::as_str)
            .unwrap_or("unknown");

        if decision != "approved" {
            return Err((
                "APPROVAL_REJECTED",
                format!(
                    "human approval gate '{expected_gate_id}' denied finalization (decision='{decision}')"
                ),
            ));
        }

        // Cross-check callback payload approval if delivered via Rippflow's async_tool gate.
        if let Some(cb) = callback_approval.filter(|v| !v.is_null()) {
            if let Some(cb_decision) = cb.get("decision").and_then(Value::as_str) {
                if cb_decision != "approved" {
                    return Err((
                        "APPROVAL_REJECTED",
                        format!(
                            "async callback approval decision '{cb_decision}' for gate '{expected_gate_id}' is not approved"
                        ),
                    ));
                }
            }
        }

        Ok(VerifiedApproval {
            gate_id: record
                .get("gateId")
                .and_then(Value::as_str)
                .unwrap_or(expected_gate_id)
                .to_string(),
            decision: decision.to_string(),
            actor: record
                .get("actor")
                .and_then(Value::as_str)
                .unwrap_or("reviewer")
                .to_string(),
            callback_id: record
                .get("callbackId")
                .and_then(Value::as_str)
                .unwrap_or("cb-unknown")
                .to_string(),
            duplicates_rejected: broker_status
                .get("duplicatesRejected")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            delivery_count: record
                .get("deliveryCount")
                .and_then(Value::as_u64)
                .unwrap_or(1),
        })
    }

    pub fn build_final_package(
        run_id: &str,
        task_id: &str,
        code_review: &Value,
        approval: &VerifiedApproval,
        patch_result: &Value,
        test_result: &Value,
    ) -> Value {
        json!({
            "runId": run_id,
            "taskId": task_id,
            "codeReview": code_review,
            "humanApproval": {
                "gateId": approval.gate_id,
                "decision": approval.decision,
                "actor": approval.actor,
                "callbackId": approval.callback_id,
                "duplicatesRejected": approval.duplicates_rejected,
                "deliveryCount": approval.delivery_count,
            },
            "patchApplied": true,
            "testsPassed": true,
            "patchResult": patch_result,
            "testResult": test_result,
        })
    }

    pub fn truncate_utf8(input: &str, max_bytes: usize) -> String {
        if input.len() <= max_bytes {
            return input.to_string();
        }
        let mut end = max_bytes;
        while end > 0 && !input.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...[truncated]", &input[..end])
    }

    pub fn validate_llm_result(
        payload: &Value,
        expected_domain: &str,
    ) -> Result<Value, (&'static str, String)> {
        let Some(res) = payload.get("llmResult").filter(|v| v.is_object()) else {
            return Err((
                "INVALID_LLM_RESULT",
                format!(
                    "missing required object 'llmResult' in async callback payload for '{expected_domain}'"
                ),
            ));
        };
        if res
            .get("malformedOutput")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Err((
                "MALFORMED_LLM_OUTPUT",
                format!("external LLM worker flagged malformed output for '{expected_domain}'"),
            ));
        }
        let Some(structured) = res.get("structuredOutput").filter(|v| v.is_object()) else {
            return Err((
                "INVALID_LLM_RESULT",
                format!(
                    "async LLM callback for '{expected_domain}' omitted object 'structuredOutput'"
                ),
            ));
        };
        if expected_domain == "swe_patch" {
            let content = structured
                .get("patchedContent")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if content.is_empty() {
                return Err((
                    "MISSING_PATCH_CONTENT",
                    "async LLM callback for 'swe_patch' omitted non-empty 'patchedContent'"
                        .to_string(),
                ));
            }
        }
        Ok(res.clone())
    }

    pub fn encode_query_component(raw: &str) -> String {
        let mut out = String::with_capacity(raw.len());
        for b in raw.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{:02X}", b));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::logic::*;
    use serde_json::json;

    #[test]
    fn config_resolves_defaults_and_omits_stage_on_propagation() {
        let payload = json!({
            "brokerUrl": "http://127.0.0.1:41234/",
            "runId": "run-001",
            "simulatePartialFirstAttempt": true,
        });
        let options = json!({ "stage": "analyze-and-plan" });
        let cfg = RunConfig::from_inputs(&payload, &options, "exec-fallback").unwrap();
        assert_eq!(cfg.broker_url, "http://127.0.0.1:41234");
        assert_eq!(cfg.run_id, "run-001");
        assert_eq!(cfg.provider, "mock-alpha");
        assert_eq!(cfg.model, "meridian-fast-v1");
        assert_eq!(cfg.test_tool, "python_unittest");
        assert_eq!(cfg.approval_gate_id, "gate-run-001");
        assert!(cfg.simulate_partial_first_attempt);

        let propagated = cfg.base_propagation_map();
        assert!(!propagated.contains_key("stage"));
        assert_eq!(resolve_stage(&options, "fallback"), "analyze-and-plan");
        assert_eq!(resolve_stage(&json!({}), "generate-and-patch"), "generate-and-patch");
    }

    #[test]
    fn llm_classification_distinguishes_budget_exhaustion_vs_released_retry_vs_429() {
        let rate_limit = br#"{"status":429,"code":"LLM_RATE_LIMITED","retryable":true,"retryAfterMs":120,"message":"rate limited"}"#;
        assert_eq!(
            classify_llm_http_response(429, rate_limit, 1),
            LlmCallDecision::Retryable {
                code: "LLM_RATE_LIMITED".into(),
                message: "rate limited".into(),
                retry_after_ms: Some(120),
            }
        );

        let budget_hard = br#"{"status":402,"code":"BUDGET_EXHAUSTED","message":"BUDGET_EXHAUSTED_USD: projected 500 exceeds 100"}"#;
        assert_eq!(
            classify_llm_http_response(402, budget_hard, 2),
            LlmCallDecision::Permanent {
                code: "BUDGET_EXHAUSTED".into(),
                message: "BUDGET_EXHAUSTED_USD: projected 500 exceeds 100".into(),
            }
        );

        let released = br#"{"status":402,"code":"BUDGET_EXHAUSTED","message":"idempotent replay for operation 'run:swe-patch:0' (Released)"}"#;
        assert_eq!(
            classify_llm_http_response(402, released, 2),
            LlmCallDecision::RetryWithAttemptKey
        );
        // UnknownOutcomeRetained must NEVER bypass budget conservation!
        let retained = br#"{"status":402,"code":"BUDGET_EXHAUSTED","message":"idempotent replay for operation 'run:swe-patch:0' (UnknownOutcomeRetained)"}"#;
        assert!(matches!(
            classify_llm_http_response(402, retained, 2),
            LlmCallDecision::Permanent { ref code, .. } if code == "BUDGET_EXHAUSTED"
        ));
    }

    #[test]
    fn approval_verification_fails_closed_when_missing_or_rejected() {
        let missing = json!({"found": false, "gateId": "gate-1"});
        assert_eq!(
            verify_human_approval("gate-1", &missing, None).unwrap_err().0,
            "APPROVAL_REQUIRED"
        );

        let rejected = json!({
            "found": true,
            "duplicatesRejected": 0,
            "record": {
                "gateId": "gate-1",
                "decision": "rejected",
                "actor": "reviewer-1",
                "callbackId": "cb-rej",
                "deliveryCount": 1
            }
        });
        assert_eq!(
            verify_human_approval("gate-1", &rejected, None).unwrap_err().0,
            "APPROVAL_REJECTED"
        );

        let approved = json!({
            "found": true,
            "duplicatesRejected": 2,
            "record": {
                "gateId": "gate-1",
                "decision": "approved",
                "actor": "staff-eng-01",
                "callbackId": "cb-ok",
                "deliveryCount": 3
            }
        });
        let verified = verify_human_approval("gate-1", &approved, Some(&json!({"decision": "approved"}))).unwrap();
        assert_eq!(verified.decision, "approved");
        assert_eq!(verified.duplicates_rejected, 2);
        assert_eq!(verified.delivery_count, 3);

        let pkg = build_final_package(
            "run-1",
            "ENG-4021",
            &json!({"approvedForHumanGate": true}),
            &verified,
            &json!({"ok": true}),
            &json!({"passed": true}),
        );
        assert_eq!(pkg["codeReview"]["approvedForHumanGate"], true);
        assert_eq!(pkg["humanApproval"]["decision"], "approved");
        assert_eq!(pkg["humanApproval"]["duplicatesRejected"], 2);
    }

    #[test]
    fn query_encoding_and_utf8_truncation_are_safe() {
        assert_eq!(encode_query_component("gate-run 01/a&b"), "gate-run%2001%2Fa%26b");
        let s = truncate_utf8("hello✓world", 7);
        assert!(s.ends_with("...[truncated]"));
    }

    #[test]
    fn async_llm_result_validation_fails_closed_on_missing_or_malformed() {
        assert_eq!(
            validate_llm_result(&json!({}), "swe_plan").unwrap_err().0,
            "INVALID_LLM_RESULT"
        );
        assert_eq!(
            validate_llm_result(
                &json!({"llmResult": {"malformedOutput": true, "structuredOutput": {}}}),
                "swe_plan"
            )
            .unwrap_err()
            .0,
            "MALFORMED_LLM_OUTPUT"
        );
        assert_eq!(
            validate_llm_result(
                &json!({"llmResult": {"structuredOutput": {"targetFile": "src/calibrator.py"}}}),
                "swe_patch"
            )
            .unwrap_err()
            .0,
            "MISSING_PATCH_CONTENT"
        );
        let ok = validate_llm_result(
            &json!({"llmResult": {"provider": "openai", "model": "gpt-4o-mini", "structuredOutput": {"targetFile": "src/calibrator.py", "patchedContent": "def x(): return 1\n"}}}),
            "swe_patch",
        )
        .unwrap();
        assert_eq!(ok["provider"], "openai");
    }
}
