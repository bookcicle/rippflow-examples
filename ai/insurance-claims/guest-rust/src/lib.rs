//! Meridian Scientific Insurance Claims Processing — Rust WASM Guest (`wasm32-wasip2`).
//!
//! Implements `rippflow:handler@1.0.0` (`world rippflow-handler`) under strict `wasm-micro`
//! capability & resource limits (0 filesystem preopens, 0 env vars, <= 4 HTTP calls/invocation).
//!
//! CRITICAL DOMAIN INVARIANT:
//! The LLM is strictly advisory (document extraction only). Binding insurance payout decisions
//! are NEVER issued autonomously by an LLM — they require deterministic policy evaluation
//! (executed in the TypeScript WASM guest `policy_ts.wasm`) PLUS an authorized human adjuster
//! decision verified fail-closed in `assemble-audit-package`.

wit_bindgen::generate!({
    path: "wit/rippflow-handler-1.0.0.wit",
    world: "rippflow-handler",
});

use exports::rippflow::handler::guest::Guest;
use rippflow::handler::host;
use rippflow::handler::types::{
    ErrorKind, HandlerError, HandlerOutcome, HttpHeader, HttpRequest, InvocationContext, LogLevel,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use wasm_guest_common::{extract_config_str, extract_config_val, sha256_hex};

const REQUIRED_DOC_KINDS: &[&str] = &[
    "incident_report",
    "repair_invoice",
    "inspection_certificate",
];

const ALLOWED_ADJUSTER_DECISIONS: &[&str] =
    &["approved", "rejected", "cancelled", "escalated_timeout"];

struct ClaimsRustHandler;

fn err_permanent(code: &str, message: impl Into<String>, details: Option<Value>) -> HandlerError {
    HandlerError {
        kind: ErrorKind::Permanent,
        code: code.to_string(),
        message: message.into(),
        retry_after_ms: None,
        details_json: details.map(|v| v.to_string()),
    }
}

fn err_invalid(code: &str, message: impl Into<String>, details: Option<Value>) -> HandlerError {
    HandlerError {
        kind: ErrorKind::InvalidInput,
        code: code.to_string(),
        message: message.into(),
        retry_after_ms: None,
        details_json: details.map(|v| v.to_string()),
    }
}

fn err_retryable(
    code: &str,
    message: impl Into<String>,
    retry_after_ms: Option<u64>,
    details: Option<Value>,
) -> HandlerError {
    HandlerError {
        kind: ErrorKind::Retryable,
        code: code.to_string(),
        message: message.into(),
        retry_after_ms,
        details_json: details.map(|v| v.to_string()),
    }
}

/// Masks synthetic policy identifiers before emitting structured observability logs so
/// sensitive policy/claimant details are never leaked into log streams.
pub fn redact_policy_id(policy_id: &str) -> String {
    let trimmed = policy_id.trim();
    if trimmed.len() <= 6 {
        return "[REDACTED_POLICY]".to_string();
    }
    let suffix = &trimmed[trimmed.len().saturating_sub(4)..];
    format!("POL-***-{suffix}")
}

fn sanitize_gate_token(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

pub fn resolve_stage<'a>(phase: &'a str, options: &'a Value) -> &'a str {
    match phase {
        "intake-and-validate"
        | "prepare-extraction"
        | "record-extraction"
        | "extract-documents"
        | "assemble-audit-package" => phase,
        _ => options
            .get("stage")
            .and_then(Value::as_str)
            .unwrap_or(phase),
    }
}

/// Validates synthetic claims against Meridian Scientific policies and builds the
/// deterministic intake manifest consumed by parallel `extract-documents` shards.
pub fn validate_and_build_intake(
    claims_jsonl: &str,
    policies_json: &str,
    requested_ids: Option<&[String]>,
    run_id: &str,
    logical_ts_ms: u64,
) -> Result<(Value, Vec<String>), (String, String)> {
    let policies_arr: Vec<Value> = serde_json::from_str(policies_json).map_err(|e| {
        (
            "INVALID_POLICIES_JSON".to_string(),
            format!("failed to parse claims/policies.json: {e}"),
        )
    })?;

    let mut policies_by_id: BTreeMap<String, Value> = BTreeMap::new();
    for pol in policies_arr {
        let pid = pol
            .get("policyId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                (
                    "INVALID_POLICY_RECORD".to_string(),
                    "policy entry missing non-empty policyId".to_string(),
                )
            })?;
        policies_by_id.insert(pid.to_string(), pol);
    }

    let requested_set: Option<BTreeSet<String>> = requested_ids
        .filter(|ids| !ids.is_empty())
        .map(|ids| ids.iter().cloned().collect());

    let mut claims_by_id = serde_json::Map::new();
    let mut selected_ids: Vec<String> = Vec::new();

    for (line_no, raw_line) in claims_jsonl.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let claim: Value = serde_json::from_str(line).map_err(|e| {
            (
                "INVALID_CLAIM_JSONL".to_string(),
                format!("malformed claim JSON at line {}: {e}", line_no + 1),
            )
        })?;

        let claim_id = claim
            .get("claimId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                (
                    "INVALID_CLAIM_INTAKE".to_string(),
                    format!("claim at line {} missing required claimId", line_no + 1),
                )
            })?;

        if let Some(ref filter) = requested_set {
            if !filter.contains(claim_id) {
                continue;
            }
        }

        let policy_id = claim
            .get("policyId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                (
                    "INVALID_CLAIM_INTAKE".to_string(),
                    format!("claim '{claim_id}' missing required policyId"),
                )
            })?;

        let claimed_amount_cents = claim
            .get("claimedAmountCents")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if claimed_amount_cents == 0 {
            return Err((
                "INVALID_CLAIM_INTAKE".to_string(),
                format!("claim '{claim_id}' must have claimedAmountCents > 0"),
            ));
        }

        let incident_date = claim
            .get("incidentDate")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| s.len() == 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-')
            .ok_or_else(|| {
                (
                    "INVALID_CLAIM_INTAKE".to_string(),
                    format!("claim '{claim_id}' missing valid YYYY-MM-DD incidentDate"),
                )
            })?;

        let documents = claim
            .get("documents")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                (
                    "INVALID_CLAIM_INTAKE".to_string(),
                    format!("claim '{claim_id}' missing documents array"),
                )
            })?;

        let policy = policies_by_id.get(policy_id).ok_or_else(|| {
            (
                "POLICY_NOT_FOUND".to_string(),
                format!(
                    "claim '{claim_id}' references unknown policy '{}'",
                    redact_policy_id(policy_id)
                ),
            )
        })?;

        // Strip claimant raw string from compact intake manifest to preserve sensitive artifact isolation;
        // retain synthetic identifiers & policy terms required for deterministic evaluation.
        let sanitized_claim = json!({
            "claimId": claim_id,
            "policyId": policy_id,
            "incidentDate": incident_date,
            "instrumentModel": claim.get("instrumentModel").cloned().unwrap_or(Value::Null),
            "claimedAmountCents": claimed_amount_cents,
            "documents": documents,
        });
        let sanitized_policy = json!({
            "policyId": policy.get("policyId").cloned().unwrap_or(Value::Null),
            "coveredInstrumentModel": policy.get("coveredInstrumentModel").cloned().unwrap_or(Value::Null),
            "coverageLimitCents": policy.get("coverageLimitCents").cloned().unwrap_or(json!(0)),
            "deductibleCents": policy.get("deductibleCents").cloned().unwrap_or(json!(0)),
            "active": policy.get("active").cloned().unwrap_or(json!(false)),
            "effectiveFrom": policy.get("effectiveFrom").cloned().unwrap_or(Value::Null),
            "effectiveUntil": policy.get("effectiveUntil").cloned().unwrap_or(Value::Null),
        });

        claims_by_id.insert(
            claim_id.to_string(),
            json!({
                "claim": sanitized_claim,
                "policy": sanitized_policy,
            }),
        );
        selected_ids.push(claim_id.to_string());
    }

    selected_ids.sort();
    selected_ids.dedup();

    if let Some(ref filter) = requested_set {
        let missing: Vec<String> = filter
            .iter()
            .filter(|id| !claims_by_id.contains_key(*id))
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Err((
                "CLAIM_NOT_FOUND".to_string(),
                format!("requested claimIds not found in dataset: {:?}", missing),
            ));
        }
    }

    if selected_ids.is_empty() {
        return Err((
            "NO_CLAIMS_SELECTED".to_string(),
            "no valid claims found to process".to_string(),
        ));
    }

    let manifest = json!({
        "schemaVersion": 1,
        "runId": run_id,
        "validatedAtLogicalMs": logical_ts_ms,
        "validatedCount": selected_ids.len(),
        "claimIds": selected_ids,
        "claimsById": Value::Object(claims_by_id),
    });

    Ok((manifest, selected_ids))
}

