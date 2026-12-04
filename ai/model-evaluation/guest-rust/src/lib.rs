pub mod logic;

wit_bindgen::generate!({
    path: "wit/rippflow-handler-1.0.0.wit",
    world: "rippflow-handler",
});

use exports::rippflow::handler::guest::Guest;
use logic::{
    build_completed_cell_artifact, build_idempotency_key, build_matrix_document,
    build_non_completed_cell_artifact, parse_model_spec, requests_live_provider,
    resolve_shard_cell, validate_provider_mode_with_broker, BUDGET_ENFORCEMENT_SCOPE,
    DEFAULT_DATASET_REL_PATH, DEFAULT_MODELS, DEFAULT_PROVIDER_MODE,
};
use rippflow::handler::host;
use rippflow::handler::types::{
    ErrorKind, HandlerError, HandlerOutcome, HttpHeader, HttpRequest, HttpResponse,
    InvocationContext, LogLevel,
};
use serde_json::{json, Value};
use wasm_guest_common::{extract_config_str, extract_config_val};

const HTTP_TIMEOUT_MS: u32 = 2_900;

struct ModelEvaluatorHandler;

impl Guest for ModelEvaluatorHandler {
    fn handle(ctx: InvocationContext) -> Result<HandlerOutcome, HandlerError> {
        let options: Value = serde_json::from_str(&ctx.options_json).unwrap_or_else(|_| json!({}));
        let payload: Value = ctx
            .payload_json
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!({}));

        let stage = match ctx.metadata.phase.as_str() {
            "load-matrix" | "load_matrix" => "load-matrix",
            "prepare-cell" | "prepare_cell" => "prepare-cell",
            "record-cell" | "record_cell" => "record-cell",
            "evaluate-cell" | "evaluate_cell" => "evaluate-cell",
            _ => options
                .get("stage")
                .and_then(Value::as_str)
                .unwrap_or(ctx.metadata.phase.as_str()),
        };

        match stage {
            "load-matrix" | "load_matrix" => handle_load_matrix(&ctx, &payload, &options),
            "prepare-cell" | "prepare_cell" => handle_prepare_cell(&ctx, &payload, &options),
            "record-cell" | "record_cell" => handle_record_cell(&ctx, &payload, &options),
            "evaluate-cell" | "evaluate_cell" => handle_evaluate_cell(&ctx, &payload, &options),
            other => Err(permanent_err(
                "UNKNOWN_STAGE",
                &format!("Rust model evaluator guest does not handle stage '{other}'"),
            )),
        }
    }
}

