//! Connectivity-Gated Cloud Diagnostics & Post-Service Verification WASM Guest (`diag.cloud`).
//!
//! Security & Edge Safety Invariants:
//! - Runs strictly inside `wasm-micro` (32 MiB memory, 50M fuel, <= 4 HTTP calls per invocation,
//!   <= 3,000 ms HTTP timeout, 0 filesystem preopens, 0 env vars).
//! - Outbound HTTP is permitted ONLY to `127.0.0.1` (`rf-broker`) via `host::http_invoke`.
//! - ZERO autonomous physical equipment actuation: every output, service history entry, and
//!   persisted artifact explicitly asserts `"autonomousActuationAttempted": false`.
//! - Local deterministic faults (`!requiresCloudLlm`) consume ZERO cloud LLM calls and ZERO budget.
//! - Offline or degraded connectivity gracefully falls back to the safe offline interim checklist
//!   with `"deferredSyncQueued": true` unless `strictCloudRequired: true` is explicitly set.

use serde_json::{json, Value};
use std::collections::BTreeMap;
#[cfg(target_arch = "wasm32")]
use wasm_guest_common::{extract_config_str, extract_config_val};

pub const SAFETY_NOTICE: &str =
    "ADVISORY ONLY: Zero autonomous physical equipment actuation. Technician acknowledgement and post-service telemetry verification govern resolution.";

pub const POST_SERVICE_MAX_TEMP_K: f64 = 298.0;
pub const POST_SERVICE_MIN_TEMP_K: f64 = 3.8;
pub const POST_SERVICE_MAX_PRESSURE_PA: f64 = 0.05;
pub const POST_SERVICE_MAX_CAL_OFFSET_NM: f64 = 0.4;
pub const POST_SERVICE_MIN_COMPONENT_HEALTH: f64 = 0.85;

#[derive(Debug, Clone, PartialEq)]
pub struct PostServiceValidation {
    pub passed: bool,
    pub violations: Vec<Value>,
}

/// Deterministically validates post-service instrument telemetry inside the WASM guest.
pub fn validate_post_service_telemetry(telemetry_resp: &Value) -> PostServiceValidation {
    let mut violations = Vec::new();
    let telemetry = telemetry_resp
        .get("telemetry")
        .unwrap_or(telemetry_resp);

    if let Some(fc) = telemetry_resp
        .get("faultCode")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        violations.push(json!({
            "metric": "faultCode",
            "code": "FAULT_CODE_STILL_ACTIVE",
            "observed": fc,
            "expected": Value::Null
        }));
    }

    if let Some(cal_status) = telemetry_resp
        .get("calibrationStatus")
        .and_then(Value::as_str)
    {
        if cal_status != "valid" {
            violations.push(json!({
                "metric": "calibrationStatus",
                "code": "CALIBRATION_STATUS_INVALID",
                "observed": cal_status,
                "expected": "valid"
            }));
        }
    }

    if let Some(temp_k) = telemetry.get("temperatureK").and_then(Value::as_f64) {
        if temp_k > POST_SERVICE_MAX_TEMP_K {
            violations.push(json!({
                "metric": "temperatureK",
                "code": "POST_SERVICE_TEMP_HIGH",
                "observed": temp_k,
                "limit": POST_SERVICE_MAX_TEMP_K
            }));
        } else if temp_k < POST_SERVICE_MIN_TEMP_K {
            violations.push(json!({
                "metric": "temperatureK",
                "code": "POST_SERVICE_TEMP_LOW",
                "observed": temp_k,
                "limit": POST_SERVICE_MIN_TEMP_K
            }));
        }
    } else {
        violations.push(json!({
            "metric": "temperatureK",
            "code": "POST_SERVICE_TEMP_MISSING"
        }));
    }

    if let Some(pressure_pa) = telemetry.get("pressurePa").and_then(Value::as_f64) {
        if pressure_pa > POST_SERVICE_MAX_PRESSURE_PA {
            violations.push(json!({
                "metric": "pressurePa",
                "code": "POST_SERVICE_PRESSURE_HIGH",
                "observed": pressure_pa,
                "limit": POST_SERVICE_MAX_PRESSURE_PA
            }));
        }
    } else {
        violations.push(json!({
            "metric": "pressurePa",
            "code": "POST_SERVICE_PRESSURE_MISSING"
        }));
    }

    if let Some(offset_nm) = telemetry.get("calibrationOffsetNm").and_then(Value::as_f64) {
        if offset_nm > POST_SERVICE_MAX_CAL_OFFSET_NM {
            violations.push(json!({
                "metric": "calibrationOffsetNm",
                "code": "POST_SERVICE_CAL_OFFSET_HIGH",
                "observed": offset_nm,
                "limit": POST_SERVICE_MAX_CAL_OFFSET_NM
            }));
        }
    } else {
        violations.push(json!({
            "metric": "calibrationOffsetNm",
            "code": "POST_SERVICE_CAL_OFFSET_MISSING"
        }));
    }

    if let Some(health_map) = telemetry.get("componentHealth").and_then(Value::as_object) {
        let sorted: BTreeMap<&String, &Value> = health_map.iter().collect();
        for (comp, raw_score) in sorted {
            if let Some(score) = raw_score.as_f64() {
                if score < POST_SERVICE_MIN_COMPONENT_HEALTH {
                    violations.push(json!({
                        "metric": format!("componentHealth.{comp}"),
                        "code": "POST_SERVICE_COMPONENT_HEALTH_LOW",
                        "component": comp,
                        "observed": score,
                        "limit": POST_SERVICE_MIN_COMPONENT_HEALTH
                    }));
                }
            }
        }
    } else {
        violations.push(json!({
            "metric": "componentHealth",
            "code": "POST_SERVICE_COMPONENT_HEALTH_MISSING"
        }));
    }

    PostServiceValidation {
        passed: violations.is_empty(),
        violations,
    }
}