/// Inspects a claim's document list for required evidence kinds and locates any `repair_invoice`.
pub fn inspect_claim_documents(claim: &Value) -> (Option<String>, Vec<String>, Vec<Value>) {
    let docs = claim
        .get("documents")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut present_kinds = BTreeSet::new();
    let mut repair_invoice_path: Option<String> = None;
    let mut doc_refs = Vec::with_capacity(docs.len());

    for d in &docs {
        let kind = d.get("kind").and_then(Value::as_str).unwrap_or("");
        let path = d.get("path").and_then(Value::as_str).unwrap_or("");
        let doc_id = d.get("docId").and_then(Value::as_str).unwrap_or("");
        if !kind.is_empty() {
            present_kinds.insert(kind.to_string());
        }
        if kind == "repair_invoice" && !path.is_empty() {
            repair_invoice_path = Some(path.to_string());
        }
        doc_refs.push(json!({
            "docId": doc_id,
            "kind": kind,
            "path": path,
        }));
    }

    let mut missing = Vec::new();
    for req in REQUIRED_DOC_KINDS {
        if !present_kinds.contains(*req) {
            missing.push((*req).to_string());
        }
    }

    (repair_invoice_path, missing, doc_refs)
}

/// Parses a synthetic repair invoice JSON document and returns
/// `(invoice_amount_cents, invoice_number, parts_verified, raw_sha256)`.
pub fn parse_repair_invoice(raw_text: &str) -> Result<(u64, String, bool, String), String> {
    let val: Value =
        serde_json::from_str(raw_text).map_err(|e| format!("invalid repair_invoice JSON: {e}"))?;
    let amount = val
        .get("invoiceAmountCents")
        .and_then(Value::as_u64)
        .ok_or_else(|| "repair_invoice missing numeric invoiceAmountCents".to_string())?;
    let inv_no = val
        .get("invoiceNumber")
        .and_then(Value::as_str)
        .unwrap_or("UNKNOWN")
        .to_string();
    let parts_verified = val
        .get("partsVerified")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let digest = sha256_hex(raw_text.as_bytes());
    Ok((amount, inv_no, parts_verified, digest))
}

/// Builds the final auditable completion package strictly enforcing that an authorized human
/// adjuster decision (or explicit timeout/cancellation record) exists and that no LLM made a
/// legally binding insurance decision.
pub fn assemble_completion_summary(
    run_id: &str,
    adjuster_gate_id: &str,
    logical_ts_ms: u64,
    approval_resp: &Value,
    policy_assessments: &Value,
) -> Result<Value, (String, String)> {
    let found = approval_resp
        .get("found")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !found {
        return Err((
            "ADJUSTER_APPROVAL_REQUIRED".to_string(),
            format!(
                "fail-closed: no human adjuster decision recorded for gate '{adjuster_gate_id}'; LLM never issues binding insurance decisions"
            ),
        ));
    }

    let record = approval_resp.get("record").ok_or_else(|| {
        (
            "ADJUSTER_APPROVAL_REQUIRED".to_string(),
            "approval status response missing record".to_string(),
        )
    })?;

    let decision = record
        .get("decision")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !ALLOWED_ADJUSTER_DECISIONS.contains(&decision) {
        return Err((
            "INVALID_ADJUSTER_DECISION".to_string(),
            format!(
                "unsupported adjuster decision '{decision}'; expected one of {:?}",
                ALLOWED_ADJUSTER_DECISIONS
            ),
        ));
    }

    let actor = record
        .get("actor")
        .and_then(Value::as_str)
        .unwrap_or("unknown-adjuster");
    let callback_id = record
        .get("callbackId")
        .and_then(Value::as_str)
        .unwrap_or("unknown-cb");
    let delivery_count = record
        .get("deliveryCount")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let duplicates_rejected = approval_resp
        .get("duplicatesRejected")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let adjuster_payload = record.get("payload").cloned().unwrap_or(Value::Null);

    let assessments = policy_assessments
        .get("assessments")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            (
                "MISSING_POLICY_ASSESSMENTS".to_string(),
                "policy-assessments.json missing assessments array".to_string(),
            )
        })?;
    if assessments.is_empty() {
        return Err((
            "EMPTY_POLICY_ASSESSMENTS".to_string(),
            "cannot assemble audit package with zero assessed claims".to_string(),
        ));
    }

    let mut sorted_assessments = assessments.clone();
    sorted_assessments.sort_by(|a, b| {
        let ca = a.get("claimId").and_then(Value::as_str).unwrap_or("");
        let cb = b.get("claimId").and_then(Value::as_str).unwrap_or("");
        ca.cmp(cb)
    });

    let mut processed_claims = Vec::with_capacity(sorted_assessments.len());
    let mut any_payout_authorized = false;

    for item in &sorted_assessments {
        let claim_id = item.get("claimId").and_then(Value::as_str).unwrap_or("");
        let policy_id = item.get("policyId").and_then(Value::as_str).unwrap_or("");
        let rule_outcome = item
            .get("ruleOutcome")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let recommended_payout_cents = item
            .get("recommendedPayoutCents")
            .and_then(Value::as_u64)
            .unwrap_or(0);

        let (payout_authorized, authorized_payout_cents, final_disposition) = match decision {
            "approved" => {
                if rule_outcome == "policy_inactive_denied" {
                    (false, 0u64, "denied_policy_inactive")
                } else {
                    any_payout_authorized = true;
                    (true, recommended_payout_cents, "approved_for_payout")
                }
            }
            "rejected" => (false, 0u64, "rejected_by_adjuster"),
            "cancelled" => (false, 0u64, "cancelled_no_payout"),
            "escalated_timeout" => (false, 0u64, "escalated_timeout"),
            _ => (false, 0u64, "held_for_review"),
        };

        processed_claims.push(json!({
            "claimId": claim_id,
            "policyId": policy_id,
            "ruleOutcome": rule_outcome,
            "ruleFlags": item.get("ruleFlags").cloned().unwrap_or_else(|| json!([])),
            "claimedAmountCents": item.get("claimedAmountCents").cloned().unwrap_or(json!(0)),
            "invoiceAmountCents": item.get("invoiceAmountCents").cloned().unwrap_or(Value::Null),
            "contradictionDeltaCents": item.get("contradictionDeltaCents").cloned().unwrap_or(Value::Null),
            "overLimitExcessCents": item.get("overLimitExcessCents").cloned().unwrap_or(json!(0)),
            "coverageLimitCents": item.get("coverageLimitCents").cloned().unwrap_or(json!(0)),
            "deductibleCents": item.get("deductibleCents").cloned().unwrap_or(json!(0)),
            "recommendedPayoutCents": recommended_payout_cents,
            "authorizedPayoutCents": authorized_payout_cents,
            "payoutAuthorized": payout_authorized,
            "finalDisposition": final_disposition,
            "requiresHumanAdjusterApproval": true,
            "llmMadeBindingDecision": false,
            "policyEngineRuntime": item
                .get("policyEngineRuntime")
                .and_then(Value::as_str)
                .unwrap_or("typescript-wasm-micro"),
            "auditPackageRuntime": "rust-wasm-micro",
            "adjusterDecision": {
                "gateId": adjuster_gate_id,
                "decision": decision,
                "actor": actor,
                "callbackId": callback_id,
                "deliveryCount": delivery_count,
                "payload": adjuster_payload,
            },
            "evidenceProvenance": {
                "docRefs": item.get("docRefs").cloned().unwrap_or_else(|| json!([])),
                "missingEvidence": item.get("missingEvidence").cloned().unwrap_or_else(|| json!([])),
                "supplementalEvidenceReceived": item
                    .get("supplementalEvidenceReceived")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                "llmExtraction": item.get("llmExtraction").cloned().unwrap_or(Value::Null),
            }
        }));
    }

    let summary = json!({
        "schemaVersion": 1,
        "workflow": "meridian-insurance-claims",
        "runId": run_id,
        "assembledAtLogicalMs": logical_ts_ms,
        "llmMadeBindingDecision": false,
        "autonomousApprovalAttempted": false,
        "adjusterGateId": adjuster_gate_id,
        "adjusterDecision": decision,
        "adjusterActor": actor,
        "callbackId": callback_id,
        "callbackDeliveryCount": delivery_count,
        "duplicateCallbacksRejected": duplicates_rejected,
        "payoutPackageApproved": decision == "approved" && any_payout_authorized,
        "processedCount": processed_claims.len(),
        "processedClaims": processed_claims,
    });

    Ok(summary)
}