fn handle_load_matrix(
    ctx: &InvocationContext,
    payload: &Value,
    options: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let broker_url = require_broker_url(payload, options)?;
    let run_id = extract_config_str(payload, options, "runId")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(ctx.metadata.execution_id.as_str())
        .to_string();
    let dataset_rel_path = extract_config_str(payload, options, "datasetRelPath")
        .unwrap_or(DEFAULT_DATASET_REL_PATH)
        .to_string();
    let provider_mode = extract_config_str(payload, options, "providerExecutionMode")
        .or_else(|| extract_config_str(payload, options, "providerMode"))
        .unwrap_or(DEFAULT_PROVIDER_MODE)
        .to_string();
    let allow_live_llm = extract_config_val(payload, options, "allowLiveLlm")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let max_spend_usd = extract_config_val(payload, options, "maxSpendUsd").and_then(Value::as_f64);
    let disable_fallback = extract_config_val(payload, options, "disableFallback")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let model_specs: Vec<String> = extract_config_val(payload, options, "models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_MODELS.iter().map(|s| (*s).to_string()).collect());

    let mut parsed_models = Vec::with_capacity(model_specs.len());
    for spec in &model_specs {
        parsed_models.push(
            parse_model_spec(spec).map_err(|msg| invalid_input_err("INVALID_MODEL_SPEC", &msg))?,
        );
    }

    let fallback_spec = if disable_fallback {
        None
    } else {
        extract_config_str(payload, options, "fallbackModel")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    let parsed_fallback = match fallback_spec.as_deref() {
        Some(spec) => Some(
            parse_model_spec(spec)
                .map_err(|msg| invalid_input_err("INVALID_FALLBACK_MODEL", &msg))?,
        ),
        None => None,
    };

    // Fail-closed live provider guard (Scenario 10 & explicit host-brokered live mode).
    // Only queries host broker `/v1/llm/config` when live mode is explicitly opted in with a positive budget.
    let broker_live_enabled = if requests_live_provider(
        &provider_mode,
        &parsed_models,
        parsed_fallback.as_ref(),
    ) && allow_live_llm
        && max_spend_usd.is_some_and(|v| v.is_finite() && v > 0.0)
    {
        match get_json(&format!("{broker_url}/v1/llm/config")) {
            Ok(resp) if resp.status == 200 => serde_json::from_slice::<Value>(&resp.body)
                .ok()
                .and_then(|v| v.get("liveEnabled").and_then(Value::as_bool))
                .unwrap_or(false),
            _ => false,
        }
    } else {
        false
    };

    validate_provider_mode_with_broker(
        &provider_mode,
        &parsed_models,
        parsed_fallback.as_ref(),
        allow_live_llm,
        max_spend_usd,
        broker_live_enabled,
    )
    .map_err(|(code, msg)| permanent_err(&code, &msg))?;

    // Call 1 (HTTP): Read evaluation dataset from host broker
    let read_resp = post_json(
        &format!("{broker_url}/v1/artifacts/read-text"),
        &json!({
            "scope": "dataset",
            "relPath": dataset_rel_path,
        }),
        Some(&format!("{run_id}:load-matrix:read")),
    )?;
    if read_resp.status != 200 {
        return Err(permanent_err(
            "DATASET_READ_FAILED",
            &format!(
                "broker returned HTTP {} reading dataset '{}': {}",
                read_resp.status,
                dataset_rel_path,
                body_text(&read_resp)
            ),
        ));
    }

    let read_body: Value = parse_json_body(&read_resp)?;
    let content_str = read_body
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| permanent_err("DATASET_CONTENT_MISSING", "broker response missing content"))?;
    let dataset: Value = serde_json::from_str(content_str)
        .map_err(|e| invalid_input_err("DATASET_INVALID_JSON", &format!("invalid dataset JSON: {e}")))?;

    let matrix = build_matrix_document(
        &run_id,
        &dataset,
        &parsed_models,
        parsed_fallback.as_ref(),
        &provider_mode,
    )
    .map_err(|msg| invalid_input_err("MATRIX_BUILD_FAILED", &msg))?;

    let dataset_id = matrix["datasetId"].as_str().unwrap_or("meridian-eval-v1");
    let task_count = matrix["taskCount"].as_u64().unwrap_or(0);
    let cell_count = matrix["cellCount"].as_u64().unwrap_or(0);

    let _ = host::emit_log(
        LogLevel::Info,
        &format!(
            "loaded evaluation matrix '{dataset_id}' ({task_count} tasks x {} models = {cell_count} cells)",
            parsed_models.len()
        ),
        Some(
            &json!({
                "runId": run_id,
                "datasetId": dataset_id,
                "taskCount": task_count,
                "modelCount": parsed_models.len(),
                "cellCount": cell_count,
                "providerExecutionMode": provider_mode,
                "fallbackModel": fallback_spec,
            })
            .to_string(),
        ),
    );

    // Call 2 (HTTP): Persist matrix artifact for per-shard evaluators
    let matrix_rel_path = format!("eval-matrix/{run_id}.json");
    let write_resp = post_json(
        &format!("{broker_url}/v1/artifacts/write-json"),
        &json!({
            "relPath": matrix_rel_path,
            "data": matrix,
        }),
        Some(&format!("{run_id}:load-matrix:write")),
    )?;
    if write_resp.status != 200 {
        return Err(retryable_err(
            "MATRIX_WRITE_FAILED",
            &format!(
                "broker returned HTTP {} writing matrix '{}': {}",
                write_resp.status,
                matrix_rel_path,
                body_text(&write_resp)
            ),
            Some(100),
        ));
    }

    let mut out_payload = json!({
        "brokerUrl": broker_url,
        "runId": run_id,
        "datasetId": dataset_id,
        "matrixRelPath": matrix_rel_path,
        "models": model_specs,
        "fallbackModel": fallback_spec,
        "disableFallback": disable_fallback,
        "providerExecutionMode": provider_mode,
        "budgetEnforcementScope": BUDGET_ENFORCEMENT_SCOPE,
        "taskCount": task_count,
        "cellCount": cell_count,
    });

    // Propagate optional operational/test controls cleanly to downstream phases
    for passthrough_key in [
        "failAfterProviderResponseOnEpoch1Shard",
        "rerunSuffix",
        "reportRelPath",
        "maxOutputTokens",
        "mockFault",
        "mockFaultByPhase",
    ] {
        if let Some(v) = extract_config_val(payload, options, passthrough_key) {
            out_payload[passthrough_key] = v.clone();
        }
    }

    Ok(HandlerOutcome {
        outcome: "completed".to_string(),
        output_pointer: Some(matrix_rel_path),
        payload_json: Some(out_payload.to_string()),
        context_mutations_json: None,
        async_continuation: None,
    })
}

fn handle_prepare_cell(
    ctx: &InvocationContext,
    payload: &Value,
    options: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let broker_url = require_broker_url(payload, options)?;
    let run_id = extract_config_str(payload, options, "runId")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(ctx.metadata.execution_id.as_str())
        .to_string();
    let shard = ctx
        .metadata
        .shard
        .as_deref()
        .or_else(|| extract_config_str(payload, options, "shard"))
        .unwrap_or("default")
        .to_string();
    let rerun_suffix = extract_config_str(payload, options, "rerunSuffix").map(ToString::to_string);
    let max_output_tokens =
        extract_config_val(payload, options, "maxOutputTokens").and_then(Value::as_u64);
    let report_rel_path = extract_config_str(payload, options, "reportRelPath")
        .unwrap_or("model-evaluation-report.json")
        .to_string();

    // Call 1 (HTTP): Read evaluation matrix from host broker
    let matrix_rel_path = format!("eval-matrix/{run_id}.json");
    let matrix_resp = post_json(
        &format!("{broker_url}/v1/artifacts/read-text"),
        &json!({
            "scope": "output",
            "relPath": matrix_rel_path,
        }),
        Some(&format!("{run_id}:{shard}:read-matrix")),
    )?;
    if matrix_resp.status != 200 {
        return Err(permanent_err(
            "MATRIX_READ_FAILED",
            &format!(
                "broker returned HTTP {} reading matrix '{}': {}",
                matrix_resp.status,
                matrix_rel_path,
                body_text(&matrix_resp)
            ),
        ));
    }
    let matrix_wrap: Value = parse_json_body(&matrix_resp)?;
    let matrix_str = matrix_wrap
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| permanent_err("MATRIX_CONTENT_MISSING", "matrix artifact missing content"))?;
    let matrix: Value = serde_json::from_str(matrix_str)
        .map_err(|e| permanent_err("MATRIX_INVALID_JSON", &format!("invalid matrix JSON: {e}")))?;

    let dataset_id = matrix
        .get("datasetId")
        .and_then(Value::as_str)
        .unwrap_or("meridian-eval-v1")
        .to_string();
    let cell = resolve_shard_cell(&shard, &matrix)
        .map_err(|msg| invalid_input_err("SHARD_RESOLUTION_FAILED", &msg))?;

    let job_key = build_idempotency_key(
        &run_id,
        &cell.cell_id,
        1,
        rerun_suffix.as_deref(),
        false,
    );

    let mut llm_job = json!({
        "jobKey": job_key,
        "role": "primary",
        "taskDomain": "model_eval",
        "prompt": cell.prompt,
        "iteration": ctx.metadata.attempt.max(1),
        "correlationId": ctx.metadata.correlation_id,
        "maxOutputTokens": max_output_tokens.unwrap_or(256),
        "context": {
            "category": cell.category,
            "taskId": cell.task_id,
            "cellId": cell.cell_id,
            "expectedJsonKeys": cell.expected_json_keys,
        }
    });
    // Allow mock matrix comparisons to select mock-alpha/beta/gamma while keeping live worker
    // provider/model selection 100% bound to operator worker configuration!
    if cell.provider.starts_with("mock-") {
        llm_job["mockProvider"] = json!(cell.provider);
        llm_job["mockModel"] = json!(cell.model);
    }
    if let Some(mf) = extract_config_val(payload, options, "mockFaultByPhase")
        .and_then(Value::as_object)
        .and_then(|m| m.get("llm-evaluate"))
        .or_else(|| extract_config_val(payload, options, "mockFault"))
    {
        if !mf.is_null() {
            llm_job["mockFault"] = mf.clone();
        }
    }

    let out_payload = json!({
        "brokerUrl": broker_url,
        "runId": run_id,
        "datasetId": dataset_id,
        "reportRelPath": report_rel_path,
        "shard": shard,
        "jobKey": job_key,
        "cell": {
            "cellId": cell.cell_id,
            "shardId": cell.shard_id,
            "taskId": cell.task_id,
            "category": cell.category,
            "prompt": cell.prompt,
            "expectedJsonKeys": cell.expected_json_keys,
            "expectedKeywords": cell.expected_keywords,
            "provider": cell.provider,
            "model": cell.model,
        },
        "llmJobRequest": llm_job,
    });

    Ok(HandlerOutcome {
        outcome: "completed".to_string(),
        output_pointer: None,
        payload_json: Some(out_payload.to_string()),
        context_mutations_json: None,
        async_continuation: None,
    })
}