pub fn build_degraded_cloud_payload(
    upstream: &Value,
    mode: &str,
    deferred_sync_queued: bool,
    deferred_reason: Option<&str>,
    http_calls_made: u32,
) -> Value {
    let mut out = upstream.clone();
    if !out.is_object() {
        out = json!({});
    }
    let local_steps = out
        .get("localProcedure")
        .and_then(|p| p.get("steps"))
        .cloned()
        .or_else(|| out.get("recommendedProcedure").cloned())
        .unwrap_or_else(|| json!([]));

    out["completedStage"] = json!("cloud-assisted-analysis");
    out["cloudAnalysisUsed"] = json!(false);
    out["deferredSyncQueued"] = json!(deferred_sync_queued);
    out["deferredReason"] = match deferred_reason {
        Some(r) => json!(r),
        None => Value::Null,
    };
    out["mode"] = json!(mode);
    out["recommendedProcedure"] = local_steps;
    out["cloudDiagnosis"] = Value::Null;
    out["llmUsage"] = Value::Null;
    out["autonomousActuationAttempted"] = json!(false);
    out["advisoryOnly"] = json!(true);
    out["cloudStageHttpCallsMade"] = json!(http_calls_made);
    out["safetyNotice"] = json!(SAFETY_NOTICE);
    out
}

pub fn build_completed_cloud_payload(
    upstream: &Value,
    llm_resp: &Value,
    http_calls_made: u32,
) -> Result<Value, String> {
    let structured = llm_resp
        .get("structuredOutput")
        .cloned()
        .unwrap_or_else(|| json!({}));

    // Enforce zero autonomous physical actuation invariant against LLM output.
    if structured
        .get("autonomousActuationPermitted")
        .and_then(Value::as_bool)
        == Some(true)
    {
        return Err(
            "SAFETY_INVARIANT_VIOLATION: cloud LLM output attempted autonomous physical actuation"
                .to_string(),
        );
    }

    let mut out = upstream.clone();
    if !out.is_object() {
        out = json!({});
    }
    let recommended = structured
        .get("recommendedProcedure")
        .cloned()
        .or_else(|| out.get("localProcedure").and_then(|p| p.get("steps")).cloned())
        .unwrap_or_else(|| json!([]));

    out["completedStage"] = json!("cloud-assisted-analysis");
    out["cloudAnalysisUsed"] = json!(true);
    out["deferredSyncQueued"] = json!(false);
    out["deferredReason"] = Value::Null;
    out["mode"] = json!("cloud_assisted_completed");
    out["recommendedProcedure"] = recommended;
    out["cloudDiagnosis"] = structured;
    out["llmUsage"] = llm_resp.get("usage").cloned().unwrap_or(Value::Null);
    out["llmProvider"] = llm_resp.get("provider").cloned().unwrap_or(Value::Null);
    out["llmModel"] = llm_resp.get("model").cloned().unwrap_or(Value::Null);
    out["llmProviderMode"] = llm_resp.get("mode").cloned().unwrap_or(Value::Null);
    out["llmResponseId"] = llm_resp.get("responseId").cloned().unwrap_or(Value::Null);
    out["llmIdempotencyCacheHit"] = llm_resp
        .get("idempotencyCacheHit")
        .cloned()
        .unwrap_or(json!(false));
    out["autonomousActuationAttempted"] = json!(false);
    out["advisoryOnly"] = json!(true);
    out["cloudStageHttpCallsMade"] = json!(http_calls_made);
    out["safetyNotice"] = json!(SAFETY_NOTICE);
    Ok(out)
}