fn map_http_host_error(err: HandlerError) -> HandlerError {
    if err.code.contains("CONCURRENCY") || err.message.contains("concurrency ceiling") {
        HandlerError {
            kind: ErrorKind::Retryable,
            code: err.code,
            message: err.message,
            retry_after_ms: Some(25),
            details_json: err.details_json,
        }
    } else {
        err
    }
}

fn http_post_json(
    url: &str,
    body: &Value,
    idem_key: Option<String>,
) -> Result<(u16, Value), HandlerError> {
    let bytes = serde_json::to_vec(body)
        .map_err(|e| err_permanent("SERIALIZE_HTTP_BODY", e.to_string(), None))?;
    let resp = host::http_invoke(&HttpRequest {
        method: "POST".to_string(),
        url: url.to_string(),
        headers: vec![HttpHeader {
            name: "Content-Type".to_string(),
            value: "application/json".to_string(),
        }],
        body: bytes,
        timeout_ms: Some(2_800),
        idempotency_key: idem_key,
        sign_rippflow_auth: false,
    })
    .map_err(map_http_host_error)?;
    let parsed: Value = serde_json::from_slice(&resp.body).unwrap_or_else(|_| {
        json!({
            "rawText": String::from_utf8_lossy(&resp.body).to_string()
        })
    });
    Ok((resp.status, parsed))
}

fn http_get_json(url: &str, idem_key: Option<String>) -> Result<(u16, Value), HandlerError> {
    let resp = host::http_invoke(&HttpRequest {
        method: "GET".to_string(),
        url: url.to_string(),
        headers: vec![HttpHeader {
            name: "Accept".to_string(),
            value: "application/json".to_string(),
        }],
        body: Vec::new(),
        timeout_ms: Some(2_800),
        idempotency_key: idem_key,
        sign_rippflow_auth: false,
    })
    .map_err(map_http_host_error)?;
    let parsed: Value = serde_json::from_slice(&resp.body).unwrap_or_else(|_| {
        json!({
            "rawText": String::from_utf8_lossy(&resp.body).to_string()
        })
    });
    Ok((resp.status, parsed))
}

fn handle_intake(
    ctx: &InvocationContext,
    payload: &Value,
    options: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let broker_url = extract_config_str(payload, options, "brokerUrl")
        .ok_or_else(|| err_invalid("MISSING_BROKER_URL", "brokerUrl is required", None))?
        .trim_end_matches('/');

    let run_id = extract_config_str(payload, options, "runId")
        .map(str::to_string)
        .unwrap_or_else(|| sanitize_gate_token(&ctx.metadata.execution_id));

    let provider = extract_config_str(payload, options, "provider")
        .unwrap_or("mock-alpha")
        .to_string();
    let model = extract_config_str(payload, options, "model")
        .unwrap_or("meridian-fast-v1")
        .to_string();
    let evidence_gate_id = extract_config_str(payload, options, "evidenceGateId")
        .map(str::to_string)
        .unwrap_or_else(|| format!("evidence-{}", sanitize_gate_token(&run_id)));
    let adjuster_gate_id = extract_config_str(payload, options, "adjusterGateId")
        .map(str::to_string)
        .unwrap_or_else(|| format!("adjuster-{}", sanitize_gate_token(&run_id)));
    let enforce_evidence_gate = extract_config_val(payload, options, "enforceEvidenceGate")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let adjuster_adapter_cfg = extract_config_val(payload, options, "adjusterAdapterConfig")
        .cloned()
        .unwrap_or(Value::Null);

    let requested_ids: Option<Vec<String>> = extract_config_val(payload, options, "claimIds")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        });

    // Call 1/4: Read synthetic claims.jsonl from host capability broker
    let (st1, claims_resp) = http_post_json(
        &format!("{broker_url}/v1/artifacts/read-text"),
        &json!({ "scope": "dataset", "relPath": "claims/claims.jsonl" }),
        Some(format!("{run_id}:intake:read-claims")),
    )?;
    if st1 != 200 {
        return Err(err_permanent(
            "READ_CLAIMS_FAILED",
            format!("broker returned HTTP {st1} reading claims/claims.jsonl"),
            Some(claims_resp),
        ));
    }
    let claims_jsonl = claims_resp
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("");

    // Call 2/4: Read synthetic policies.json from host capability broker
    let (st2, policies_resp) = http_post_json(
        &format!("{broker_url}/v1/artifacts/read-text"),
        &json!({ "scope": "dataset", "relPath": "claims/policies.json" }),
        Some(format!("{run_id}:intake:read-policies")),
    )?;
    if st2 != 200 {
        return Err(err_permanent(
            "READ_POLICIES_FAILED",
            format!("broker returned HTTP {st2} reading claims/policies.json"),
            Some(policies_resp),
        ));
    }
    let policies_json = policies_resp
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("[]");

    let (intake_manifest, validated_ids) = validate_and_build_intake(
        claims_jsonl,
        policies_json,
        requested_ids.as_deref(),
        &run_id,
        ctx.metadata.logical_timestamp_ms,
    )
    .map_err(|(code, msg)| err_invalid(&code, msg, None))?;

    let intake_rel_path = format!("claims-work/{run_id}/intake.json");

    // Call 3/4: Persist validated intake manifest
    let (st3, write_resp) = http_post_json(
        &format!("{broker_url}/v1/artifacts/write-json"),
        &json!({ "relPath": intake_rel_path, "data": intake_manifest }),
        Some(format!("{run_id}:intake:write")),
    )?;
    if st3 != 200 {
        return Err(err_permanent(
            "WRITE_INTAKE_FAILED",
            format!("broker returned HTTP {st3} writing {intake_rel_path}"),
            Some(write_resp),
        ));
    }

    let _ = host::emit_log(
        LogLevel::Info,
        "claims intake validated",
        Some(
            &json!({
                "runId": run_id,
                "validatedCount": validated_ids.len(),
                "claimIds": validated_ids,
                "intakeRelPath": intake_rel_path,
            })
            .to_string(),
        ),
    );

    let mut out = json!({
        "brokerUrl": broker_url,
        "runId": run_id,
        "provider": provider,
        "model": model,
        "evidenceGateId": evidence_gate_id,
        "adjusterGateId": adjuster_gate_id,
        "enforceEvidenceGate": enforce_evidence_gate,
        "validatedClaimIds": validated_ids,
        "intakeArtifactPath": intake_rel_path,
        "intakeArtifactSha256": write_resp.get("sha256").cloned().unwrap_or(Value::Null),
    });
    if !adjuster_adapter_cfg.is_null() {
        out["adjusterAdapterConfig"] = adjuster_adapter_cfg;
    }
    for k in ["mockFault", "mockFaultByPhase"] {
        if let Some(v) = extract_config_val(payload, options, k) {
            if !v.is_null() {
                out[k] = v.clone();
            }
        }
    }

    Ok(HandlerOutcome {
        outcome: "completed".to_string(),
        output_pointer: Some(intake_rel_path),
        payload_json: Some(out.to_string()),
        context_mutations_json: None,
        async_continuation: None,
    })
}

