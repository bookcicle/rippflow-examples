use serde_json::{json, Value};

pub const DEFAULT_MODELS: &[&str] = &[
    "mock-alpha:meridian-fast-v1",
    "mock-beta:meridian-pro-v2",
    "mock-gamma:meridian-reasoner-v1",
];

pub const DEFAULT_DATASET_REL_PATH: &str = "eval/dataset-v1.json";
pub const DEFAULT_PROVIDER_MODE: &str = "deterministic_mock";
pub const BUDGET_ENFORCEMENT_SCOPE: &str = "application_level_host_broker";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCell {
    pub cell_id: String,
    pub shard_id: String,
    pub task_id: String,
    pub category: String,
    pub prompt: String,
    pub expected_json_keys: Vec<String>,
    pub expected_keywords: Vec<String>,
    pub provider: String,
    pub model: String,
}

pub fn parse_model_spec(spec: &str) -> Result<(String, String), String> {
    let trimmed = spec.trim();
    let Some((provider, model)) = trimmed.split_once(':') else {
        return Err(format!(
            "invalid model spec '{spec}'; expected '<provider>:<model>'"
        ));
    };
    let provider = provider.trim();
    let model = model.trim();
    if provider.is_empty() || model.is_empty() {
        return Err(format!(
            "invalid model spec '{spec}'; provider and model must be non-empty"
        ));
    }
    Ok((provider.to_string(), model.to_string()))
}

pub fn is_live_provider(provider: &str) -> bool {
    let p = provider.trim();
    !p.starts_with("mock-") && p != "async"
}

/// Fail-closed gate for paid/live LLM execution.
///
/// Mirrors `llm_providers::DeterministicLlmBroker::validate_live_provider_gate`:
/// live execution is rejected by default unless explicitly opted in WITH a positive
/// spending limit, and even then local `wasm-micro` sandboxes refuse non-loopback
/// external endpoints without an authorized cloud host broker.
pub fn validate_provider_mode_fail_closed(
    provider_mode: &str,
    models: &[(String, String)],
    fallback: Option<&(String, String)>,
    allow_live_llm: bool,
    max_spend_usd: Option<f64>,
) -> Result<(), (String, String)> {
    validate_provider_mode_with_broker(
        provider_mode,
        models,
        fallback,
        allow_live_llm,
        max_spend_usd,
        false,
    )
}

pub fn requests_live_provider(
    provider_mode: &str,
    models: &[(String, String)],
    fallback: Option<&(String, String)>,
) -> bool {
    let mode_requests_live = provider_mode != DEFAULT_PROVIDER_MODE;
    let model_requests_live = models.iter().any(|(p, _)| is_live_provider(p))
        || fallback.is_some_and(|(p, _)| is_live_provider(p));
    mode_requests_live || model_requests_live
}

pub fn validate_provider_mode_with_broker(
    provider_mode: &str,
    models: &[(String, String)],
    fallback: Option<&(String, String)>,
    allow_live_llm: bool,
    max_spend_usd: Option<f64>,
    broker_live_enabled: bool,
) -> Result<(), (String, String)> {
    if !requests_live_provider(provider_mode, models, fallback) {
        return Ok(());
    }

    if !allow_live_llm {
        return Err((
            "LIVE_LLM_DISABLED".to_string(),
            "Live LLM provider execution is fail-closed by default; set allowLiveLlm=true and maxSpendUsd > 0 to request live provider calls".to_string(),
        ));
    }

    let limit = max_spend_usd.unwrap_or(0.0);
    if !limit.is_finite() || limit <= 0.0 {
        return Err((
            "LIVE_LLM_BUDGET_REQUIRED".to_string(),
            "Live LLM provider execution requires an explicit positive spending limit (maxSpendUsd > 0)".to_string(),
        ));
    }

    if !broker_live_enabled {
        return Err((
            "LIVE_LLM_HOST_CAPABILITY_DENIED".to_string(),
            "Local wasm-micro sandbox restricts httpOutbound.allowedHosts to 127.0.0.1 and the host broker is not started in explicit --llm-mode live".to_string(),
        ));
    }

    Ok(())
}