pub fn build_service_record(
    upstream: &Value,
    device_id: &str,
    run_id: &str,
    technician_ack: &Value,
    post_telemetry_resp: &Value,
    validation: &PostServiceValidation,
    logical_timestamp_ms: u64,
) -> Value {
    let technician_decision = technician_ack
        .get("decision")
        .and_then(Value::as_str)
        .unwrap_or("acknowledged");
    let technician_rejected = matches!(technician_decision, "rejected" | "aborted" | "denied");

    let (final_status, escalated) = if technician_rejected {
        ("escalated_technician_rejected", true)
    } else if validation.passed {
        ("resolved", false)
    } else {
        ("escalated_unresolved", true)
    };

    let resolution_route = upstream
        .get("resolutionRoute")
        .and_then(Value::as_str)
        .unwrap_or("local_deterministic");
    let cloud_used = upstream
        .get("cloudAnalysisUsed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let deferred_sync = upstream
        .get("deferredSyncQueued")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    json!({
        "schemaVersion": 1,
        "recordId": format!("{run_id}:{device_id}"),
        "runId": run_id,
        "deviceId": device_id,
        "faultCode": upstream.get("faultCode").cloned().unwrap_or(Value::Null),
        "faultDescription": upstream.get("faultDescription").cloned().unwrap_or(Value::Null),
        "severity": upstream.get("severity").cloned().unwrap_or(json!("medium")),
        "resolutionRoute": resolution_route,
        "requiresCloudLlm": upstream.get("requiresCloudLlm").cloned().unwrap_or(json!(false)),
        "mode": upstream.get("mode").cloned().unwrap_or(json!("offline_resolved")),
        "cloudAnalysisUsed": cloud_used,
        "deferredSyncQueued": deferred_sync,
        "deferredReason": upstream.get("deferredReason").cloned().unwrap_or(Value::Null),
        "thresholdBreaches": upstream.get("thresholdBreaches").cloned().unwrap_or_else(|| json!([])),
        "recommendedProcedure": upstream.get("recommendedProcedure").cloned().unwrap_or_else(|| json!([])),
        "cloudDiagnosis": upstream.get("cloudDiagnosis").cloned().unwrap_or(Value::Null),
        "llmUsage": upstream.get("llmUsage").cloned().unwrap_or(Value::Null),
        "llmProviderMode": upstream.get("llmProviderMode").cloned().unwrap_or(Value::Null),
        "technicianAck": technician_ack,
        "postServiceValidation": {
            "passed": validation.passed,
            "violations": validation.violations,
            "calibrationStatus": post_telemetry_resp.get("calibrationStatus").cloned().unwrap_or(Value::Null),
            "faultCode": post_telemetry_resp.get("faultCode").cloned().unwrap_or(Value::Null),
            "telemetry": post_telemetry_resp.get("telemetry").cloned().unwrap_or_else(|| json!({}))
        },
        "finalStatus": final_status,
        "escalated": escalated,
        "autonomousActuationAttempted": false,
        "advisoryOnly": true,
        "logicalTimestampMs": logical_timestamp_ms,
        "safetyNotice": SAFETY_NOTICE
    })
}

pub fn is_safe_query_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 160
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

#[cfg(target_arch = "wasm32")]
mod wasm_entry {
    use super::*;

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

    fn err_invalid(code: &str, msg: impl Into<String>) -> HandlerError {
        HandlerError {
            kind: ErrorKind::InvalidInput,
            code: code.to_string(),
            message: msg.into(),
            retry_after_ms: None,
            details_json: None,
        }
    }

    fn err_retryable(code: &str, msg: impl Into<String>, retry_after_ms: Option<u64>) -> HandlerError {
        HandlerError {
            kind: ErrorKind::Retryable,
            code: code.to_string(),
            message: msg.into(),
            retry_after_ms,
            details_json: None,
        }
    }

    fn err_permanent(code: &str, msg: impl Into<String>) -> HandlerError {
        HandlerError {
            kind: ErrorKind::Permanent,
            code: code.to_string(),
            message: msg.into(),
            retry_after_ms: None,
            details_json: None,
        }
    }

    fn http_get_json(url: &str, idempotency_key: Option<String>) -> Result<(u16, Value), HandlerError> {
        let resp: HttpResponse = host::http_invoke(&HttpRequest {
            method: "GET".to_string(),
            url: url.to_string(),
            headers: vec![HttpHeader {
                name: "Accept".to_string(),
                value: "application/json".to_string(),
            }],
            body: Vec::new(),
            timeout_ms: Some(2500),
            idempotency_key,
            sign_rippflow_auth: false,
        })?;
        let val = serde_json::from_slice::<Value>(&resp.body).unwrap_or_else(|_| {
            json!({"raw": String::from_utf8_lossy(&resp.body).to_string()})
        });
        Ok((resp.status, val))
    }

    fn http_post_json(
        url: &str,
        body: &Value,
        idempotency_key: Option<String>,
    ) -> Result<(u16, Value), HandlerError> {
        let bytes = serde_json::to_vec(body)
            .map_err(|e| err_invalid("SERIALIZE_ERROR", format!("serialize HTTP body: {e}")))?;
        let resp: HttpResponse = host::http_invoke(&HttpRequest {
            method: "POST".to_string(),
            url: url.to_string(),
            headers: vec![
                HttpHeader {
                    name: "Content-Type".to_string(),
                    value: "application/json".to_string(),
                },
                HttpHeader {
                    name: "Accept".to_string(),
                    value: "application/json".to_string(),
                },
            ],
            body: bytes,
            timeout_ms: Some(2900),
            idempotency_key,
            sign_rippflow_auth: false,
        })?;
        let val = serde_json::from_slice::<Value>(&resp.body).unwrap_or_else(|_| {
            json!({"raw": String::from_utf8_lossy(&resp.body).to_string()})
        });
        Ok((resp.status, val))
    }

    fn handle_prepare_cloud_diagnosis(
        ctx: &InvocationContext,
        payload: &Value,
        options: &Value,
    ) -> Result<HandlerOutcome, HandlerError> {
        let device_id = extract_config_str(payload, options, "deviceId")
            .filter(|s| is_safe_query_token(s))
            .ok_or_else(|| err_invalid("MISSING_DEVICE_ID", "valid 'deviceId' is required"))?;
        let run_id = extract_config_str(payload, options, "runId")
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&ctx.metadata.execution_id);
        let fault_code = extract_config_str(payload, options, "faultCode").unwrap_or("UNKNOWN");
        let requires_cloud_llm = extract_config_val(payload, options, "requiresCloudLlm")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let online = extract_config_val(payload, options, "online")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let strict_cloud_required = extract_config_val(payload, options, "strictCloudRequired")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let degrade_immediately_on_outage =
            extract_config_val(payload, options, "degradeImmediatelyOnOutage")
                .and_then(Value::as_bool)
                .unwrap_or(false);

        if !requires_cloud_llm {
            let out = build_degraded_cloud_payload(payload, "offline_resolved", false, None, 0);
            return Ok(HandlerOutcome {
                outcome: "degraded_offline".to_string(),
                output_pointer: None,
                payload_json: Some(out.to_string()),
                context_mutations_json: None,
                async_continuation: None,
            });
        }

        if !online {
            if strict_cloud_required {
                return Err(err_retryable(
                    "OFFLINE_CLOUD_REQUIRED",
                    format!("device '{device_id}' is offline and strictCloudRequired=true"),
                    Some(150),
                ));
            }
            let out = build_degraded_cloud_payload(
                payload,
                "degraded_offline_interim",
                true,
                Some("network_offline_before_cloud_analysis"),
                0,
            );
            return Ok(HandlerOutcome {
                outcome: "degraded_offline".to_string(),
                output_pointer: None,
                payload_json: Some(out.to_string()),
                context_mutations_json: None,
                async_continuation: None,
            });
        }

        let broker_url = extract_config_str(payload, options, "brokerUrl")
            .map(|s| s.trim_end_matches('/'))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                err_invalid(
                    "MISSING_BROKER_URL",
                    "prepare-cloud-diagnosis requires 'brokerUrl' in payload",
                )
            })?;

        let telemetry_url = format!("{broker_url}/v1/devices/telemetry?deviceId={device_id}");
        match http_get_json(&telemetry_url, None) {
            Ok((200, tele_resp)) => {
                let broker_online = tele_resp
                    .get("online")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if !broker_online {
                    if strict_cloud_required {
                        return Err(err_retryable(
                            "BROKER_DEVICE_OFFLINE",
                            format!("instrument simulator reports '{device_id}' offline"),
                            Some(150),
                        ));
                    }
                    let out = build_degraded_cloud_payload(
                        payload,
                        "degraded_offline_interim",
                        true,
                        Some("broker_reported_offline"),
                        1,
                    );
                    return Ok(HandlerOutcome {
                        outcome: "degraded_offline".to_string(),
                        output_pointer: None,
                        payload_json: Some(out.to_string()),
                        context_mutations_json: None,
                        async_continuation: None,
                    });
                }
            }
            Ok((status, body)) if status == 503 || status == 504 => {
                if strict_cloud_required
                    || (ctx.metadata.attempt <= 1 && !degrade_immediately_on_outage)
                {
                    return Err(err_retryable(
                        "TELEMETRY_UNAVAILABLE",
                        format!("telemetry connectivity check returned HTTP {status}: {body}"),
                        Some(100),
                    ));
                }
                let out = build_degraded_cloud_payload(
                    payload,
                    "degraded_offline_interim",
                    true,
                    Some("telemetry_outage_degraded"),
                    1,
                );
                return Ok(HandlerOutcome {
                    outcome: "degraded_offline".to_string(),
                    output_pointer: None,
                    payload_json: Some(out.to_string()),
                    context_mutations_json: None,
                    async_continuation: None,
                });
            }
            Ok((status, body)) => {
                return Err(err_permanent(
                    "TELEMETRY_ERROR",
                    format!("telemetry check failed with HTTP {status}: {body}"),
                ));
            }
            Err(http_err) => {
                if strict_cloud_required
                    || (ctx.metadata.attempt <= 1 && !degrade_immediately_on_outage)
                {
                    return Err(err_retryable(
                        "CONNECTIVITY_CHECK_FAILED",
                        format!("broker unreachable during connectivity check: {}", http_err.message),
                        Some(100),
                    ));
                }
                let out = build_degraded_cloud_payload(
                    payload,
                    "degraded_offline_interim",
                    true,
                    Some("broker_unreachable_degraded"),
                    1,
                );
                return Ok(HandlerOutcome {
                    outcome: "degraded_offline".to_string(),
                    output_pointer: None,
                    payload_json: Some(out.to_string()),
                    context_mutations_json: None,
                    async_continuation: None,
                });
            }
        }

        let severity = payload
            .get("severity")
            .and_then(Value::as_str)
            .unwrap_or("high");
        let breaches = payload
            .get("thresholdBreaches")
            .cloned()
            .unwrap_or_else(|| json!([]));
        let job_key = format!("{run_id}:{device_id}:diag");
        let mut llm_job = json!({
            "jobKey": job_key,
            "role": "primary",
            "taskDomain": "equipment_diagnose",
            "prompt": format!(
                "Analyze Meridian Scientific instrument fault {fault_code} on {device_id} (severity={severity}). Provide advisory-only technician service steps with zero autonomous physical actuation."
            ),
            "iteration": ctx.metadata.attempt.max(1),
            "correlationId": run_id,
            "maxOutputTokens": 300,
            "context": {
                "deviceId": device_id,
                "faultCode": fault_code,
                "severity": severity,
                "thresholdBreaches": breaches
            }
        });
        if let Some(mf) = extract_config_val(payload, options, "mockFaultByPhase")
            .and_then(Value::as_object)
            .and_then(|m| m.get("llm-diagnose"))
            .or_else(|| extract_config_val(payload, options, "mockFault"))
        {
            if !mf.is_null() {
                llm_job["mockFault"] = mf.clone();
            }
        }

        let mut out = payload.clone();
        if !out.is_object() {
            out = json!({});
        }
        out["llmJobRequest"] = llm_job;
        out["cloudStageHttpCallsMade"] = json!(1);

        Ok(HandlerOutcome {
            outcome: "needs_llm".to_string(),
            output_pointer: None,
            payload_json: Some(out.to_string()),
            context_mutations_json: None,
            async_continuation: None,
        })
    }

    fn handle_validate_cloud_diagnosis(
        _ctx: &InvocationContext,
        payload: &Value,
        _options: &Value,
    ) -> Result<HandlerOutcome, HandlerError> {
        let llm_result = payload
            .get("llmResult")
            .filter(|v| v.is_object())
            .ok_or_else(|| {
                err_permanent(
                    "INVALID_LLM_RESULT",
                    "validate-cloud-diagnosis missing object 'llmResult' from async callback",
                )
            })?;
        if llm_result
            .get("malformedOutput")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Err(err_permanent(
                "MALFORMED_LLM_OUTPUT",
                "external LLM worker flagged malformed equipment_diagnose output",
            ));
        }
        let mut out = build_completed_cloud_payload(payload, llm_result, 1)
            .map_err(|e| err_permanent("SAFETY_INVARIANT_VIOLATION", e))?;
        out["llmTransport"] = json!("async_tool:llm_inference");
        out["llmInferenceLatencyMs"] = llm_result
            .get("inferenceLatencyMs")
            .cloned()
            .unwrap_or(json!(0));
        out["llmAttemptsUsed"] = llm_result.get("attemptsUsed").cloned().unwrap_or(json!(1));

        Ok(HandlerOutcome {
            outcome: "completed".to_string(),
            output_pointer: None,
            payload_json: Some(out.to_string()),
            context_mutations_json: None,
            async_continuation: None,
        })
    }

    fn handle_cloud_assisted_analysis(
        ctx: &InvocationContext,
        payload: &Value,
        options: &Value,
    ) -> Result<HandlerOutcome, HandlerError> {
        let device_id = extract_config_str(payload, options, "deviceId")
            .filter(|s| is_safe_query_token(s))
            .ok_or_else(|| err_invalid("MISSING_DEVICE_ID", "valid 'deviceId' is required"))?;
        let run_id = extract_config_str(payload, options, "runId")
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&ctx.metadata.execution_id);
        let fault_code = extract_config_str(payload, options, "faultCode").unwrap_or("UNKNOWN");
        let requires_cloud_llm = extract_config_val(payload, options, "requiresCloudLlm")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let online = extract_config_val(payload, options, "online")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let strict_cloud_required = extract_config_val(payload, options, "strictCloudRequired")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let degrade_immediately_on_outage =
            extract_config_val(payload, options, "degradeImmediatelyOnOutage")
                .and_then(Value::as_bool)
                .unwrap_or(false);

        // Path 1: Local deterministic fault -> ZERO LLM calls, ZERO network calls!
        if !requires_cloud_llm {
            let out = build_degraded_cloud_payload(payload, "offline_resolved", false, None, 0);
            let _ = host::emit_log(
                LogLevel::Info,
                &format!(
                    "skipping cloud LLM for local deterministic fault {fault_code} on {device_id} (0 LLM spend)"
                ),
                Some(
                    &json!({
                        "deviceId": device_id,
                        "faultCode": fault_code,
                        "cloudAnalysisUsed": false,
                        "mode": "offline_resolved"
                    })
                    .to_string(),
                ),
            );
            return Ok(HandlerOutcome {
                outcome: "completed".to_string(),
                output_pointer: None,
                payload_json: Some(out.to_string()),
                context_mutations_json: None,
                async_continuation: None,
            });
        }

        // Path 2: Connectivity explicitly offline before cloud call.
        if !online {
            if strict_cloud_required {
                return Err(err_retryable(
                    "OFFLINE_CLOUD_REQUIRED",
                    format!("device '{device_id}' is offline and strictCloudRequired=true"),
                    Some(150),
                ));
            }
            let out = build_degraded_cloud_payload(
                payload,
                "degraded_offline_interim",
                true,
                Some("network_offline_before_cloud_analysis"),
                0,
            );
            let _ = host::emit_log(
                LogLevel::Warn,
                &format!(
                    "device {device_id} offline before cloud LLM analysis; degraded safely to offline interim checklist (deferredSyncQueued=true)"
                ),
                Some(
                    &json!({
                        "deviceId": device_id,
                        "faultCode": fault_code,
                        "deferredSyncQueued": true,
                        "cloudAnalysisUsed": false
                    })
                    .to_string(),
                ),
            );
            return Ok(HandlerOutcome {
                outcome: "completed".to_string(),
                output_pointer: None,
                payload_json: Some(out.to_string()),
                context_mutations_json: None,
                async_continuation: None,
            });
        }

        let broker_url = extract_config_str(payload, options, "brokerUrl")
            .map(|s| s.trim_end_matches('/'))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                err_invalid(
                    "MISSING_BROKER_URL",
                    "cloud-assisted analysis requires 'brokerUrl' in payload",
                )
            })?;

        // Call 1 (HTTP): Verify live device connectivity with Meridian instrument simulator.
        let telemetry_url = format!("{broker_url}/v1/devices/telemetry?deviceId={device_id}");
        let mut http_calls_made = 1u32;
        match http_get_json(&telemetry_url, None) {
            Ok((200, tele_resp)) => {
                let broker_online = tele_resp
                    .get("online")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if !broker_online {
                    if strict_cloud_required {
                        return Err(err_retryable(
                            "BROKER_DEVICE_OFFLINE",
                            format!("instrument simulator reports '{device_id}' offline"),
                            Some(150),
                        ));
                    }
                    let out = build_degraded_cloud_payload(
                        payload,
                        "degraded_offline_interim",
                        true,
                        Some("broker_reported_offline"),
                        http_calls_made,
                    );
                    let _ = host::emit_log(
                        LogLevel::Warn,
                        &format!("broker reported {device_id} offline; queuing deferred sync"),
                        None,
                    );
                    return Ok(HandlerOutcome {
                        outcome: "completed".to_string(),
                        output_pointer: None,
                        payload_json: Some(out.to_string()),
                        context_mutations_json: None,
                        async_continuation: None,
                    });
                }
            }
            Ok((status, body)) if status == 503 || status == 504 => {
                if strict_cloud_required || (ctx.metadata.attempt <= 1 && !degrade_immediately_on_outage) {
                    return Err(err_retryable(
                        "TELEMETRY_UNAVAILABLE",
                        format!("telemetry connectivity check returned HTTP {status}: {body}"),
                        Some(100),
                    ));
                }
                let out = build_degraded_cloud_payload(
                    payload,
                    "degraded_offline_interim",
                    true,
                    Some("telemetry_outage_degraded"),
                    http_calls_made,
                );
                return Ok(HandlerOutcome {
                    outcome: "completed".to_string(),
                    output_pointer: None,
                    payload_json: Some(out.to_string()),
                    context_mutations_json: None,
                    async_continuation: None,
                });
            }
            Ok((status, body)) => {
                return Err(err_permanent(
                    "TELEMETRY_ERROR",
                    format!("telemetry check failed with HTTP {status}: {body}"),
                ));
            }
            Err(http_err) => {
                if strict_cloud_required || (ctx.metadata.attempt <= 1 && !degrade_immediately_on_outage) {
                    return Err(err_retryable(
                        "CONNECTIVITY_CHECK_FAILED",
                        format!("broker unreachable during connectivity check: {}", http_err.message),
                        Some(100),
                    ));
                }
                let out = build_degraded_cloud_payload(
                    payload,
                    "degraded_offline_interim",
                    true,
                    Some("broker_unreachable_degraded"),
                    http_calls_made,
                );
                return Ok(HandlerOutcome {
                    outcome: "completed".to_string(),
                    output_pointer: None,
                    payload_json: Some(out.to_string()),
                    context_mutations_json: None,
                    async_continuation: None,
                });
            }
        }

        // Call 2 (HTTP): Budget-controlled Cloud LLM diagnostic invocation via broker.
        // Scope retries / resumed ownership epochs cleanly so released 503/429 budget
        // reservations do not collide with subsequent retry attempts in the broker ledger.
        let llm_url = format!("{broker_url}/v1/llm/invoke");
        let idem_key = if ctx.metadata.attempt <= 1 && ctx.metadata.ownership_epoch <= 1 {
            format!("{run_id}:{device_id}:diag")
        } else {
            format!(
                "{run_id}:{device_id}:diag:e{}:a{}",
                ctx.metadata.ownership_epoch, ctx.metadata.attempt
            )
        };
        let severity = payload
            .get("severity")
            .and_then(Value::as_str)
            .unwrap_or("high");
        let breaches = payload
            .get("thresholdBreaches")
            .cloned()
            .unwrap_or_else(|| json!([]));
        let llm_provider = extract_config_str(payload, options, "provider").unwrap_or("mock-beta");
        let llm_model = extract_config_str(payload, options, "model").unwrap_or("meridian-pro-v2");
        let llm_req = json!({
            "provider": llm_provider,
            "model": llm_model,
            "taskDomain": "equipment_diagnose",
            "prompt": format!(
                "Analyze Meridian Scientific instrument fault {fault_code} on {device_id} (severity={severity}). Provide advisory-only technician service steps with zero autonomous physical actuation."
            ),
            "iteration": ctx.metadata.attempt.max(1),
            "idempotencyKey": idem_key,
            "correlationId": run_id,
            "maxOutputTokens": 300,
            "context": {
                "deviceId": device_id,
                "faultCode": fault_code,
                "severity": severity,
                "thresholdBreaches": breaches
            }
        });
        http_calls_made += 1;

        match http_post_json(&llm_url, &llm_req, Some(idem_key)) {
            Ok((200, llm_resp)) => {
                let out = build_completed_cloud_payload(payload, &llm_resp, http_calls_made)
                    .map_err(|e| err_permanent("SAFETY_INVARIANT_VIOLATION", e))?;
                let _ = host::emit_log(
                    LogLevel::Info,
                    &format!(
                        "cloud LLM diagnosis completed for {device_id} ({fault_code}); autonomousActuationAttempted=false"
                    ),
                    Some(
                        &json!({
                            "deviceId": device_id,
                            "faultCode": fault_code,
                            "cloudAnalysisUsed": true,
                            "attempt": ctx.metadata.attempt,
                            "costMicroUsd": out["llmUsage"]["costMicroUsd"]
                        })
                        .to_string(),
                    ),
                );
                Ok(HandlerOutcome {
                    outcome: "completed".to_string(),
                    output_pointer: None,
                    payload_json: Some(out.to_string()),
                    context_mutations_json: None,
                    async_continuation: None,
                })
            }
            Ok((status, body)) if matches!(status, 429 | 503 | 504) => {
                let retry_ms = body
                    .get("retryAfterMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(100);
                // When strictCloudRequired=true OR on attempt 1 (unless immediate degradation requested),
                // return Retryable so Rippflow retries transient 503/429/504 outages cleanly.
                if strict_cloud_required
                    || (ctx.metadata.attempt <= 1 && !degrade_immediately_on_outage)
                {
                    let _ = host::emit_log(
                        LogLevel::Warn,
                        &format!(
                            "cloud LLM returned HTTP {status} on attempt {} for {device_id}; requesting retry",
                            ctx.metadata.attempt
                        ),
                        None,
                    );
                    return Err(err_retryable(
                        &format!("CLOUD_LLM_HTTP_{status}"),
                        format!("cloud LLM provider temporary outage HTTP {status}: {body}"),
                        Some(retry_ms),
                    ));
                }
                // After retry exhaustion on non-strict run, degrade safely to offline interim checklist.
                let out = build_degraded_cloud_payload(
                    payload,
                    "degraded_offline_interim",
                    true,
                    Some(&format!("cloud_http_{status}_degraded_after_retry")),
                    http_calls_made,
                );
                let _ = host::emit_log(
                    LogLevel::Warn,
                    &format!(
                        "cloud LLM outage HTTP {status} persisted on attempt {}; degraded safely to offline interim procedure",
                        ctx.metadata.attempt
                    ),
                    Some(
                        &json!({
                            "deviceId": device_id,
                            "faultCode": fault_code,
                            "deferredSyncQueued": true,
                            "httpStatus": status
                        })
                        .to_string(),
                    ),
                );
                Ok(HandlerOutcome {
                    outcome: "completed".to_string(),
                    output_pointer: None,
                    payload_json: Some(out.to_string()),
                    context_mutations_json: None,
                    async_continuation: None,
                })
            }
            Ok((402, body)) => Err(err_permanent(
                "BUDGET_EXHAUSTED",
                format!("cloud LLM budget exhausted (HTTP 402): {body}"),
            )),
            Ok((status, body)) => Err(err_permanent(
                "CLOUD_LLM_ERROR",
                format!("cloud LLM call failed with HTTP {status}: {body}"),
            )),
            Err(http_err) => {
                if strict_cloud_required
                    || (ctx.metadata.attempt <= 1 && !degrade_immediately_on_outage)
                {
                    return Err(err_retryable(
                        "CLOUD_LLM_TRANSPORT_ERROR",
                        format!("cloud LLM transport failure: {}", http_err.message),
                        Some(100),
                    ));
                }
                let out = build_degraded_cloud_payload(
                    payload,
                    "degraded_offline_interim",
                    true,
                    Some("cloud_transport_error_degraded"),
                    http_calls_made,
                );
                Ok(HandlerOutcome {
                    outcome: "completed".to_string(),
                    output_pointer: None,
                    payload_json: Some(out.to_string()),
                    context_mutations_json: None,
                    async_continuation: None,
                })
            }
        }
    }

    fn handle_verify_and_publish(
        ctx: &InvocationContext,
        payload: &Value,
        options: &Value,
    ) -> Result<HandlerOutcome, HandlerError> {
        let device_id = extract_config_str(payload, options, "deviceId")
            .filter(|s| is_safe_query_token(s))
            .ok_or_else(|| err_invalid("MISSING_DEVICE_ID", "valid 'deviceId' is required"))?;
        let run_id = extract_config_str(payload, options, "runId")
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&ctx.metadata.execution_id);
        let broker_url = extract_config_str(payload, options, "brokerUrl")
            .map(|s| s.trim_end_matches('/'))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                err_invalid(
                    "MISSING_BROKER_URL",
                    "verify-and-publish requires 'brokerUrl' in payload",
                )
            })?;
        let gate_id = extract_config_str(payload, options, "technicianGateId")
            .filter(|s| is_safe_query_token(s))
            .ok_or_else(|| {
                err_invalid(
                    "MISSING_TECHNICIAN_GATE_ID",
                    "valid 'technicianGateId' is required",
                )
            })?;
        let require_ack = extract_config_val(payload, options, "requireTechnicianAck")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        // Call 1 / 4 (HTTP): Verify technician acknowledgement & duplicate event tracking.
        let ack_url = format!("{broker_url}/v1/approvals/status?gateId={gate_id}");
        let (ack_status, ack_resp) = http_get_json(&ack_url, None)?;
        if ack_status != 200 {
            return Err(err_retryable(
                "APPROVAL_STATUS_HTTP_ERROR",
                format!("approvals status check returned HTTP {ack_status}: {ack_resp}"),
                Some(100),
            ));
        }

        let found = ack_resp
            .get("found")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let technician_ack = if found {
            let rec = &ack_resp["record"];
            let delivery_count = rec
                .get("deliveryCount")
                .and_then(Value::as_u64)
                .unwrap_or(1);
            let duplicates_observed = delivery_count.saturating_sub(1);
            json!({
                "found": true,
                "gateId": gate_id,
                "decision": rec.get("decision").cloned().unwrap_or(json!("acknowledged")),
                "actor": rec.get("actor").cloned().unwrap_or(json!("field-tech")),
                "callbackId": rec.get("callbackId").cloned().unwrap_or(Value::Null),
                "deliveryCount": delivery_count,
                "duplicateEventsObserved": duplicates_observed,
                "brokerDuplicatesRejected": ack_resp.get("duplicatesRejected").cloned().unwrap_or(json!(0)),
                "payload": rec.get("payload").cloned().unwrap_or(Value::Null)
            })
        } else if let Some(embedded_ack) = payload.get("technicianAck") {
            embedded_ack.clone()
        } else if require_ack {
            return Err(err_retryable(
                "TECHNICIAN_ACK_PENDING",
                format!("technician acknowledgement gate '{gate_id}' has not been submitted yet"),
                Some(150),
            ));
        } else {
            json!({
                "found": false,
                "gateId": gate_id,
                "decision": "waived_non_production",
                "deliveryCount": 0,
                "duplicateEventsObserved": 0
            })
        };

        // Call 2 / 4 (HTTP): Read post-service telemetry from Meridian instrument simulator.
        let post_url =
            format!("{broker_url}/v1/devices/telemetry?deviceId={device_id}&postService=true");
        let (post_status, post_resp) = http_get_json(&post_url, None)?;
        if post_status != 200 {
            return Err(err_retryable(
                "POST_SERVICE_TELEMETRY_ERROR",
                format!("post-service telemetry returned HTTP {post_status}: {post_resp}"),
                Some(100),
            ));
        }

        // Deterministic post-service threshold validation inside WASM guest.
        let validation = validate_post_service_telemetry(&post_resp);

        let mut service_record = build_service_record(
            payload,
            device_id,
            run_id,
            &technician_ack,
            &post_resp,
            &validation,
            ctx.metadata.logical_timestamp_ms,
        );

        // Call 3 / 4 (HTTP): Publish service history record to instrument simulator.
        let hist_url = format!("{broker_url}/v1/devices/service-history");
        let (hist_status, hist_resp) = http_post_json(
            &hist_url,
            &service_record,
            Some(format!("{run_id}:{device_id}:history")),
        )?;
        if hist_status != 200 {
            return Err(err_retryable(
                "SERVICE_HISTORY_PUBLISH_ERROR",
                format!("service history publish returned HTTP {hist_status}: {hist_resp}"),
                Some(100),
            ));
        }
        service_record["serviceHistoryCount"] = hist_resp
            .get("serviceHistoryCount")
            .cloned()
            .unwrap_or(json!(1));

        // Call 4 / 4 (HTTP, strictly <= 4 max_external_http_calls!): Write final service record artifact.
        let write_url = format!("{broker_url}/v1/artifacts/write-json");
        let write_req = json!({
            "relPath": "diagnostics-service-record.json",
            "data": service_record
        });
        let (write_status, write_resp) = http_post_json(
            &write_url,
            &write_req,
            Some(format!("{run_id}:{device_id}:artifact")),
        )?;
        if write_status != 200 {
            return Err(err_retryable(
                "ARTIFACT_WRITE_ERROR",
                format!("diagnostics-service-record write returned HTTP {write_status}: {write_resp}"),
                Some(100),
            ));
        }

        service_record["artifactSha256"] = write_resp
            .get("sha256")
            .cloned()
            .unwrap_or(Value::Null);
        service_record["verifyStageHttpCallsMade"] = json!(4);

        let _ = host::emit_log(
            LogLevel::Info,
            &format!(
                "post-service verification completed for {device_id}: finalStatus={}, escalated={}, autonomousActuationAttempted=false",
                service_record["finalStatus"].as_str().unwrap_or("unknown"),
                service_record["escalated"].as_bool().unwrap_or(false),
            ),
            Some(
                &json!({
                    "deviceId": device_id,
                    "finalStatus": service_record["finalStatus"],
                    "escalated": service_record["escalated"],
                    "duplicateTechnicianEvents": technician_ack["duplicateEventsObserved"],
                    "serviceHistoryCount": service_record["serviceHistoryCount"],
                    "autonomousActuationAttempted": false
                })
                .to_string(),
            ),
        );

        Ok(HandlerOutcome {
            outcome: "completed".to_string(),
            output_pointer: Some("diagnostics-service-record.json".to_string()),
            payload_json: Some(service_record.to_string()),
            context_mutations_json: None,
            async_continuation: None,
        })
    }

    struct CloudDiagnosticsHandler;

    impl Guest for CloudDiagnosticsHandler {
        fn handle(ctx: InvocationContext) -> Result<HandlerOutcome, HandlerError> {
            let options: Value =
                serde_json::from_str(&ctx.options_json).unwrap_or_else(|_| json!({}));
            let payload: Value = ctx
                .payload_json
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_else(|| json!({}));

            let stage = match ctx.metadata.phase.as_str() {
                "prepare-cloud-diagnosis" | "prepare_cloud_diagnosis" => "prepare-cloud-diagnosis",
                "validate-cloud-diagnosis" | "validate_cloud_diagnosis" => "validate-cloud-diagnosis",
                "cloud-assisted-analysis" | "cloud_assisted_analysis" => "cloud-assisted-analysis",
                "verify-and-publish" | "verify_and_publish" => "verify-and-publish",
                _ => options
                    .get("targetStage")
                    .or_else(|| payload.get("targetStage"))
                    .and_then(Value::as_str)
                    .unwrap_or(ctx.metadata.phase.as_str()),
            };

            match stage {
                "prepare-cloud-diagnosis" | "prepare_cloud_diagnosis" => {
                    handle_prepare_cloud_diagnosis(&ctx, &payload, &options)
                }
                "validate-cloud-diagnosis" | "validate_cloud_diagnosis" => {
                    handle_validate_cloud_diagnosis(&ctx, &payload, &options)
                }
                "cloud-assisted-analysis" | "cloud_assisted_analysis" => {
                    handle_cloud_assisted_analysis(&ctx, &payload, &options)
                }
                "verify-and-publish" | "verify_and_publish" => {
                    handle_verify_and_publish(&ctx, &payload, &options)
                }
                other => Err(err_invalid(
                    "UNKNOWN_DIAGNOSTICS_STAGE",
                    format!("unsupported cloud diagnostics stage '{other}'"),
                )),
            }
        }
    }

    export!(CloudDiagnosticsHandler);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_service_validation_passes_within_nominal_thresholds() {
        let resp = json!({
            "deviceId": "MS-DEV-00002",
            "phase": "post_service",
            "faultCode": Value::Null,
            "calibrationStatus": "valid",
            "telemetry": {
                "temperatureK": 293.8,
                "pressurePa": 0.004,
                "calibrationOffsetNm": 0.05,
                "componentHealth": {
                    "cryoHead": 0.98,
                    "turboPump": 0.97,
                    "rfAmplifier": 0.98,
                    "opticsBench": 0.99
                }
            }
        });
        let val = validate_post_service_telemetry(&resp);
        assert!(val.passed);
        assert!(val.violations.is_empty());
    }

    #[test]
    fn post_service_validation_flags_unresolved_fault_for_escalation() {
        let resp = json!({
            "deviceId": "MS-DEV-00002",
            "phase": "post_service",
            "faultCode": "E-VAC-204",
            "calibrationStatus": "valid",
            "telemetry": {
                "temperatureK": 294.2,
                "pressurePa": 1.42,
                "calibrationOffsetNm": 0.08,
                "componentHealth": {
                    "cryoHead": 0.96,
                    "turboPump": 0.41,
                    "rfAmplifier": 0.97,
                    "opticsBench": 0.98
                }
            }
        });
        let val = validate_post_service_telemetry(&resp);
        assert!(!val.passed);
        assert_eq!(val.violations.len(), 3);

        let rec = build_service_record(
            &json!({"resolutionRoute": "cloud_assisted", "cloudAnalysisUsed": true}),
            "MS-DEV-00002",
            "run-esc-1",
            &json!({"decision": "acknowledged", "deliveryCount": 1}),
            &resp,
            &val,
            1_764_756_000_000,
        );
        assert_eq!(rec["finalStatus"], "escalated_unresolved");
        assert_eq!(rec["escalated"], true);
        assert_eq!(rec["autonomousActuationAttempted"], false);
    }

    #[test]
    fn cloud_payload_rejects_autonomous_actuation_from_llm() {
        let upstream = json!({"deviceId": "MS-DEV-00002", "resolutionRoute": "cloud_assisted"});
        let bad_llm = json!({
            "structuredOutput": {
                "autonomousActuationPermitted": true,
                "recommendedProcedure": ["Command valve open"]
            }
        });
        let err = build_completed_cloud_payload(&upstream, &bad_llm, 2).unwrap_err();
        assert!(err.contains("SAFETY_INVARIANT_VIOLATION"));
    }

    #[test]
    fn degraded_cloud_payload_preserves_offline_checklist_and_queues_sync() {
        let upstream = json!({
            "deviceId": "MS-DEV-00002",
            "resolutionRoute": "cloud_assisted",
            "localProcedure": {
                "steps": ["Engage safety interlock manually"]
            }
        });
        let out = build_degraded_cloud_payload(
            &upstream,
            "degraded_offline_interim",
            true,
            Some("network_offline_before_cloud_analysis"),
            0,
        );
        assert_eq!(out["cloudAnalysisUsed"], false);
        assert_eq!(out["deferredSyncQueued"], true);
        assert_eq!(out["autonomousActuationAttempted"], false);
        assert_eq!(out["recommendedProcedure"][0], "Engage safety interlock manually");
    }
}