fn handle_prepare_extraction(
    ctx: &InvocationContext,
    payload: &Value,
    options: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let broker_url = extract_config_str(payload, options, "brokerUrl")
        .ok_or_else(|| err_invalid("MISSING_BROKER_URL", "brokerUrl is required", None))?
        .trim_end_matches('/');

    let run_id = extract_config_str(payload, options, "runId")
        .map(str::to_string)
        .unwrap_or_else(|| sanitize_gate_token(&ctx.metadata.execution_id));

    let evidence_gate_id = extract_config_str(payload, options, "evidenceGateId")
        .map(str::to_string)
        .unwrap_or_else(|| format!("evidence-{}", sanitize_gate_token(&run_id)));
    let adjuster_gate_id = extract_config_str(payload, options, "adjusterGateId")
        .map(str::to_string)
        .unwrap_or_else(|| format!("adjuster-{}", sanitize_gate_token(&run_id)));
    let enforce_evidence_gate = extract_config_val(payload, options, "enforceEvidenceGate")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let adjuster_adapter_cfg = extract_config_val(payload, options, "adjusterAdapterConfig")
        .cloned()
        .unwrap_or(Value::Null);

    let intake_rel_path = format!("claims-work/{run_id}/intake.json");

    // Call 1: Read validated intake manifest from broker output store
    let (st1, intake_resp) = http_post_json(
        &format!("{broker_url}/v1/artifacts/read-text"),
        &json!({ "scope": "output", "relPath": intake_rel_path }),
        Some(format!("{run_id}:prep-extract:read-intake")),
    )?;
    if st1 != 200 {
        return Err(err_permanent(
            "READ_INTAKE_FAILED",
            format!("broker returned HTTP {st1} reading {intake_rel_path}"),
            Some(intake_resp),
        ));
    }
    let intake_content = intake_resp
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("{}");
    let intake_val: Value = serde_json::from_str(intake_content)
        .map_err(|e| err_permanent("INVALID_INTAKE_JSON", e.to_string(), None))?;

    let claims_by_id = intake_val
        .get("claimsById")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            err_permanent(
                "INVALID_INTAKE_MANIFEST",
                "intake.json missing claimsById map",
                None,
            )
        })?;

    let raw_shard = ctx
        .metadata
        .shard
        .as_deref()
        .or_else(|| extract_config_str(payload, options, "claimId"))
        .unwrap_or("default");

    let claim_id = if claims_by_id.contains_key(raw_shard) {
        raw_shard.to_string()
    } else if let Some(first_id) = intake_val
        .get("claimIds")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_str)
    {
        if raw_shard == "default" || raw_shard == "default-shard" {
            first_id.to_string()
        } else {
            return Err(err_invalid(
                "UNKNOWN_CLAIM_SHARD",
                format!("shard '{raw_shard}' not found in validated intake manifest"),
                None,
            ));
        }
    } else {
        return Err(err_invalid(
            "UNKNOWN_CLAIM_SHARD",
            format!("no claims available in intake manifest for shard '{raw_shard}'"),
            None,
        ));
    };

    let bundle = &claims_by_id[&claim_id];
    let claim = &bundle["claim"];
    let policy = &bundle["policy"];

    let claimed_amount_cents = claim
        .get("claimedAmountCents")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let instrument_model = claim
        .get("instrumentModel")
        .and_then(Value::as_str)
        .unwrap_or("MS-9000");
    let policy_id = claim
        .get("policyId")
        .and_then(Value::as_str)
        .unwrap_or("UNKNOWN");

    let (repair_invoice_path, missing_evidence, mut doc_refs) = inspect_claim_documents(claim);

    let mut invoice_amount_cents: Option<u64> = None;
    let mut invoice_number: Option<String> = None;
    let mut invoice_parts_verified: Option<bool> = None;

    // Call 2 (conditional): Read repair_invoice JSON when present
    if let Some(ref inv_path) = repair_invoice_path {
        let (st2, inv_resp) = http_post_json(
            &format!("{broker_url}/v1/artifacts/read-text"),
            &json!({ "scope": "dataset", "relPath": inv_path }),
            Some(format!("{run_id}:{claim_id}:read-invoice")),
        )?;
        if st2 != 200 {
            return Err(err_permanent(
                "READ_INVOICE_FAILED",
                format!("broker returned HTTP {st2} reading {inv_path}"),
                Some(inv_resp),
            ));
        }
        let inv_text = inv_resp
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("");
        let (amt, inv_no, verified, digest) =
            parse_repair_invoice(inv_text).map_err(|e| err_invalid("INVALID_INVOICE_JSON", e, None))?;
        invoice_amount_cents = Some(amt);
        invoice_number = Some(inv_no);
        invoice_parts_verified = Some(verified);
        for d in &mut doc_refs {
            if d.get("kind").and_then(Value::as_str) == Some("repair_invoice") {
                d["sha256"] = Value::String(digest.clone());
            }
        }
    }

    let doc_kind = if repair_invoice_path.is_some() {
        "repair_invoice"
    } else {
        "incident_report"
    };
    let extracted_hint_amount = invoice_amount_cents.unwrap_or(claimed_amount_cents);
    let job_key = format!("{run_id}:{claim_id}:extract");

    let mut llm_job = json!({
        "jobKey": job_key,
        "role": "primary",
        "taskDomain": "claims_extract",
        "prompt": format!(
            "Advisory structured document extraction for synthetic claim {claim_id} ({instrument_model}, docKind={doc_kind}). Extract factual amounts only; do NOT make binding payout decisions."
        ),
        "systemPrompt": "Advisory document extraction assistant. Output structured factual fields only; deterministic policy rules and human adjusters hold exclusive decision authority.",
        "iteration": ctx.metadata.attempt.max(1),
        "correlationId": ctx.metadata.correlation_id,
        "maxOutputTokens": 256,
        "context": {
            "docKind": doc_kind,
            "instrumentModel": instrument_model,
            "extractedAmountCents": extracted_hint_amount,
        }
    });
    if let Some(mf) = extract_config_val(payload, options, "mockFaultByPhase")
        .and_then(Value::as_object)
        .and_then(|m| m.get("llm-extract"))
        .or_else(|| extract_config_val(payload, options, "mockFault"))
    {
        if !mf.is_null() {
            llm_job["mockFault"] = mf.clone();
        }
    }

    let mut out = json!({
        "brokerUrl": broker_url,
        "runId": run_id,
        "claimId": claim_id,
        "policyId": policy_id,
        "incidentDate": claim.get("incidentDate").cloned().unwrap_or(Value::Null),
        "instrumentModel": instrument_model,
        "claimedAmountCents": claimed_amount_cents,
        "invoiceAmountCents": invoice_amount_cents,
        "invoiceNumber": invoice_number,
        "invoicePartsVerified": invoice_parts_verified,
        "missingEvidence": missing_evidence,
        "docRefs": doc_refs,
        "policy": policy,
        "adjusterGateId": adjuster_gate_id,
        "evidenceGateId": evidence_gate_id,
        "enforceEvidenceGate": enforce_evidence_gate,
        "llmJobRequest": llm_job,
    });
    if !adjuster_adapter_cfg.is_null() {
        out["adjusterAdapterConfig"] = adjuster_adapter_cfg;
    }

    Ok(HandlerOutcome {
        outcome: "completed".to_string(),
        output_pointer: None,
        payload_json: Some(out.to_string()),
        context_mutations_json: None,
        async_continuation: None,
    })
}