pub fn canonical_cell_id(task_id: &str, provider: &str, model: &str) -> String {
    format!("{task_id}__{provider}__{model}")
}

/// Strips duplicate-delivery suffixes such as `__dup` or `__dup-2` so duplicate
/// deliveries map to the exact same canonical cell and idempotency key.
pub fn strip_duplicate_suffix(shard: &str) -> &str {
    if let Some((base, _)) = shard.split_once("__dup") {
        base
    } else if let Some((base, _)) = shard.split_once("::dup") {
        base
    } else {
        shard
    }
}

pub fn build_idempotency_key(
    run_id: &str,
    cell_id: &str,
    attempt: u32,
    rerun_suffix: Option<&str>,
    is_fallback: bool,
) -> String {
    let mut key = format!("{run_id}:{cell_id}");
    if let Some(rs) = rerun_suffix.map(str::trim).filter(|s| !s.is_empty()) {
        key.push(':');
        key.push_str(rs);
    }
    if is_fallback {
        key.push_str(":fallback");
    }
    if attempt > 1 {
        key.push_str(&format!(":attempt-{attempt}"));
    }
    key
}

pub fn build_matrix_document(
    run_id: &str,
    dataset: &Value,
    models: &[(String, String)],
    fallback_model: Option<&(String, String)>,
    provider_mode: &str,
) -> Result<Value, String> {
    let dataset_id = dataset
        .get("datasetId")
        .and_then(Value::as_str)
        .unwrap_or("meridian-eval-v1");
    let dataset_version = dataset
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("1.0.0");
    let tasks = dataset
        .get("tasks")
        .and_then(Value::as_array)
        .ok_or_else(|| "evaluation dataset missing 'tasks' array".to_string())?;
    if tasks.is_empty() {
        return Err("evaluation dataset contains zero tasks".to_string());
    }

    let mut cells = Vec::with_capacity(tasks.len() * models.len());
    for task in tasks {
        let task_id = task
            .get("taskId")
            .and_then(Value::as_str)
            .ok_or_else(|| "task missing 'taskId'".to_string())?;
        let category = task
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        for (provider, model) in models {
            cells.push(json!({
                "cellId": canonical_cell_id(task_id, provider, model),
                "taskId": task_id,
                "category": category,
                "provider": provider,
                "model": model,
            }));
        }
    }

    let model_strings: Vec<String> = models
        .iter()
        .map(|(p, m)| format!("{p}:{m}"))
        .collect();
    let fallback_str = fallback_model.map(|(p, m)| format!("{p}:{m}"));

    Ok(json!({
        "schemaVersion": 1,
        "runId": run_id,
        "datasetId": dataset_id,
        "datasetVersion": dataset_version,
        "providerExecutionMode": provider_mode,
        "budgetEnforcementScope": BUDGET_ENFORCEMENT_SCOPE,
        "models": model_strings,
        "fallbackModel": fallback_str,
        "taskCount": tasks.len(),
        "cellCount": cells.len(),
        "tasks": tasks,
        "cells": cells,
    }))
}