fn handle_record_cell(
    ctx: &InvocationContext,
    payload: &Value,
    options: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let broker_url = require_broker_url(payload, options)?;
    let run_id = extract_config_str(payload, options, "runId")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(ctx.metadata.execution_id.as_str())
        .to_string();
    let dataset_id = extract_config_str(payload, options, "datasetId")
        .unwrap_or("meridian-eval-v1")
        .to_string();
    let report_rel_path = extract_config_str(payload, options, "reportRelPath")
        .unwrap_or("model-evaluation-report.json")
        .to_string();
    let shard = ctx
        .metadata
        .shard
        .as_deref()
        .or_else(|| extract_config_str(payload, options, "shard"))
        .unwrap_or("default")
        .to_string();
    let job_key = extract_config_str(payload, options, "jobKey")
        .unwrap_or("unknown-job")
        .to_string();

    let cell_val = payload
        .get("cell")
        .filter(|v| v.is_object())
        .ok_or_else(|| permanent_err("MISSING_CELL_CONTEXT", "record-cell missing 'cell' context"))?;
    let cell = logic::ResolvedCell {
        cell_id: cell_val["cellId"].as_str().unwrap_or(&shard).to_string(),
        shard_id: cell_val["shardId"].as_str().unwrap_or(&shard).to_string(),
        task_id: cell_val["taskId"].as_str().unwrap_or("UNKNOWN").to_string(),
        category: cell_val["category"].as_str().unwrap_or("unknown").to_string(),
        prompt: cell_val["prompt"].as_str().unwrap_or("").to_string(),
        expected_json_keys: cell_val["expectedJsonKeys"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).map(ToString::to_string).collect())
            .unwrap_or_default(),
        expected_keywords: cell_val["expectedKeywords"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).map(ToString::to_string).collect())
            .unwrap_or_default(),
        provider: cell_val["provider"].as_str().unwrap_or("async").to_string(),
        model: cell_val["model"].as_str().unwrap_or("primary").to_string(),
    };

    let llm_result = payload
        .get("llmResult")
        .filter(|v| v.is_object())
        .ok_or_else(|| {
            permanent_err(
                "INVALID_LLM_RESULT",
                "record-cell missing object 'llmResult' from async callback",
            )
        })?;
    if llm_result
        .get("malformedOutput")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(permanent_err(
            "MALFORMED_LLM_OUTPUT",
            "external LLM worker flagged malformed model_eval output",
        ));
    }

    let mut cell_artifact = build_completed_cell_artifact(
        &cell,
        &run_id,
        &dataset_id,
        ctx.metadata.attempt.max(1),
        ctx.metadata.ownership_epoch,
        ctx.metadata.logical_timestamp_ms,
        &job_key,
        false,
        None,
        llm_result,
    );
    cell_artifact["deduplicatedFromDurableStore"] = payload
        .get("deduplicatedFromDurableStore")
        .cloned()
        .unwrap_or(json!(false));
    cell_artifact["asyncOperationId"] = payload
        .get("asyncOperationId")
        .cloned()
        .unwrap_or(Value::Null);
    cell_artifact["attemptsUsed"] = llm_result
        .get("attemptsUsed")
        .cloned()
        .unwrap_or(json!(1));

    let cell_rel_path = format!("eval-cells/{run_id}/{shard}.json");
    let write_body = json!({
        "relPath": cell_rel_path,
        "data": cell_artifact,
    });
    let write_idem = format!("{run_id}:{shard}:write-cell");
    let write_url = format!("{broker_url}/v1/artifacts/write-json");
    let write_resp = match post_json(&write_url, &write_body, Some(&write_idem)) {
        Ok(resp) => resp,
        Err(err) if err.code == "WASM_GOVERNOR_HTTP_CONCURRENCY_EXCEEDED" => {
            post_json(&write_url, &write_body, Some(&write_idem))?
        }
        Err(err) => return Err(err),
    };
    if write_resp.status != 200 {
        return Err(retryable_err(
            "CELL_ARTIFACT_WRITE_FAILED",
            &format!(
                "broker returned HTTP {} writing cell artifact '{}': {}",
                write_resp.status,
                cell_rel_path,
                body_text(&write_resp)
            ),
            Some(50),
        ));
    }

    let out_payload = json!({
        "brokerUrl": broker_url,
        "runId": run_id,
        "datasetId": dataset_id,
        "reportRelPath": report_rel_path,
        "shard": shard,
        "cellId": cell_artifact["cellId"],
        "provider": cell_artifact["provider"],
        "model": cell_artifact["model"],
        "providerExecutionMode": cell_artifact["providerExecutionMode"],
        "status": "completed",
        "cellArtifactPath": cell_rel_path,
        "costMicroUsd": cell_artifact["usage"]["costMicroUsd"],
    });

    Ok(HandlerOutcome {
        outcome: "completed".to_string(),
        output_pointer: Some(cell_rel_path),
        payload_json: Some(out_payload.to_string()),
        context_mutations_json: None,
        async_continuation: None,
    })
}