fn handle_record_extraction(
    ctx: &InvocationContext,
    payload: &Value,
    options: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let broker_url = extract_config_str(payload, options, "brokerUrl")
        .ok_or_else(|| err_invalid("MISSING_BROKER_URL", "brokerUrl is required", None))?
        .trim_end_matches('/');
    let run_id = extract_config_str(payload, options, "runId")
        .map(str::to_string)
        .unwrap_or_else(|| sanitize_gate_token(&ctx.metadata.execution_id));
    let claim_id = extract_config_str(payload, options, "claimId")
        .or(ctx.metadata.shard.as_deref())
        .ok_or_else(|| err_invalid("MISSING_CLAIM_ID", "record-extraction missing claimId", None))?
        .to_string();
    let policy_id = extract_config_str(payload, options, "policyId").unwrap_or("UNKNOWN");
    let instrument_model = extract_config_str(payload, options, "instrumentModel").unwrap_or("MS-9000");
    let evidence_gate_id = extract_config_str(payload, options, "evidenceGateId")
        .map(str::to_string)
        .unwrap_or_else(|| format!("evidence-{}", sanitize_gate_token(&run_id)));
    let adjuster_gate_id = extract_config_str(payload, options, "adjusterGateId")
        .map(str::to_string)
        .unwrap_or_else(|| format!("adjuster-{}", sanitize_gate_token(&run_id)));
    let enforce_evidence_gate = extract_config_val(payload, options, "enforceEvidenceGate")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let adjuster_adapter_cfg = extract_config_val(payload, options, "adjusterAdapterConfig")
        .cloned()
        .unwrap_or(Value::Null);

    let llm_result = payload
        .get("llmResult")
        .filter(|v| v.is_object())
        .ok_or_else(|| {
            err_permanent(
                "INVALID_LLM_RESULT",
                "record-extraction missing object 'llmResult' from async callback",
                None,
            )
        })?;
    if llm_result
        .get("malformedOutput")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(err_permanent(
            "MALFORMED_LLM_OUTPUT",
            "external LLM worker flagged malformed claims_extract output",
            None,
        ));
    }
    let structured = llm_result
        .get("structuredOutput")
        .filter(|v| v.is_object())
        .ok_or_else(|| {
            err_permanent(
                "INVALID_LLM_RESULT",
                "record-extraction missing object 'llmResult.structuredOutput'",
                None,
            )
        })?;

    let extracted_rel_path = format!("claims-work/{run_id}/extracted/{claim_id}.json");
    let extracted_record = json!({
        "schemaVersion": 1,
        "runId": run_id,
        "claimId": claim_id,
        "policyId": policy_id,
        "incidentDate": payload.get("incidentDate").cloned().unwrap_or(Value::Null),
        "instrumentModel": instrument_model,
        "claimedAmountCents": payload.get("claimedAmountCents").cloned().unwrap_or(json!(0)),
        "invoiceAmountCents": payload.get("invoiceAmountCents").cloned().unwrap_or(Value::Null),
        "invoiceNumber": payload.get("invoiceNumber").cloned().unwrap_or(Value::Null),
        "invoicePartsVerified": payload.get("invoicePartsVerified").cloned().unwrap_or(Value::Null),
        "missingEvidence": payload.get("missingEvidence").cloned().unwrap_or_else(|| json!([])),
        "docRefs": payload.get("docRefs").cloned().unwrap_or_else(|| json!([])),
        "policy": payload.get("policy").cloned().unwrap_or_else(|| json!({})),
        "llmExtraction": {
            "transport": "async_tool:llm_inference",
            "provider": llm_result.get("provider").cloned().unwrap_or(Value::Null),
            "model": llm_result.get("model").cloned().unwrap_or(Value::Null),
            "mode": llm_result.get("mode").cloned().unwrap_or(Value::Null),
            "responseId": llm_result.get("responseId").cloned().unwrap_or(Value::Null),
            "attemptsUsed": llm_result.get("attemptsUsed").cloned().unwrap_or(json!(1)),
            "inferenceLatencyMs": llm_result.get("inferenceLatencyMs").cloned().unwrap_or(json!(0)),
            "idempotencyCacheHit": payload.get("deduplicatedFromDurableStore").cloned().unwrap_or(json!(false)),
            "structuredOutput": structured,
            "usage": llm_result.get("usage").cloned().unwrap_or(Value::Null),
            "advisoryOnly": true,
        },
        "advisoryOnly": true,
        "llmMadeBindingDecision": false,
        "extractedAtLogicalMs": ctx.metadata.logical_timestamp_ms,
        "extractedAttempt": ctx.metadata.attempt,
    });

    let (st, write_resp) = http_post_json(
        &format!("{broker_url}/v1/artifacts/write-json"),
        &json!({ "relPath": extracted_rel_path, "data": extracted_record }),
        Some(format!("{run_id}:{claim_id}:write-extracted")),
    )?;
    if st != 200 {
        return Err(err_permanent(
            "WRITE_EXTRACTED_FAILED",
            format!("broker returned HTTP {st} writing {extracted_rel_path}"),
            Some(write_resp),
        ));
    }

    let _ = host::emit_log(
        LogLevel::Info,
        "claim documents extracted via external async_tool (advisory only)",
        Some(
            &json!({
                "runId": run_id,
                "claimId": claim_id,
                "policyRef": redact_policy_id(policy_id),
                "advisoryOnly": true,
            })
            .to_string(),
        ),
    );

    let mut out = json!({
        "brokerUrl": broker_url,
        "runId": run_id,
        "claimId": claim_id,
        "adjusterGateId": adjuster_gate_id,
        "evidenceGateId": evidence_gate_id,
        "enforceEvidenceGate": enforce_evidence_gate,
        "extractedPath": extracted_rel_path,
        "extractedSha256": write_resp.get("sha256").cloned().unwrap_or(Value::Null),
        "missingEvidence": payload.get("missingEvidence").cloned().unwrap_or_else(|| json!([])),
        "advisoryOnly": true,
        "llmMadeBindingDecision": false,
    });
    if !adjuster_adapter_cfg.is_null() {
        out["adjusterAdapterConfig"] = adjuster_adapter_cfg;
    }

    Ok(HandlerOutcome {
        outcome: "completed".to_string(),
        output_pointer: Some(extracted_rel_path),
        payload_json: Some(out.to_string()),
        context_mutations_json: None,
        async_continuation: None,
    })
}

