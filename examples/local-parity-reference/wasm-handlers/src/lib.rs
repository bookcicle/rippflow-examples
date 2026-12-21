//! Portable WASI 0.2 Component Model (`rippflow:handler@1.0.0`, `wasm-micro`) business handlers
//! for all 7 `RF-LOCAL-PARITY-01` Section 22 reference workflows.
//!
//! 100% offline-deterministic: requires zero paid API keys, zero network connectivity, and zero
//! AWS credentials while exercising retries, rework, compensation, approvals, budgets, pacing,
//! multi-shard fan-out/fan-in, and replay-safe idempotency.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuestErrorKind {
    Retryable,
    Permanent,
    InvalidInput,
}

#[derive(Clone, Debug)]
pub struct GuestFailure {
    pub kind: GuestErrorKind,
    pub code: String,
    pub message: String,
    pub retry_after_ms: Option<u64>,
}

pub struct GuestInvocation<'a> {
    pub tenant_id: &'a str,
    pub execution_id: &'a str,
    pub workflow_name: &'a str,
    pub phase: &'a str,
    pub service: &'a str,
    pub shard: Option<&'a str>,
    pub loop_count: u32,
    pub attempt: u32,
    pub is_replay: bool,
    pub options: &'a Value,
    pub payload: &'a Value,
}

fn deterministic_digest(tag: &str, a: &str, b: &str) -> String {
    let mut h = Sha256::new();
    h.update(tag.as_bytes());
    h.update(b":");
    h.update(a.as_bytes());
    h.update(b":");
    h.update(b.as_bytes());
    hex::encode(&h.finalize()[..8])
}

fn merged_field<'a>(inv: &'a GuestInvocation<'a>, key: &str) -> Option<&'a Value> {
    inv.payload.get(key).or_else(|| inv.options.get(key))
}