pub fn resolve_shard_cell(shard: &str, matrix: &Value) -> Result<ResolvedCell, String> {
    let base = strip_duplicate_suffix(shard.trim());
    let tasks = matrix
        .get("tasks")
        .and_then(Value::as_array)
        .ok_or_else(|| "matrix missing 'tasks' array".to_string())?;
    let cells = matrix
        .get("cells")
        .and_then(Value::as_array)
        .ok_or_else(|| "matrix missing 'cells' array".to_string())?;

    let matched_cell: Option<(String, String, String, String)> =
        // 1. Exact cellId match in matrix.cells
        if let Some(c) = cells
            .iter()
            .find(|c| c.get("cellId").and_then(Value::as_str) == Some(base))
        {
            Some((
                c["cellId"].as_str().unwrap_or(base).to_string(),
                c["taskId"].as_str().unwrap_or("").to_string(),
                c["provider"].as_str().unwrap_or("").to_string(),
                c["model"].as_str().unwrap_or("").to_string(),
            ))
        // 2. Explicit `<taskId>__<provider>__<model>` syntax (supports arbitrary models/selective reruns)
        } else if let Some((task_id, provider, model)) = parse_triple_shard(base) {
            Some((
                canonical_cell_id(&task_id, &provider, &model),
                task_id,
                provider,
                model,
            ))
        // 3. Provider-agnostic `<taskId>` shard matching the first cell for that task in matrix.cells
        } else if let Some(c) = cells
            .iter()
            .find(|c| c.get("taskId").and_then(Value::as_str) == Some(base))
        {
            Some((
                c["cellId"].as_str().unwrap_or(base).to_string(),
                c["taskId"].as_str().unwrap_or("").to_string(),
                c["provider"].as_str().unwrap_or("").to_string(),
                c["model"].as_str().unwrap_or("").to_string(),
            ))
        // 4. Indexed shard `cell-<n>` or `<n>` or `default`
        } else {
            let maybe_idx: Option<usize> = if base == "default" || base.is_empty() {
                Some(0)
            } else if let Some(rest) = base.strip_prefix("cell-") {
                rest.parse().ok()
            } else {
                base.parse().ok()
            };
            maybe_idx.and_then(|idx| cells.get(idx)).map(|c| {
                (
                    c["cellId"].as_str().unwrap_or(base).to_string(),
                    c["taskId"].as_str().unwrap_or("").to_string(),
                    c["provider"].as_str().unwrap_or("").to_string(),
                    c["model"].as_str().unwrap_or("").to_string(),
                )
            })
        };

    let (cell_id, task_id, provider, model) = matched_cell.ok_or_else(|| {
        format!(
            "unable to resolve shard '{shard}' (base '{base}') against evaluation matrix ({} cells)",
            cells.len()
        )
    })?;

    let task = tasks
        .iter()
        .find(|t| t.get("taskId").and_then(Value::as_str) == Some(task_id.as_str()))
        .ok_or_else(|| format!("task '{task_id}' referenced by shard '{shard}' not found in matrix"))?;

    let expected_json_keys = task
        .get("expectedJsonKeys")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    let expected_keywords = task
        .get("expectedKeywords")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    Ok(ResolvedCell {
        cell_id,
        shard_id: shard.to_string(),
        task_id,
        category: task
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string(),
        prompt: task
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        expected_json_keys,
        expected_keywords,
        provider,
        model,
    })
}

fn parse_triple_shard(s: &str) -> Option<(String, String, String)> {
    let mut parts = s.split("__");
    let task_id = parts.next()?.trim();
    let provider = parts.next()?.trim();
    let model = parts.next()?.trim();
    if parts.next().is_some() || task_id.is_empty() || provider.is_empty() || model.is_empty() {
        return None;
    }
    Some((task_id.to_string(), provider.to_string(), model.to_string()))
}