fn handle_extract_documents(
    ctx: &InvocationContext,
    payload: &Value,
    options: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let broker_url = extract_config_str(payload, options, "brokerUrl")
        .ok_or_else(|| err_invalid("MISSING_BROKER_URL", "brokerUrl is required", None))?
        .trim_end_matches('/');

    let run_id = extract_config_str(payload, options, "runId")
        .map(str::to_string)
        .unwrap_or_else(|| sanitize_gate_token(&ctx.metadata.execution_id));

    let provider = extract_config_str(payload, options, "provider")
        .unwrap_or("mock-alpha")
        .to_string();
    let model = extract_config_str(payload, options, "model")
        .unwrap_or("meridian-fast-v1")
        .to_string();
    let evidence_gate_id = extract_config_str(payload, options, "evidenceGateId")
        .map(str::to_string)
        .unwrap_or_else(|| format!("evidence-{}", sanitize_gate_token(&run_id)));
    let adjuster_gate_id = extract_config_str(payload, options, "adjusterGateId")
        .map(str::to_string)
        .unwrap_or_else(|| format!("adjuster-{}", sanitize_gate_token(&run_id)));
    let enforce_evidence_gate = extract_config_val(payload, options, "enforceEvidenceGate")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let adjuster_adapter_cfg = extract_config_val(payload, options, "adjusterAdapterConfig")
        .cloned()
        .unwrap_or(Value::Null);

    let intake_rel_path = format!("claims-work/{run_id}/intake.json");

    // Call 1/4: Read validated intake manifest from broker output store
    let (st1, intake_resp) = http_post_json(
        &format!("{broker_url}/v1/artifacts/read-text"),
        &json!({ "scope": "output", "relPath": intake_rel_path }),
        Some(format!("{run_id}:extract:read-intake")),
    )?;
    if st1 != 200 {
        return Err(err_permanent(
            "READ_INTAKE_FAILED",
            format!("broker returned HTTP {st1} reading {intake_rel_path}"),
            Some(intake_resp),
        ));
    }
    let intake_content = intake_resp
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("{}");
    let intake_val: Value = serde_json::from_str(intake_content)
        .map_err(|e| err_permanent("INVALID_INTAKE_JSON", e.to_string(), None))?;

    let claims_by_id = intake_val
        .get("claimsById")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            err_permanent(
                "INVALID_INTAKE_MANIFEST",
                "intake.json missing claimsById map",
                None,
            )
        })?;

    let raw_shard = ctx
        .metadata
        .shard
        .as_deref()
        .or_else(|| extract_config_str(payload, options, "claimId"))
        .unwrap_or("default");

    let claim_id = if claims_by_id.contains_key(raw_shard) {
        raw_shard.to_string()
    } else if let Some(first_id) = intake_val
        .get("claimIds")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_str)
    {
        if raw_shard == "default" || raw_shard == "default-shard" {
            first_id.to_string()
        } else {
            return Err(err_invalid(
                "UNKNOWN_CLAIM_SHARD",
                format!("shard '{raw_shard}' not found in validated intake manifest"),
                None,
            ));
        }
    } else {
        return Err(err_invalid(
            "UNKNOWN_CLAIM_SHARD",
            format!("no claims available in intake manifest for shard '{raw_shard}'"),
            None,
        ));
    };

    let bundle = &claims_by_id[&claim_id];
    let claim = &bundle["claim"];
    let policy = &bundle["policy"];

    let claimed_amount_cents = claim
        .get("claimedAmountCents")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let instrument_model = claim
        .get("instrumentModel")
        .and_then(Value::as_str)
        .unwrap_or("MS-9000");
    let policy_id = claim
        .get("policyId")
        .and_then(Value::as_str)
        .unwrap_or("UNKNOWN");

    let (repair_invoice_path, missing_evidence, mut doc_refs) = inspect_claim_documents(claim);

    // Call 2/4 (conditional): Read repair_invoice JSON when present to capture exact invoice amount
    let mut invoice_amount_cents: Option<u64> = None;
    let mut invoice_number: Option<String> = None;
    let mut invoice_parts_verified: Option<bool> = None;

    if let Some(ref inv_path) = repair_invoice_path {
        let (st2, inv_resp) = http_post_json(
            &format!("{broker_url}/v1/artifacts/read-text"),
            &json!({ "scope": "dataset", "relPath": inv_path }),
            Some(format!("{run_id}:{claim_id}:read-invoice")),
        )?;
        if st2 != 200 {
            return Err(err_permanent(
                "READ_INVOICE_FAILED",
                format!("broker returned HTTP {st2} reading {inv_path}"),
                Some(inv_resp),
            ));
        }
        let inv_text = inv_resp
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("");
        let (amt, inv_no, verified, digest) =
            parse_repair_invoice(inv_text).map_err(|e| err_invalid("INVALID_INVOICE_JSON", e, None))?;
        invoice_amount_cents = Some(amt);
        invoice_number = Some(inv_no);
        invoice_parts_verified = Some(verified);
        for d in &mut doc_refs {
            if d.get("kind").and_then(Value::as_str) == Some("repair_invoice") {
                d["sha256"] = Value::String(digest.clone());
            }
        }
    }

    // Call 3/4: Advisory LLM extraction via host capability broker.
    // Attempt 1 uses canonical key `{runId}:{claimId}:extract` so duplicate replays hit the
    // broker's idempotency cache; retries (`attempt > 1`) after a transient 503/429 use a
    // distinct attempt-scoped key so the broker's atomic budget ledger issues a fresh reservation
    // after the prior failed attempt released its reservation.
    let llm_idem_key = if ctx.metadata.attempt <= 1 {
        format!("{run_id}:{claim_id}:extract")
    } else {
        format!("{run_id}:{claim_id}:extract:a{}", ctx.metadata.attempt)
    };

    let doc_kind = if repair_invoice_path.is_some() {
        "repair_invoice"
    } else {
        "incident_report"
    };
    let extracted_hint_amount = invoice_amount_cents.unwrap_or(claimed_amount_cents);

    let (st3, llm_resp) = http_post_json(
        &format!("{broker_url}/v1/llm/invoke"),
        &json!({
            "provider": provider,
            "model": model,
            "taskDomain": "claims_extract",
            "prompt": format!(
                "Advisory structured document extraction for synthetic claim {claim_id} ({instrument_model}, docKind={doc_kind}). Extract factual amounts only; do NOT make binding payout decisions."
            ),
            "systemPrompt": "Advisory document extraction assistant. Output structured factual fields only; deterministic policy rules and human adjusters hold exclusive decision authority.",
            "iteration": ctx.metadata.attempt,
            "idempotencyKey": llm_idem_key,
            "correlationId": ctx.metadata.correlation_id,
            "maxOutputTokens": 256,
            "context": {
                "docKind": doc_kind,
                "instrumentModel": instrument_model,
                "extractedAmountCents": extracted_hint_amount,
            }
        }),
        Some(llm_idem_key.clone()),
    )?;

    if st3 == 402 {
        let msg = llm_resp
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("claim LLM extraction budget exhausted")
            .to_string();
        let _ = host::emit_log(
            LogLevel::Warn,
            "claims extraction denied by budget limit",
            Some(
                &json!({
                    "runId": run_id,
                    "claimId": claim_id,
                    "code": "BUDGET_EXHAUSTED",
                })
                .to_string(),
            ),
        );
        return Err(err_permanent("BUDGET_EXHAUSTED", msg, Some(llm_resp)));
    }
    if st3 == 429 || st3 == 503 || st3 == 504 {
        let code = llm_resp
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("LLM_TRANSIENT_ERROR")
            .to_string();
        let msg = llm_resp
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("transient LLM extraction failure")
            .to_string();
        let retry_after = llm_resp.get("retryAfterMs").and_then(Value::as_u64);
        let _ = host::emit_log(
            LogLevel::Warn,
            "transient LLM extraction error; scheduling workflow retry",
            Some(
                &json!({
                    "runId": run_id,
                    "claimId": claim_id,
                    "httpStatus": st3,
                    "attempt": ctx.metadata.attempt,
                    "code": code,
                })
                .to_string(),
            ),
        );
        return Err(err_retryable(&code, msg, retry_after, Some(llm_resp)));
    }
    if st3 != 200 {
        return Err(err_permanent(
            "LLM_EXTRACTION_FAILED",
            format!("broker returned HTTP {st3} from /v1/llm/invoke"),
            Some(llm_resp),
        ));
    }

    let extracted_rel_path = format!("claims-work/{run_id}/extracted/{claim_id}.json");
    let extracted_record = json!({
        "schemaVersion": 1,
        "runId": run_id,
        "claimId": claim_id,
        "policyId": policy_id,
        "incidentDate": claim.get("incidentDate").cloned().unwrap_or(Value::Null),
        "instrumentModel": instrument_model,
        "claimedAmountCents": claimed_amount_cents,
        "invoiceAmountCents": invoice_amount_cents,
        "invoiceNumber": invoice_number,
        "invoicePartsVerified": invoice_parts_verified,
        "missingEvidence": missing_evidence,
        "docRefs": doc_refs,
        "policy": policy,
        "llmExtraction": {
            "provider": llm_resp.get("provider").cloned().unwrap_or(Value::Null),
            "model": llm_resp.get("model").cloned().unwrap_or(Value::Null),
            "mode": llm_resp.get("mode").cloned().unwrap_or(Value::Null),
            "responseId": llm_resp.get("responseId").cloned().unwrap_or(Value::Null),
            "idempotencyCacheHit": llm_resp.get("idempotencyCacheHit").cloned().unwrap_or(json!(false)),
            "structuredOutput": llm_resp.get("structuredOutput").cloned().unwrap_or(Value::Null),
            "usage": llm_resp.get("usage").cloned().unwrap_or(Value::Null),
            "advisoryOnly": true,
        },
        "advisoryOnly": true,
        "llmMadeBindingDecision": false,
        "extractedAtLogicalMs": ctx.metadata.logical_timestamp_ms,
        "extractedAttempt": ctx.metadata.attempt,
    });

    // Call 4/4: Write extracted evidence record for TypeScript WASM policy engine fan-in
    let (st4, write_resp) = http_post_json(
        &format!("{broker_url}/v1/artifacts/write-json"),
        &json!({ "relPath": extracted_rel_path, "data": extracted_record }),
        Some(format!("{run_id}:{claim_id}:write-extracted")),
    )?;
    if st4 != 200 {
        return Err(err_permanent(
            "WRITE_EXTRACTED_FAILED",
            format!("broker returned HTTP {st4} writing {extracted_rel_path}"),
            Some(write_resp),
        ));
    }

    let _ = host::emit_log(
        LogLevel::Info,
        "claim documents extracted (advisory only)",
        Some(
            &json!({
                "runId": run_id,
                "claimId": claim_id,
                "policyRef": redact_policy_id(policy_id),
                "missingEvidenceCount": missing_evidence.len(),
                "hasInvoice": invoice_amount_cents.is_some(),
                "advisoryOnly": true,
                "attempt": ctx.metadata.attempt,
            })
            .to_string(),
        ),
    );

    let mut out = json!({
        "brokerUrl": broker_url,
        "runId": run_id,
        "claimId": claim_id,
        "adjusterGateId": adjuster_gate_id,
        "evidenceGateId": evidence_gate_id,
        "enforceEvidenceGate": enforce_evidence_gate,
        "extractedPath": extracted_rel_path,
        "extractedSha256": write_resp.get("sha256").cloned().unwrap_or(Value::Null),
        "missingEvidence": missing_evidence,
        "advisoryOnly": true,
        "llmMadeBindingDecision": false,
    });
    if !adjuster_adapter_cfg.is_null() {
        out["adjusterAdapterConfig"] = adjuster_adapter_cfg;
    }

    Ok(HandlerOutcome {
        outcome: "completed".to_string(),
        output_pointer: Some(extracted_rel_path),
        payload_json: Some(out.to_string()),
        context_mutations_json: None,
        async_continuation: None,
    })
}