pub fn dispatch_reference_handler(
    inv: &GuestInvocation<'_>,
) -> Result<(String, Value), GuestFailure> {
    // Support deterministic offline fault-injection flags in input/options for negative & retry tests
    if merged_field(inv, "forcePermanentErrorPhase")
        .and_then(Value::as_str)
        .is_some_and(|p| p == inv.phase || p == inv.service)
    {
        return Err(GuestFailure {
            kind: GuestErrorKind::Permanent,
            code: "BUSINESS_VALIDATION_FAILED".into(),
            message: format!("Permanent validation error requested on phase '{}'", inv.phase),
            retry_after_ms: None,
        });
    }
    if inv.attempt == 1
        && merged_field(inv, "simulateTransientFailurePhase")
            .and_then(Value::as_str)
            .is_some_and(|p| p == inv.phase || p == inv.service)
    {
        return Err(GuestFailure {
            kind: GuestErrorKind::Retryable,
            code: "PROVIDER_HTTP_429_THROTTLED".into(),
            message: format!(
                "Simulated transient upstream 429 on phase '{}' attempt 1",
                inv.phase
            ),
            retry_after_ms: Some(50),
        });
    }

    match inv.service {
        // =====================================================================
        // Example 1: Invoice Processing
        // =====================================================================
        "invoice.extract" => {
            let invoice_id = merged_field(inv, "invoiceId")
                .and_then(Value::as_str)
                .unwrap_or("INV-2026-1042");
            let vendor = merged_field(inv, "vendor")
                .and_then(Value::as_str)
                .unwrap_or("Acme Cloud Robotics");
            let amount_usd = merged_field(inv, "amountUsd")
                .and_then(Value::as_f64)
                .unwrap_or(14_500.0);
            let is_duplicate = merged_field(inv, "isDuplicateInvoice")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let fp = deterministic_digest("invoice-fp", inv.tenant_id, invoice_id);
            let outcome = if is_duplicate {
                "duplicate"
            } else {
                "completed"
            };
            Ok((
                outcome.into(),
                json!({
                    "invoiceId": invoice_id,
                    "vendor": vendor,
                    "amountUsd": amount_usd,
                    "fingerprint": fp,
                    "duplicateDetected": is_duplicate,
                }),
            ))
        }
        "invoice.enrich_ai" => {
            let invoice_id = merged_field(inv, "invoiceId")
                .and_then(Value::as_str)
                .unwrap_or("INV-2026-1042");
            let amount_usd = merged_field(inv, "amountUsd")
                .and_then(Value::as_f64)
                .unwrap_or(14_500.0);
            let gl_code = if inv.loop_count > 0 {
                "6210-CAPEX-VERIFIED"
            } else {
                "6200-OPEX-PROVISIONAL"
            };
            Ok((
                "completed".into(),
                json!({
                    "invoiceId": invoice_id,
                    "amountUsd": amount_usd,
                    "glAccount": gl_code,
                    "enrichmentLoop": inv.loop_count,
                    "simulatedTokensInput": 420,
                    "simulatedModelCostUsd": "0.04",
                }),
            ))
        }
        "invoice.triage" => {
            let amount_usd = merged_field(inv, "amountUsd")
                .and_then(Value::as_f64)
                .unwrap_or(14_500.0);
            let needs_rework = inv.loop_count == 0
                && merged_field(inv, "requireGlCorrectionFirstPass")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            if needs_rework {
                Ok((
                    "needs_correction".into(),
                    json!({
                        "invoiceId": merged_field(inv, "invoiceId"),
                        "amountUsd": amount_usd,
                        "reworkReason": "Reclassify provisional OPEX GL account to CAPEX",
                    }),
                ))
            } else if amount_usd >= 10_000.0 {
                Ok((
                    "requires_approval".into(),
                    json!({
                        "invoiceId": merged_field(inv, "invoiceId"),
                        "amountUsd": amount_usd,
                        "glAccount": merged_field(inv, "glAccount"),
                        "thresholdUsd": 10_000.0,
                    }),
                ))
            } else {
                Ok((
                    "auto_approved".into(),
                    json!({
                        "invoiceId": merged_field(inv, "invoiceId"),
                        "amountUsd": amount_usd,
                        "glAccount": merged_field(inv, "glAccount"),
                    }),
                ))
            }
        }
        "invoice.disburse_payment" => {
            let invoice_id = merged_field(inv, "invoiceId")
                .and_then(Value::as_str)
                .unwrap_or("INV-2026-1042");
            let payment_receipt = deterministic_digest("pay-rcpt", inv.tenant_id, inv.execution_id);
            Ok((
                "completed".into(),
                json!({
                    "status": "PAID",
                    "invoiceId": invoice_id,
                    "paymentReceiptId": format!("pay_{payment_receipt}"),
                    "idempotentSideEffectProtected": true,
                    "approvalContext": inv.payload.get("approval"),
                }),
            ))
        }
        "invoice.reject_or_quarantine" => Ok((
            "completed".into(),
            json!({
                "status": "REJECTED_NO_PAYMENT",
                "invoiceId": merged_field(inv, "invoiceId"),
                "paymentDisbursed": false,
            }),
        )),

        // =====================================================================
        // Example 2: Insurance Claims
        // =====================================================================
        "claims.validate_documents" => {
            let claim_id = merged_field(inv, "claimId")
                .and_then(Value::as_str)
                .unwrap_or("CLM-2026-8801");
            Ok((
                "completed".into(),
                json!({
                    "claimId": claim_id,
                    "documentsValid": true,
                    "policyActive": true,
                }),
            ))
        }
        "claims.assess_damage" => Ok((
            "completed".into(),
            json!({
                "shard": inv.shard.unwrap_or("vehicle-front"),
                "estimatedRepairUsd": 4_250,
                "assessmentLoop": inv.loop_count,
            }),
        )),
        "claims.assess_fraud" => Ok((
            "completed".into(),
            json!({
                "fraudRiskScore": 12,
                "flagged": false,
            }),
        )),
        "claims.adjudicate" => {
            let escalate = merged_field(inv, "escalateToAdjuster")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let rework = inv.loop_count == 0
                && merged_field(inv, "reassessDamageOnce")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            if rework {
                Ok((
                    "reassess".into(),
                    json!({ "reason": "Request secondary damage calibration" }),
                ))
            } else if escalate {
                Ok((
                    "escalate".into(),
                    json!({ "escalationQueue": "senior-adjuster" }),
                ))
            } else {
                Ok((
                    "settle".into(),
                    json!({ "approvedPayoutUsd": 4_250, "status": "READY_FOR_PAYOUT" }),
                ))
            }
        }
        "claims.finalize" => Ok((
            "completed".into(),
            json!({
                "status": "CLAIM_SETTLED",
                "payoutReceipt": format!("clm_{}", deterministic_digest("clm", inv.tenant_id, inv.execution_id)),
                "finalLoop": inv.loop_count,
            }),
        )),
        "claims.human_escalation" => Ok((
            "completed".into(),
            json!({
                "status": "ESCALATED_TO_HUMAN_ADJUSTER",
                "finalLoop": inv.loop_count,
            }),
        )),

        // =====================================================================
        // Example 3: Legal Document Review
        // =====================================================================
        "legal.classify_clauses" => {
            let doc_id = merged_field(inv, "documentId")
                .and_then(Value::as_str)
                .unwrap_or("MSA-2026-019");
            let doc_ver = merged_field(inv, "documentRevision")
                .and_then(Value::as_str)
                .unwrap_or("rev-3");
            Ok((
                "completed".into(),
                json!({
                    "documentId": doc_id,
                    "documentRevision": doc_ver,
                    "containsIndemnityCapException": true,
                    "sensitiveDataRedacted": true,
                    "classification": "HIGH_SENSITIVITY_COUNSEL_REQUIRED",
                }),
            ))
        }
        "legal.finalize_review" => Ok((
            "completed".into(),
            json!({
                "status": "COUNSEL_APPROVED",
                "certificateDigest": deterministic_digest("legal-cert", inv.tenant_id, inv.execution_id),
                "reviewerDecision": inv.payload.get("approval"),
            }),
        )),
        "legal.record_rejection" => Ok((
            "completed".into(),
            json!({
                "status": "COUNSEL_REJECTED",
                "auditRecorded": true,
            }),
        )),

        // =====================================================================
        // Example 4: AI Enrichment Pipeline
        // =====================================================================
        "ai.prepare_records" => Ok((
            "completed".into(),
            json!({
                "datasetId": merged_field(inv, "datasetId").and_then(Value::as_str).unwrap_or("ds-enterprise-leads"),
                "prepared": true,
            }),
        )),
        "ai.enrich_primary" => {
            if merged_field(inv, "exhaustPrimaryProvider")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return Err(GuestFailure {
                    kind: GuestErrorKind::Retryable,
                    code: "PRIMARY_PROVIDER_OUTAGE_503".into(),
                    message: "Primary AI provider unavailable across retry budget".into(),
                    retry_after_ms: Some(25),
                });
            }
            Ok((
                "completed".into(),
                json!({
                    "provider": "synthetic-llm-primary",
                    "shard": inv.shard.unwrap_or("record-0"),
                    "embeddingDim": 16,
                }),
            ))
        }
        "ai.enrich_fallback" => Ok((
            "completed".into(),
            json!({
                "provider": "synthetic-llm-fallback",
                "degradedRecovery": true,
            }),
        )),
        "ai.publish_index" => Ok((
            "completed".into(),
            json!({
                "status": "ENRICHMENT_INDEX_COMMITTED",
                "executionId": inv.execution_id,
            }),
        )),

        // =====================================================================
        // Example 5: Customer Onboarding
        // =====================================================================
        "onboarding.provision_workspace" => Ok((
            "completed".into(),
            json!({
                "customerId": merged_field(inv, "customerId").and_then(Value::as_str).unwrap_or("cust-409"),
                "workspaceProvisioned": true,
                "provisionalId": deterministic_digest("ws", inv.tenant_id, inv.execution_id),
            }),
        )),
        "onboarding.verify_kyc" => {
            if merged_field(inv, "kycVerificationFails")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return Err(GuestFailure {
                    kind: GuestErrorKind::Permanent,
                    code: "KYC_SANCTIONS_CHECK_FAILED".into(),
                    message: "KYC verification failed; compensate provisional workspace".into(),
                    retry_after_ms: None,
                });
            }
            Ok((
                "completed".into(),
                json!({
                    "kycStatus": "VERIFIED",
                }),
            ))
        }
        "onboarding.compensate_workspace" => Ok((
            "completed".into(),
            json!({
                "status": "ROLLED_BACK_COMPENSATED",
                "workspaceDeprovisioned": true,
            }),
        )),
        "onboarding.activate_account" => Ok((
            "completed".into(),
            json!({
                "status": "CUSTOMER_ACTIVE",
                "welcomeDispatched": true,
            }),
        )),

        // =====================================================================
        // Example 6: Recurring Operational Reporting
        // =====================================================================
        "reporting.open_window" => Ok((
            "completed".into(),
            json!({
                "reportWindow": merged_field(inv, "reportWindow").and_then(Value::as_str).unwrap_or("2026-12-20T00:00Z"),
                "scheduleSlotVerified": true,
            }),
        )),
        "reporting.collect_region" => {
            let region = inv.shard.unwrap_or("us-east");
            Ok((
                "completed".into(),
                json!({
                    "region": region,
                    "availabilityPct": 99.98,
                    "incidents": 0,
                }),
            ))
        }
        "reporting.publish_digest" => Ok((
            "completed".into(),
            json!({
                "status": "OPERATIONAL_REPORT_PUBLISHED",
                "digestId": deterministic_digest("ops-rep", inv.tenant_id, inv.execution_id),
            }),
        )),

        // =====================================================================
        // Example 7: Production-Scale Simulation Baseline Handler
        // =====================================================================
        "scale.ingest" => Ok((
            "completed".into(),
            json!({
                "tenant": inv.tenant_id,
                "admitted": true,
            }),
        )),
        "scale.transform" => Ok((
            "completed".into(),
            json!({
                "tenant": inv.tenant_id,
                "transformed": true,
            }),
        )),
        "scale.commit" => Ok((
            "completed".into(),
            json!({
                "status": "COMPLETED",
                "tenant": inv.tenant_id,
                "executionId": inv.execution_id,
            }),
        )),

        other => Err(GuestFailure {
            kind: GuestErrorKind::InvalidInput,
            code: "UNKNOWN_REFERENCE_SERVICE".into(),
            message: format!("Unrecognized reference handler service '{other}'"),
            retry_after_ms: None,
        }),
    }
}