fn handle_evaluate_cell(
    ctx: &InvocationContext,
    payload: &Value,
    options: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let broker_url = require_broker_url(payload, options)?;
    let run_id = extract_config_str(payload, options, "runId")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(ctx.metadata.execution_id.as_str())
        .to_string();
    let shard = ctx
        .metadata
        .shard
        .as_deref()
        .or_else(|| extract_config_str(payload, options, "shard"))
        .unwrap_or("default")
        .to_string();
    let disable_fallback = extract_config_val(payload, options, "disableFallback")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let rerun_suffix = extract_config_str(payload, options, "rerunSuffix").map(ToString::to_string);
    let fail_after_provider_shard =
        extract_config_str(payload, options, "failAfterProviderResponseOnEpoch1Shard")
            .map(ToString::to_string);
    let max_output_tokens =
        extract_config_val(payload, options, "maxOutputTokens").and_then(Value::as_u64);

    // Scenario 8 guard: if simulating a worker crash after provider response during ownership epoch 1,
    // fail fast on retries within epoch 1 so we do NOT issue a duplicate LLM call prior to process exit.
    if ctx.metadata.ownership_epoch == 1
        && ctx.metadata.attempt > 1
        && fail_after_provider_shard.as_deref() == Some(shard.as_str())
    {
        return Err(permanent_err(
            "SIMULATED_WORKER_CRASH_AFTER_PROVIDER_RESPONSE",
            &format!(
                "simulated worker failure after provider response for shard '{shard}' (epoch 1, attempt {})",
                ctx.metadata.attempt
            ),
        ));
    }

    // Call 1 (HTTP): Read evaluation matrix from host broker
    let matrix_rel_path = format!("eval-matrix/{run_id}.json");
    let matrix_resp = post_json(
        &format!("{broker_url}/v1/artifacts/read-text"),
        &json!({
            "scope": "output",
            "relPath": matrix_rel_path,
        }),
        Some(&format!("{run_id}:{shard}:read-matrix")),
    )?;
    if matrix_resp.status != 200 {
        return Err(permanent_err(
            "MATRIX_READ_FAILED",
            &format!(
                "broker returned HTTP {} reading matrix '{}': {}",
                matrix_resp.status,
                matrix_rel_path,
                body_text(&matrix_resp)
            ),
        ));
    }
    let matrix_wrap: Value = parse_json_body(&matrix_resp)?;
    let matrix_str = matrix_wrap
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| permanent_err("MATRIX_CONTENT_MISSING", "matrix artifact missing content"))?;
    let matrix: Value = serde_json::from_str(matrix_str)
        .map_err(|e| permanent_err("MATRIX_INVALID_JSON", &format!("invalid matrix JSON: {e}")))?;

    let dataset_id = matrix
        .get("datasetId")
        .and_then(Value::as_str)
        .unwrap_or("meridian-eval-v1")
        .to_string();
    let cell = resolve_shard_cell(&shard, &matrix)
        .map_err(|msg| invalid_input_err("SHARD_RESOLUTION_FAILED", &msg))?;

    let fallback_pair: Option<(String, String)> = if disable_fallback {
        None
    } else {
        extract_config_str(payload, options, "fallbackModel")
            .or_else(|| matrix.get("fallbackModel").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| parse_model_spec(s).ok())
            .filter(|(fp, fm)| !(fp == &cell.provider && fm == &cell.model))
    };

    // Call 2 (HTTP): Invoke primary LLM provider through host broker (atomically budget-checked).
    // When fallback is enabled, keep the primary idempotency key stable across governor/write retries
    // so an already-committed provider response is served from the broker cache rather than re-billed.
    // When fallback is disabled (retry-on-429 mode), include attempt > 1 so a retry after a released
    // 429 reservation receives a fresh atomic budget admission.
    let key_attempt = if disable_fallback {
        ctx.metadata.attempt.max(1)
    } else {
        1
    };
    let primary_idem_key = build_idempotency_key(
        &run_id,
        &cell.cell_id,
        key_attempt,
        rerun_suffix.as_deref(),
        false,
    );
    let primary_req = build_llm_request(
        &cell.provider,
        &cell.model,
        &cell.prompt,
        &cell.category,
        &cell.task_id,
        &cell.cell_id,
        &cell.expected_json_keys,
        ctx.metadata.attempt.max(1),
        &primary_idem_key,
        &ctx.metadata.correlation_id,
        max_output_tokens,
    );

    let llm_url = format!("{broker_url}/v1/llm/invoke");
    let primary_resp = post_json(&llm_url, &primary_req, Some(&primary_idem_key))?;

    let (cell_artifact, status_label, cost_micro_usd, fallback_used) = match primary_resp.status {
        200 => {
            let resp_json: Value = parse_json_body(&primary_resp)?;
            // Scenario 8: Worker crashes AFTER provider response was returned & cached by broker!
            if ctx.metadata.ownership_epoch == 1
                && fail_after_provider_shard.as_deref() == Some(shard.as_str())
            {
                let _ = host::emit_log(
                    LogLevel::Warn,
                    &format!(
                        "simulating worker crash AFTER provider response for shard '{shard}' (cached under '{primary_idem_key}')"
                    ),
                    Some(
                        &json!({
                            "shard": shard,
                            "cellId": cell.cell_id,
                            "idempotencyKey": primary_idem_key,
                            "ownershipEpoch": ctx.metadata.ownership_epoch,
                        })
                        .to_string(),
                    ),
                );
                return Err(permanent_err(
                    "SIMULATED_WORKER_CRASH_AFTER_PROVIDER_RESPONSE",
                    &format!(
                        "simulated worker failure after provider response for shard '{shard}'"
                    ),
                ));
            }
            let cost = resp_json["usage"]["costMicroUsd"].as_u64().unwrap_or(0);
            let artifact = build_completed_cell_artifact(
                &cell,
                &run_id,
                &dataset_id,
                ctx.metadata.attempt.max(1),
                ctx.metadata.ownership_epoch,
                ctx.metadata.logical_timestamp_ms,
                &primary_idem_key,
                false,
                None,
                &resp_json,
            );
            (artifact, "completed".to_string(), cost, false)
        }
        402 => {
            let err_json = serde_json::from_slice::<Value>(&primary_resp.body).unwrap_or_else(|_| json!({}));
            let code = err_json["code"].as_str().unwrap_or("BUDGET_EXHAUSTED");
            let msg = err_json["message"].as_str().unwrap_or("budget ceiling reached");
            // If a prior attempt already failed with 429/503 and released this primary operation_id,
            // and a fallback model is configured, route directly to the stable fallback idempotency key
            // (serving from broker cache if fallback already committed before a write retry).
            if msg.contains("(Released)") {
                if let Some((fb_provider, fb_model)) = fallback_pair {
                    let fallback_reason = format!(
                        "primary {}:{} previously failed and released reservation; routing retry to fallback",
                        cell.provider, cell.model
                    );
                    let fb_idem_key = build_idempotency_key(
                        &run_id,
                        &cell.cell_id,
                        1,
                        rerun_suffix.as_deref(),
                        true,
                    );
                    let fb_req = build_llm_request(
                        &fb_provider,
                        &fb_model,
                        &cell.prompt,
                        &cell.category,
                        &cell.task_id,
                        &cell.cell_id,
                        &cell.expected_json_keys,
                        ctx.metadata.attempt.max(1),
                        &fb_idem_key,
                        &ctx.metadata.correlation_id,
                        max_output_tokens,
                    );
                    let fb_resp = post_json(&llm_url, &fb_req, Some(&fb_idem_key))?;
                    match fb_resp.status {
                        200 => {
                            let resp_json: Value = parse_json_body(&fb_resp)?;
                            let cost = resp_json["usage"]["costMicroUsd"].as_u64().unwrap_or(0);
                            let artifact = build_completed_cell_artifact(
                                &cell,
                                &run_id,
                                &dataset_id,
                                ctx.metadata.attempt.max(1),
                                ctx.metadata.ownership_epoch,
                                ctx.metadata.logical_timestamp_ms,
                                &fb_idem_key,
                                true,
                                Some(&fallback_reason),
                                &resp_json,
                            );
                            (artifact, "completed".to_string(), cost, true)
                        }
                        402 => {
                            let fb_err = serde_json::from_slice::<Value>(&fb_resp.body)
                                .unwrap_or_else(|_| json!({}));
                            let artifact = build_non_completed_cell_artifact(
                                &cell,
                                &run_id,
                                &dataset_id,
                                ctx.metadata.attempt.max(1),
                                ctx.metadata.ownership_epoch,
                                ctx.metadata.logical_timestamp_ms,
                                &fb_idem_key,
                                true,
                                Some(&fallback_reason),
                                "budget_exhausted_skipped",
                                fb_err["code"].as_str().unwrap_or("BUDGET_EXHAUSTED"),
                                fb_err["message"]
                                    .as_str()
                                    .unwrap_or("fallback denied by budget ceiling"),
                                false,
                            );
                            (artifact, "budget_exhausted_skipped".to_string(), 0, true)
                        }
                        _ => {
                            return Err(retryable_err(
                                "FALLBACK_RETRY_FAILED",
                                &format!(
                                    "fallback {fb_provider}:{fb_model} returned HTTP {}",
                                    fb_resp.status
                                ),
                                Some(100),
                            ));
                        }
                    }
                } else {
                    let _ = host::emit_log(
                        LogLevel::Warn,
                        &format!("cell '{}' skipped due to budget exhaustion: {msg}", cell.cell_id),
                        Some(&json!({"cellId": cell.cell_id, "code": code}).to_string()),
                    );
                    let artifact = build_non_completed_cell_artifact(
                        &cell,
                        &run_id,
                        &dataset_id,
                        ctx.metadata.attempt.max(1),
                        ctx.metadata.ownership_epoch,
                        ctx.metadata.logical_timestamp_ms,
                        &primary_idem_key,
                        false,
                        None,
                        "budget_exhausted_skipped",
                        code,
                        msg,
                        false,
                    );
                    (artifact, "budget_exhausted_skipped".to_string(), 0, false)
                }
            } else {
                let _ = host::emit_log(
                    LogLevel::Warn,
                    &format!("cell '{}' skipped due to budget exhaustion: {msg}", cell.cell_id),
                    Some(&json!({"cellId": cell.cell_id, "code": code}).to_string()),
                );
                let artifact = build_non_completed_cell_artifact(
                    &cell,
                    &run_id,
                    &dataset_id,
                    ctx.metadata.attempt.max(1),
                    ctx.metadata.ownership_epoch,
                    ctx.metadata.logical_timestamp_ms,
                    &primary_idem_key,
                    false,
                    None,
                    "budget_exhausted_skipped",
                    code,
                    msg,
                    false,
                );
                (artifact, "budget_exhausted_skipped".to_string(), 0, false)
            }
        }
        504 => {
            let err_json = serde_json::from_slice::<Value>(&primary_resp.body).unwrap_or_else(|_| json!({}));
            let code = err_json["code"]
                .as_str()
                .unwrap_or("LLM_TIMEOUT_UNKNOWN_OUTCOME");
            let msg = err_json["message"]
                .as_str()
                .unwrap_or("provider timed out after submission; reservation retained conservatively");
            let _ = host::emit_log(
                LogLevel::Warn,
                &format!(
                    "cell '{}' timed out after provider submission; conservative budget retention active",
                    cell.cell_id
                ),
                Some(&json!({"cellId": cell.cell_id, "code": code}).to_string()),
            );
            let artifact = build_non_completed_cell_artifact(
                &cell,
                &run_id,
                &dataset_id,
                ctx.metadata.attempt.max(1),
                ctx.metadata.ownership_epoch,
                ctx.metadata.logical_timestamp_ms,
                &primary_idem_key,
                false,
                None,
                "timeout_unknown_billing_outcome",
                code,
                msg,
                true,
            );
            (
                artifact,
                "timeout_unknown_billing_outcome".to_string(),
                0,
                false,
            )
        }
        429 | 503 => {
            let err_json = serde_json::from_slice::<Value>(&primary_resp.body).unwrap_or_else(|_| json!({}));
            let primary_code = err_json["code"].as_str().unwrap_or(if primary_resp.status == 429 {
                "LLM_RATE_LIMITED"
            } else {
                "LLM_PROVIDER_OUTAGE"
            });
            let retry_after_ms = err_json["retryAfterMs"].as_u64().or(Some(100));
            let primary_msg = err_json["message"]
                .as_str()
                .unwrap_or("transient provider failure");

            // Concurrency saturation on a specific provider should retry against the same target model
            // rather than silently substituting a fallback model.
            let allow_fallback_for_code = primary_code != "PROVIDER_CONCURRENCY_SATURATED";
            if let Some((fb_provider, fb_model)) = fallback_pair.filter(|_| allow_fallback_for_code) {
                let fallback_reason = format!(
                    "primary {}:{} returned HTTP {} ({primary_code})",
                    cell.provider, cell.model, primary_resp.status
                );
                let _ = host::emit_log(
                    LogLevel::Warn,
                    &format!(
                        "cell '{}' falling back to {fb_provider}:{fb_model} after {fallback_reason}",
                        cell.cell_id
                    ),
                    Some(
                        &json!({
                            "cellId": cell.cell_id,
                            "primary": format!("{}:{}", cell.provider, cell.model),
                            "fallback": format!("{fb_provider}:{fb_model}"),
                            "reason": fallback_reason,
                        })
                        .to_string(),
                    ),
                );

                // Call 3 (HTTP): Retry once against fallback model
                let fb_idem_key = build_idempotency_key(
                    &run_id,
                    &cell.cell_id,
                    key_attempt,
                    rerun_suffix.as_deref(),
                    true,
                );
                let fb_req = build_llm_request(
                    &fb_provider,
                    &fb_model,
                    &cell.prompt,
                    &cell.category,
                    &cell.task_id,
                    &cell.cell_id,
                    &cell.expected_json_keys,
                    ctx.metadata.attempt.max(1),
                    &fb_idem_key,
                    &ctx.metadata.correlation_id,
                    max_output_tokens,
                );
                let fb_resp = post_json(&llm_url, &fb_req, Some(&fb_idem_key))?;
                match fb_resp.status {
                    200 => {
                        let resp_json: Value = parse_json_body(&fb_resp)?;
                        let cost = resp_json["usage"]["costMicroUsd"].as_u64().unwrap_or(0);
                        let artifact = build_completed_cell_artifact(
                            &cell,
                            &run_id,
                            &dataset_id,
                            ctx.metadata.attempt.max(1),
                            ctx.metadata.ownership_epoch,
                            ctx.metadata.logical_timestamp_ms,
                            &fb_idem_key,
                            true,
                            Some(&fallback_reason),
                            &resp_json,
                        );
                        (artifact, "completed".to_string(), cost, true)
                    }
                    402 => {
                        let fb_err = serde_json::from_slice::<Value>(&fb_resp.body)
                            .unwrap_or_else(|_| json!({}));
                        let artifact = build_non_completed_cell_artifact(
                            &cell,
                            &run_id,
                            &dataset_id,
                            ctx.metadata.attempt.max(1),
                            ctx.metadata.ownership_epoch,
                            ctx.metadata.logical_timestamp_ms,
                            &fb_idem_key,
                            true,
                            Some(&fallback_reason),
                            "budget_exhausted_skipped",
                            fb_err["code"].as_str().unwrap_or("BUDGET_EXHAUSTED"),
                            fb_err["message"]
                                .as_str()
                                .unwrap_or("fallback denied by budget ceiling"),
                            false,
                        );
                        (artifact, "budget_exhausted_skipped".to_string(), 0, true)
                    }
                    504 => {
                        let fb_err = serde_json::from_slice::<Value>(&fb_resp.body)
                            .unwrap_or_else(|_| json!({}));
                        let artifact = build_non_completed_cell_artifact(
                            &cell,
                            &run_id,
                            &dataset_id,
                            ctx.metadata.attempt.max(1),
                            ctx.metadata.ownership_epoch,
                            ctx.metadata.logical_timestamp_ms,
                            &fb_idem_key,
                            true,
                            Some(&fallback_reason),
                            "timeout_unknown_billing_outcome",
                            fb_err["code"]
                                .as_str()
                                .unwrap_or("LLM_TIMEOUT_UNKNOWN_OUTCOME"),
                            fb_err["message"]
                                .as_str()
                                .unwrap_or("fallback timed out after submission"),
                            true,
                        );
                        (
                            artifact,
                            "timeout_unknown_billing_outcome".to_string(),
                            0,
                            true,
                        )
                    }
                    _ => {
                        return Err(retryable_err(
                            primary_code,
                            &format!(
                                "primary ({primary_code}) and fallback ({fb_provider}:{fb_model} HTTP {}) both failed",
                                fb_resp.status
                            ),
                            retry_after_ms,
                        ));
                    }
                }
            } else {
                // No fallback configured (or disabled) -> return retryable HandlerError so Rippflow retries!
                let _ = host::emit_log(
                    LogLevel::Warn,
                    &format!(
                        "cell '{}' received retryable HTTP {} ({primary_code}) with no fallback; requesting Rippflow retry",
                        cell.cell_id, primary_resp.status
                    ),
                    Some(
                        &json!({
                            "cellId": cell.cell_id,
                            "attempt": ctx.metadata.attempt,
                            "code": primary_code,
                        })
                        .to_string(),
                    ),
                );
                return Err(retryable_err(
                    primary_code,
                    &format!(
                        "provider {}:{} returned HTTP {}: {primary_msg}",
                        cell.provider, cell.model, primary_resp.status
                    ),
                    retry_after_ms,
                ));
            }
        }
        other => {
            return Err(permanent_err(
                "LLM_PROVIDER_ERROR",
                &format!(
                    "unexpected HTTP {other} from LLM broker for cell '{}': {}",
                    cell.cell_id,
                    body_text(&primary_resp)
                ),
            ));
        }
    };

    // Call 3 (or 4 when fallback ran): Persist cell evaluation artifact cleanly.
    // If no fallback ran (only 2 HTTP calls spent so far), permit one immediate retry on transient
    // host HTTP concurrency backpressure so we avoid re-entering evaluate-cell after LLM commit.
    let cell_rel_path = format!("eval-cells/{run_id}/{shard}.json");
    let write_body = json!({
        "relPath": cell_rel_path,
        "data": cell_artifact,
    });
    let write_idem = format!("{run_id}:{shard}:write-cell");
    let write_url = format!("{broker_url}/v1/artifacts/write-json");
    let write_resp = match post_json(&write_url, &write_body, Some(&write_idem)) {
        Ok(resp) => resp,
        Err(err) if !fallback_used && err.code == "WASM_GOVERNOR_HTTP_CONCURRENCY_EXCEEDED" => {
            post_json(&write_url, &write_body, Some(&write_idem))?
        }
        Err(err) => return Err(err),
    };
    if write_resp.status != 200 {
        return Err(retryable_err(
            "CELL_ARTIFACT_WRITE_FAILED",
            &format!(
                "broker returned HTTP {} writing cell artifact '{}': {}",
                write_resp.status,
                cell_rel_path,
                body_text(&write_resp)
            ),
            Some(100),
        ));
    }

    let mut out_payload = json!({
        "brokerUrl": broker_url,
        "runId": run_id,
        "datasetId": dataset_id,
        "shard": shard,
        "cellId": cell.cell_id,
        "status": status_label,
        "fallbackUsed": fallback_used,
        "costMicroUsd": cost_micro_usd,
        "cellRelPath": cell_rel_path,
    });
    if let Some(v) = extract_config_val(payload, options, "reportRelPath") {
        out_payload["reportRelPath"] = v.clone();
    }

    Ok(HandlerOutcome {
        outcome: "completed".to_string(),
        output_pointer: Some(cell_rel_path),
        payload_json: Some(out_payload.to_string()),
        context_mutations_json: None,
        async_continuation: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_llm_request(
    provider: &str,
    model: &str,
    prompt: &str,
    category: &str,
    task_id: &str,
    cell_id: &str,
    expected_json_keys: &[String],
    iteration: u32,
    idempotency_key: &str,
    correlation_id: &str,
    max_output_tokens: Option<u64>,
) -> Value {
    let mut req = json!({
        "provider": provider,
        "model": model,
        "taskDomain": "model_eval",
        "prompt": prompt,
        "iteration": iteration,
        "idempotencyKey": idempotency_key,
        "correlationId": correlation_id,
        "context": {
            "category": category,
            "taskId": task_id,
            "cellId": cell_id,
            "expectedJsonKeys": expected_json_keys,
        }
    });
    if let Some(max_tok) = max_output_tokens {
        req["maxOutputTokens"] = json!(max_tok);
    }
    req
}

fn get_json(url: &str) -> Result<HttpResponse, HandlerError> {
    host::http_invoke(&HttpRequest {
        method: "GET".to_string(),
        url: url.to_string(),
        headers: vec![HttpHeader {
            name: "accept".to_string(),
            value: "application/json".to_string(),
        }],
        body: Vec::new(),
        timeout_ms: Some(HTTP_TIMEOUT_MS),
        idempotency_key: None,
        sign_rippflow_auth: false,
    })
}

fn require_broker_url(payload: &Value, options: &Value) -> Result<String, HandlerError> {
    extract_config_str(payload, options, "brokerUrl")
        .map(|s| s.trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            invalid_input_err(
                "MISSING_BROKER_URL",
                "payload or options must include non-empty 'brokerUrl'",
            )
        })
}

fn post_json(
    url: &str,
    body: &Value,
    idempotency_key: Option<&str>,
) -> Result<HttpResponse, HandlerError> {
    let bytes = serde_json::to_vec(body)
        .map_err(|e| permanent_err("SERIALIZE_ERROR", &format!("failed to encode request JSON: {e}")))?;
    host::http_invoke(&HttpRequest {
        method: "POST".to_string(),
        url: url.to_string(),
        headers: vec![HttpHeader {
            name: "content-type".to_string(),
            value: "application/json".to_string(),
        }],
        body: bytes,
        timeout_ms: Some(HTTP_TIMEOUT_MS),
        idempotency_key: idempotency_key.map(ToString::to_string),
        sign_rippflow_auth: false,
    })
    .map_err(|err| {
        if err.code == "WASM_GOVERNOR_HTTP_CONCURRENCY_EXCEEDED"
            || err.code == "WASM_GOVERNOR_ADMISSION_BACKPRESSURE"
        {
            HandlerError {
                kind: ErrorKind::Retryable,
                code: err.code,
                message: err.message,
                retry_after_ms: Some(50),
                details_json: err.details_json,
            }
        } else {
            err
        }
    })
}

fn parse_json_body(resp: &HttpResponse) -> Result<Value, HandlerError> {
    serde_json::from_slice(&resp.body).map_err(|e| {
        permanent_err(
            "INVALID_BROKER_JSON",
            &format!("broker returned invalid JSON (HTTP {}): {e}", resp.status),
        )
    })
}

fn body_text(resp: &HttpResponse) -> String {
    let raw = String::from_utf8_lossy(&resp.body);
    if raw.len() > 256 {
        format!("{}...", &raw[..256])
    } else {
        raw.into_owned()
    }
}

fn permanent_err(code: &str, message: &str) -> HandlerError {
    HandlerError {
        kind: ErrorKind::Permanent,
        code: code.to_string(),
        message: message.to_string(),
        retry_after_ms: None,
        details_json: None,
    }
}

fn invalid_input_err(code: &str, message: &str) -> HandlerError {
    HandlerError {
        kind: ErrorKind::InvalidInput,
        code: code.to_string(),
        message: message.to_string(),
        retry_after_ms: None,
        details_json: None,
    }
}

fn retryable_err(code: &str, message: &str, retry_after_ms: Option<u64>) -> HandlerError {
    HandlerError {
        kind: ErrorKind::Retryable,
        code: code.to_string(),
        message: message.to_string(),
        retry_after_ms,
        details_json: None,
    }
}

export!(ModelEvaluatorHandler);