fn handle_assemble_audit_package(
    ctx: &InvocationContext,
    payload: &Value,
    options: &Value,
) -> Result<HandlerOutcome, HandlerError> {
    let broker_url = extract_config_str(payload, options, "brokerUrl")
        .ok_or_else(|| err_invalid("MISSING_BROKER_URL", "brokerUrl is required", None))?
        .trim_end_matches('/');

    let run_id = extract_config_str(payload, options, "runId")
        .map(str::to_string)
        .unwrap_or_else(|| sanitize_gate_token(&ctx.metadata.execution_id));

    let adjuster_gate_id = extract_config_str(payload, options, "adjusterGateId")
        .map(str::to_string)
        .unwrap_or_else(|| format!("adjuster-{}", sanitize_gate_token(&run_id)));

    // Call 1/4: Verify human adjuster decision fail-closed via host broker
    let (st1, approval_resp) = http_get_json(
        &format!("{broker_url}/v1/approvals/status?gateId={adjuster_gate_id}"),
        Some(format!("{run_id}:audit:check-adjuster")),
    )?;
    if st1 != 200 {
        return Err(err_permanent(
            "APPROVAL_STATUS_FAILED",
            format!("broker returned HTTP {st1} checking adjuster gate '{adjuster_gate_id}'"),
            Some(approval_resp),
        ));
    }

    if approval_resp.get("found").and_then(Value::as_bool) != Some(true) {
        let _ = host::emit_log(
            LogLevel::Warn,
            "audit assembly halted: human adjuster approval required",
            Some(
                &json!({
                    "runId": run_id,
                    "adjusterGateId": adjuster_gate_id,
                    "code": "ADJUSTER_APPROVAL_REQUIRED",
                })
                .to_string(),
            ),
        );
        return Err(err_permanent(
            "ADJUSTER_APPROVAL_REQUIRED",
            format!(
                "human adjuster decision required for gate '{adjuster_gate_id}' before finalizing audit package"
            ),
            Some(json!({ "adjusterGateId": adjuster_gate_id })),
        ));
    }

    // Call 2/4: Read deterministic policy assessments produced by TypeScript WASM guest
    let assessments_rel_path = format!("claims-work/{run_id}/policy-assessments.json");
    let (st2, assess_resp) = http_post_json(
        &format!("{broker_url}/v1/artifacts/read-text"),
        &json!({ "scope": "output", "relPath": assessments_rel_path }),
        Some(format!("{run_id}:audit:read-assessments")),
    )?;
    if st2 != 200 {
        return Err(err_permanent(
            "READ_ASSESSMENTS_FAILED",
            format!("broker returned HTTP {st2} reading {assessments_rel_path}"),
            Some(assess_resp),
        ));
    }
    let assess_text = assess_resp
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("{}");
    let policy_assessments: Value = serde_json::from_str(assess_text)
        .map_err(|e| err_permanent("INVALID_ASSESSMENTS_JSON", e.to_string(), None))?;

    let summary = assemble_completion_summary(
        &run_id,
        &adjuster_gate_id,
        ctx.metadata.logical_timestamp_ms,
        &approval_resp,
        &policy_assessments,
    )
    .map_err(|(code, msg)| err_permanent(&code, msg, None))?;

    // Call 3/4: Commit final auditable claims-completion-summary.json
    let summary_rel_path = "claims-completion-summary.json";
    let (st3, write_resp) = http_post_json(
        &format!("{broker_url}/v1/artifacts/write-json"),
        &json!({ "relPath": summary_rel_path, "data": summary }),
        Some(format!("{run_id}:audit:write-summary")),
    )?;
    if st3 != 200 {
        return Err(err_permanent(
            "WRITE_SUMMARY_FAILED",
            format!("broker returned HTTP {st3} writing {summary_rel_path}"),
            Some(write_resp),
        ));
    }

    let _ = host::emit_log(
        LogLevel::Info,
        "claims audit package assembled",
        Some(
            &json!({
                "runId": run_id,
                "adjusterGateId": adjuster_gate_id,
                "adjusterDecision": summary["adjusterDecision"],
                "payoutPackageApproved": summary["payoutPackageApproved"],
                "processedCount": summary["processedCount"],
                "llmMadeBindingDecision": false,
            })
            .to_string(),
        ),
    );

    Ok(HandlerOutcome {
        outcome: "completed".to_string(),
        output_pointer: Some(summary_rel_path.to_string()),
        payload_json: Some(
            json!({
                "runId": run_id,
                "summaryPath": summary_rel_path,
                "summarySha256": write_resp.get("sha256").cloned().unwrap_or(Value::Null),
                "adjusterDecision": summary["adjusterDecision"],
                "payoutPackageApproved": summary["payoutPackageApproved"],
                "processedCount": summary["processedCount"],
                "llmMadeBindingDecision": false,
            })
            .to_string(),
        ),
        context_mutations_json: None,
        async_continuation: None,
    })
}