#[cfg(target_arch = "wasm32")]
mod wasm_guest {
    wit_bindgen::generate!({
        path: "wit/rippflow-handler-1.0.0.wit",
        world: "rippflow-handler",
    });

    use crate::{dispatch_reference_handler, GuestErrorKind, GuestInvocation};
    use exports::rippflow::handler::guest::Guest;
    use rippflow::handler::host;
    use rippflow::handler::types::{
        ErrorKind, HandlerError, HandlerOutcome, InvocationContext, LogLevel,
    };
    use serde_json::{json, Value};

    struct LocalParityReferenceGuest;

    impl Guest for LocalParityReferenceGuest {
        fn handle(ctx: InvocationContext) -> Result<HandlerOutcome, HandlerError> {
            let options: Value =
                serde_json::from_str(&ctx.options_json).unwrap_or_else(|_| json!({}));
            let payload: Value = ctx
                .payload_json
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_else(|| json!({}));

            let _ = host::emit_log(
                LogLevel::Info,
                &format!(
                    "executing portable reference service '{}' (phase='{}', loop={}, attempt={})",
                    ctx.metadata.service,
                    ctx.metadata.phase,
                    ctx.metadata.loop_count,
                    ctx.metadata.attempt
                ),
                None,
            );

            let inv = GuestInvocation {
                tenant_id: &ctx.metadata.tenant_id,
                execution_id: &ctx.metadata.execution_id,
                workflow_name: &ctx.metadata.workflow_name,
                phase: &ctx.metadata.phase,
                service: &ctx.metadata.service,
                shard: ctx.metadata.shard.as_deref(),
                loop_count: ctx.metadata.loop_count,
                attempt: ctx.metadata.attempt,
                is_replay: ctx.metadata.is_replay,
                options: &options,
                payload: &payload,
            };

            match dispatch_reference_handler(&inv) {
                Ok((outcome, out_json)) => Ok(HandlerOutcome {
                    outcome,
                    output_pointer: None,
                    payload_json: Some(out_json.to_string()),
                    context_mutations_json: None,
                    async_continuation: None,
                }),
                Err(fail) => Err(HandlerError {
                    kind: match fail.kind {
                        GuestErrorKind::Retryable => ErrorKind::Retryable,
                        GuestErrorKind::Permanent => ErrorKind::Permanent,
                        GuestErrorKind::InvalidInput => ErrorKind::InvalidInput,
                    },
                    code: fail.code,
                    message: fail.message,
                    retry_after_ms: fail.retry_after_ms,
                    details_json: None,
                }),
            }
        }
    }

    export!(LocalParityReferenceGuest);
}