#[allow(clippy::too_many_arguments)]
pub fn build_completed_cell_artifact(
    cell: &ResolvedCell,
    run_id: &str,
    dataset_id: &str,
    attempt: u32,
    ownership_epoch: u64,
    logical_timestamp_ms: u64,
    idempotency_key: &str,
    fallback_used: bool,
    fallback_reason: Option<&str>,
    llm_resp: &Value,
) -> Value {
    let actual_provider = llm_resp
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or(&cell.provider);
    let actual_model = llm_resp
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(&cell.model);
    let mode = llm_resp
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_PROVIDER_MODE);
    let latency_ms = llm_resp
        .get("inferenceLatencyMs")
        .or_else(|| llm_resp.get("latencyMs"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let effective_cell_id = if cell.provider == "async" {
        canonical_cell_id(&cell.task_id, actual_provider, actual_model)
    } else {
        cell.cell_id.clone()
    };
    let usage = llm_resp.get("usage").cloned().unwrap_or_else(|| {
        json!({
            "promptTokens": 0,
            "completionTokens": 0,
            "totalTokens": 0,
            "costMicroUsd": 0
        })
    });

    json!({
        "cellId": effective_cell_id,
        "shardId": cell.shard_id,
        "runId": run_id,
        "datasetId": dataset_id,
        "taskId": cell.task_id,
        "category": cell.category,
        "requestedProvider": if cell.provider == "async" { actual_provider } else { &cell.provider },
        "requestedModel": if cell.provider == "async" { actual_model } else { &cell.model },
        "provider": actual_provider,
        "model": actual_model,
        "fallbackUsed": fallback_used,
        "fallbackReason": fallback_reason,
        "status": "completed",
        "providerExecutionMode": mode,
        "budgetEnforcementScope": BUDGET_ENFORCEMENT_SCOPE,
        "attempt": attempt,
        "ownershipEpoch": ownership_epoch,
        "logicalTimestampMs": logical_timestamp_ms,
        "idempotencyKey": idempotency_key,
        "idempotencyCacheHit": llm_resp.get("idempotencyCacheHit").and_then(Value::as_bool).unwrap_or(false),
        "responseId": llm_resp.get("responseId").cloned().unwrap_or(Value::Null),
        "latencyMs": latency_ms,
        "usage": usage,
        "expectedJsonKeys": cell.expected_json_keys,
        "expectedKeywords": cell.expected_keywords,
        "rawText": llm_resp.get("text").and_then(Value::as_str).unwrap_or(""),
        "structuredOutput": llm_resp.get("structuredOutput").cloned().unwrap_or(Value::Null),
        "errorCode": Value::Null,
        "errorMessage": Value::Null,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn build_non_completed_cell_artifact(
    cell: &ResolvedCell,
    run_id: &str,
    dataset_id: &str,
    attempt: u32,
    ownership_epoch: u64,
    logical_timestamp_ms: u64,
    idempotency_key: &str,
    fallback_used: bool,
    fallback_reason: Option<&str>,
    status: &str,
    error_code: &str,
    error_message: &str,
    unknown_billing_outcome: bool,
) -> Value {
    json!({
        "cellId": cell.cell_id,
        "shardId": cell.shard_id,
        "runId": run_id,
        "datasetId": dataset_id,
        "taskId": cell.task_id,
        "category": cell.category,
        "requestedProvider": cell.provider,
        "requestedModel": cell.model,
        "provider": cell.provider,
        "model": cell.model,
        "fallbackUsed": fallback_used,
        "fallbackReason": fallback_reason,
        "status": status,
        "providerExecutionMode": DEFAULT_PROVIDER_MODE,
        "budgetEnforcementScope": BUDGET_ENFORCEMENT_SCOPE,
        "attempt": attempt,
        "ownershipEpoch": ownership_epoch,
        "logicalTimestampMs": logical_timestamp_ms,
        "idempotencyKey": idempotency_key,
        "idempotencyCacheHit": false,
        "responseId": Value::Null,
        "latencyMs": 0,
        "usage": {
            "promptTokens": 0,
            "completionTokens": 0,
            "totalTokens": 0,
            "costMicroUsd": 0
        },
        "expectedJsonKeys": cell.expected_json_keys,
        "expectedKeywords": cell.expected_keywords,
        "rawText": "",
        "structuredOutput": Value::Null,
        "unknownBillingOutcome": unknown_billing_outcome,
        "errorCode": error_code,
        "errorMessage": error_message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_dataset() -> Value {
        json!({
            "datasetId": "meridian-eval-v1",
            "version": "1.0.0",
            "tasks": [
                {
                    "taskId": "EVAL-EXT-01",
                    "category": "structured_extraction",
                    "prompt": "Extract fields",
                    "expectedJsonKeys": ["instrumentModel", "tempK", "status"],
                    "expectedKeywords": ["MS-9000", "294.5", "NOMINAL"]
                },
                {
                    "taskId": "EVAL-MULTI-07",
                    "category": "multilingual",
                    "prompt": "Translate",
                    "expectedJsonKeys": ["de", "ja"],
                    "expectedKeywords": ["ISO-17025", "Kalibrierung"]
                }
            ]
        })
    }

    #[test]
    fn parses_model_specs_and_rejects_malformed() {
        assert_eq!(
            parse_model_spec("mock-alpha:meridian-fast-v1").unwrap(),
            ("mock-alpha".to_string(), "meridian-fast-v1".to_string())
        );
        assert!(parse_model_spec("invalid").is_err());
        assert!(parse_model_spec(":model").is_err());
        assert!(parse_model_spec("provider:").is_err());
    }

    #[test]
    fn live_provider_fails_closed_without_opt_in_and_budget() {
        let mock_models = vec![("mock-alpha".to_string(), "meridian-fast-v1".to_string())];
        assert!(
            validate_provider_mode_fail_closed("deterministic_mock", &mock_models, None, false, None)
                .is_ok()
        );

        let live_models = vec![("openai".to_string(), "gpt-4o-mini".to_string())];
        let err1 = validate_provider_mode_fail_closed(
            "deterministic_mock",
            &live_models,
            None,
            false,
            None,
        )
        .unwrap_err();
        assert_eq!(err1.0, "LIVE_LLM_DISABLED");

        let err2 = validate_provider_mode_fail_closed(
            "live_openai_compatible",
            &mock_models,
            None,
            true,
            Some(0.0),
        )
        .unwrap_err();
        assert_eq!(err2.0, "LIVE_LLM_BUDGET_REQUIRED");

        let err3 = validate_provider_mode_fail_closed(
            "live_openai_compatible",
            &live_models,
            None,
            true,
            Some(5.0),
        )
        .unwrap_err();
        assert_eq!(err3.0, "LIVE_LLM_HOST_CAPABILITY_DENIED");

        // When host broker explicitly enabled live mode + opt-in + positive budget -> admitted!
        assert!(validate_provider_mode_with_broker(
            "live",
            &live_models,
            None,
            true,
            Some(0.25),
            true,
        )
        .is_ok());
    }

    #[test]
    fn resolves_exact_indexed_and_duplicate_shards() {
        let models = vec![
            ("mock-alpha".to_string(), "meridian-fast-v1".to_string()),
            ("mock-beta".to_string(), "meridian-pro-v2".to_string()),
        ];
        let matrix =
            build_matrix_document("run-1", &sample_dataset(), &models, None, DEFAULT_PROVIDER_MODE)
                .unwrap();

        let c1 = resolve_shard_cell("EVAL-EXT-01__mock-beta__meridian-pro-v2", &matrix).unwrap();
        assert_eq!(c1.cell_id, "EVAL-EXT-01__mock-beta__meridian-pro-v2");
        assert_eq!(c1.category, "structured_extraction");
        assert_eq!(c1.provider, "mock-beta");

        let dup =
            resolve_shard_cell("EVAL-EXT-01__mock-beta__meridian-pro-v2__dup", &matrix).unwrap();
        assert_eq!(dup.cell_id, "EVAL-EXT-01__mock-beta__meridian-pro-v2");
        assert_eq!(dup.shard_id, "EVAL-EXT-01__mock-beta__meridian-pro-v2__dup");

        let idx = resolve_shard_cell("cell-2", &matrix).unwrap();
        assert_eq!(idx.task_id, "EVAL-MULTI-07");
        assert_eq!(idx.provider, "mock-alpha");
    }

    #[test]
    fn builds_stable_and_distinct_idempotency_keys() {
        assert_eq!(
            build_idempotency_key("r1", "EVAL-EXT-01__mock-alpha__meridian-fast-v1", 1, None, false),
            "r1:EVAL-EXT-01__mock-alpha__meridian-fast-v1"
        );
        assert_eq!(
            build_idempotency_key("r1", "EVAL-EXT-01__mock-alpha__meridian-fast-v1", 2, None, false),
            "r1:EVAL-EXT-01__mock-alpha__meridian-fast-v1:attempt-2"
        );
        assert_eq!(
            build_idempotency_key("r1", "EVAL-EXT-01__mock-beta__meridian-pro-v2", 1, None, true),
            "r1:EVAL-EXT-01__mock-beta__meridian-pro-v2:fallback"
        );
        assert_eq!(
            build_idempotency_key(
                "r1",
                "EVAL-EXT-01__mock-beta__meridian-pro-v2",
                1,
                Some("rerun-1"),
                false
            ),
            "r1:EVAL-EXT-01__mock-beta__meridian-pro-v2:rerun-1"
        );
    }
}