impl Guest for ClaimsRustHandler {
    fn handle(ctx: InvocationContext) -> Result<HandlerOutcome, HandlerError> {
        let options: Value = serde_json::from_str(&ctx.options_json).unwrap_or_else(|_| json!({}));
        let payload: Value = ctx
            .payload_json
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!({}));

        let stage = resolve_stage(&ctx.metadata.phase, &options);
        match stage {
            "intake-and-validate" => handle_intake(&ctx, &payload, &options),
            "prepare-extraction" => handle_prepare_extraction(&ctx, &payload, &options),
            "record-extraction" => handle_record_extraction(&ctx, &payload, &options),
            "extract-documents" => handle_extract_documents(&ctx, &payload, &options),
            "assemble-audit-package" => handle_assemble_audit_package(&ctx, &payload, &options),
            other => Err(err_invalid(
                "UNKNOWN_CLAIMS_STAGE",
                format!("unsupported Rust claims stage '{other}'"),
                None,
            )),
        }
    }
}

export!(ClaimsRustHandler);

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_policies() -> String {
        json!([
            {
                "policyId": "POL-MS-00001",
                "insuredEntity": "Zurich Cryo-Analytics Lab (Synthetic)",
                "coveredInstrumentModel": "MS-9000",
                "coverageLimitCents": 18500000,
                "deductibleCents": 500000,
                "active": true,
                "effectiveFrom": "2026-01-01",
                "effectiveUntil": "2026-12-31"
            }
        ])
        .to_string()
    }

    fn sample_claims_jsonl() -> String {
        json!({
            "claimId": "CLM-2026-00001",
            "policyId": "POL-MS-00001",
            "claimant": "Zurich Cryo-Analytics Lab (Synthetic)",
            "incidentDate": "2026-11-04",
            "instrumentModel": "MS-9000",
            "claimedAmountCents": 4625000,
            "documents": [
                {"docId": "CLM-2026-00001-D1", "kind": "incident_report", "path": "claims/documents/CLM-2026-00001/incident_report.txt"},
                {"docId": "CLM-2026-00001-D2", "kind": "repair_invoice", "path": "claims/documents/CLM-2026-00001/repair_invoice.json"},
                {"docId": "CLM-2026-00001-D3", "kind": "inspection_certificate", "path": "claims/documents/CLM-2026-00001/inspection_cert.pdf"}
            ]
        })
        .to_string()
    }

    #[test]
    fn intake_validates_fields_and_strips_raw_claimant_name() {
        let (manifest, ids) = validate_and_build_intake(
            &sample_claims_jsonl(),
            &sample_policies(),
            Some(&["CLM-2026-00001".to_string()]),
            "run-1",
            1_764_756_000_000,
        )
        .expect("valid intake");
        assert_eq!(ids, vec!["CLM-2026-00001"]);
        assert_eq!(manifest["validatedCount"], 1);
        assert!(manifest["claimsById"]["CLM-2026-00001"]["claim"]["claimant"].is_null());
    }

    #[test]
    fn intake_rejects_zero_claimed_amount() {
        let bad = json!({
            "claimId": "CLM-BAD-1",
            "policyId": "POL-MS-00001",
            "incidentDate": "2026-11-04",
            "claimedAmountCents": 0,
            "documents": []
        })
        .to_string();
        let (code, _) =
            validate_and_build_intake(&bad, &sample_policies(), None, "run-bad", 1).unwrap_err();
        assert_eq!(code, "INVALID_CLAIM_INTAKE");
    }

    #[test]
    fn document_inspector_detects_missing_repair_invoice() {
        let claim = json!({
            "claimId": "CLM-2026-00002",
            "documents": [
                {"docId": "D1", "kind": "incident_report", "path": "a.txt"},
                {"docId": "D3", "kind": "inspection_certificate", "path": "c.pdf"}
            ]
        });
        let (inv_path, missing, refs) = inspect_claim_documents(&claim);
        assert!(inv_path.is_none());
        assert_eq!(missing, vec!["repair_invoice"]);
        assert_eq!(refs.len(), 2);
    }

    #[test]
    fn audit_assembly_fails_closed_without_adjuster_decision() {
        let approval = json!({ "found": false, "gateId": "adj-1" });
        let assessments = json!({ "assessments": [{ "claimId": "CLM-2026-00001" }] });
        let (code, _) =
            assemble_completion_summary("run-1", "adj-1", 100, &approval, &assessments)
                .unwrap_err();
        assert_eq!(code, "ADJUSTER_APPROVAL_REQUIRED");
    }

    #[test]
    fn audit_assembly_prevents_payout_on_cancel_and_timeout_escalation() {
        let assessments = json!({
            "assessments": [{
                "claimId": "CLM-2026-00001",
                "policyId": "POL-MS-00001",
                "ruleOutcome": "eligible_for_adjuster_approval",
                "recommendedPayoutCents": 4125000,
                "claimedAmountCents": 4625000,
                "coverageLimitCents": 18500000,
                "deductibleCents": 500000,
            }]
        });

        for (decision, expected_disp) in [
            ("cancelled", "cancelled_no_payout"),
            ("escalated_timeout", "escalated_timeout"),
            ("rejected", "rejected_by_adjuster"),
        ] {
            let approval = json!({
                "found": true,
                "duplicatesRejected": 0,
                "record": {
                    "gateId": "adj-1",
                    "decision": decision,
                    "actor": "adjuster-01",
                    "callbackId": "cb-1",
                    "deliveryCount": 1,
                    "payload": {}
                }
            });
            let out = assemble_completion_summary("run-1", "adj-1", 100, &approval, &assessments)
                .expect("summary");
            assert_eq!(out["payoutPackageApproved"], false);
            assert_eq!(out["llmMadeBindingDecision"], false);
            let item = &out["processedClaims"][0];
            assert_eq!(item["llmMadeBindingDecision"], false);
            assert_eq!(item["payoutAuthorized"], false);
            assert_eq!(item["authorizedPayoutCents"], 0);
            assert_eq!(item["recommendedPayoutCents"], 4125000);
            assert_eq!(item["finalDisposition"], expected_disp);
        }
    }

    #[test]
    fn policy_redaction_never_exposes_full_policy_id() {
        assert_eq!(redact_policy_id("POL-MS-00001"), "POL-***-0001");
        assert_eq!(redact_policy_id("P1"), "[REDACTED_POLICY]");
    }
}
