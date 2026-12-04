//! Shared LLM provider abstraction for the AI-enabled Rippflow WASM reference applications.
//!
//! - Deterministic mock provider is ALWAYS the default for local dev & CI (zero paid keys,
//!   zero outbound calls, never auto-enabled by credentials in the environment).
//! - Explicit per-run live mode (`--llm-mode live`) supports Amazon Bedrock (AWS SSO / default
//!   credential chain + SigV4), Google Gemini, and OpenAI host-side inside `rf-broker`, with
//!   hard request/token/spend ceilings, at most one retry per logical call, fail-closed startup
//!   validation, and zero silent fallback to mock.

pub mod live;

pub use live::{
    LiveLlmConfig, LiveLlmRuntime, LiveProviderKind, LlmExecutionMode, ResolvedLlmSummary,
};

use anyhow::{bail, Result};
use budget_accounting::{AtomicBudgetLedger, ReconcileRequest, ReleaseRequest, ReserveRequest};
use failure_injection::{FaultAction, FaultBoundary, FaultInjector};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPricing {
    pub provider: String,
    pub model: String,
    pub input_micro_usd_per_1k: u64,
    pub output_micro_usd_per_1k: u64,
    pub max_concurrency: usize,
    pub simulated_latency_ms: u64,
    pub quality_tier: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmRequest {
    pub provider: String,
    pub model: String,
    pub task_domain: String,
    pub prompt: String,
    #[serde(default)]
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub iteration: u32,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub correlation_id: Option<String>,
    #[serde(default)]
    pub max_output_tokens: Option<u64>,
    #[serde(default)]
    pub context: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub cost_micro_usd: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_measurement: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmResponse {
    pub provider: String,
    pub model: String,
    pub mode: String, // "deterministic_mock" vs "live_openai_compatible"
    pub response_id: String,
    pub idempotency_cache_hit: bool,
    pub latency_ms: u64,
    pub structured_output: Value,
    pub text: String,
    pub usage: LlmUsage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmErrorResponse {
    pub status: u16,
    pub code: String,
    pub retryable: bool,
    pub retry_after_ms: Option<u64>,
    pub unknown_billing_outcome: bool,
    pub message: String,
}

pub fn default_model_catalog() -> Vec<ModelPricing> {
    vec![
        ModelPricing {
            provider: "mock-alpha".into(),
            model: "meridian-fast-v1".into(),
            input_micro_usd_per_1k: 250,
            output_micro_usd_per_1k: 750,
            max_concurrency: 4,
            simulated_latency_ms: 18,
            quality_tier: 0.86,
        },
        ModelPricing {
            provider: "mock-beta".into(),
            model: "meridian-pro-v2".into(),
            input_micro_usd_per_1k: 1_500,
            output_micro_usd_per_1k: 4_500,
            max_concurrency: 2,
            simulated_latency_ms: 35,
            quality_tier: 0.96,
        },
        ModelPricing {
            provider: "mock-gamma".into(),
            model: "meridian-reasoner-v1".into(),
            input_micro_usd_per_1k: 3_000,
            output_micro_usd_per_1k: 9_000,
            max_concurrency: 2,
            simulated_latency_ms: 52,
            quality_tier: 0.99,
        },
    ]
}

struct ProviderState {
    catalog: BTreeMap<String, ModelPricing>,
    active_by_provider: BTreeMap<String, usize>,
    idempotency_cache: BTreeMap<String, LlmResponse>,
    total_fresh_calls: u64,
    total_cache_hits: u64,
    total_prompt_tokens: u64,
    total_completion_tokens: u64,
    total_tokens: u64,
    malformed_output_count: u64,
    halted_reason: Option<String>,
    call_log: Vec<Value>,
}

#[derive(Clone)]
pub struct DeterministicLlmBroker {
    state: Arc<Mutex<ProviderState>>,
    budget: Option<AtomicBudgetLedger>,
    faults: FaultInjector,
    live: Option<LiveLlmRuntime>,
    live_attempts_used: Arc<Mutex<u64>>,
}

impl DeterministicLlmBroker {
    pub fn new(budget: Option<AtomicBudgetLedger>, faults: FaultInjector) -> Self {
        let mut catalog = BTreeMap::new();
        for m in default_model_catalog() {
            catalog.insert(format!("{}:{}", m.provider, m.model), m);
        }
        Self {
            state: Arc::new(Mutex::new(ProviderState {
                catalog,
                active_by_provider: BTreeMap::new(),
                idempotency_cache: BTreeMap::new(),
                total_fresh_calls: 0,
                total_cache_hits: 0,
                total_prompt_tokens: 0,
                total_completion_tokens: 0,
                total_tokens: 0,
                malformed_output_count: 0,
                halted_reason: None,
                call_log: Vec::new(),
            })),
            budget,
            faults,
            live: None,
            live_attempts_used: Arc::new(Mutex::new(0)),
        }
    }

    pub fn new_with_live(
        budget: Option<AtomicBudgetLedger>,
        faults: FaultInjector,
        live_cfg: &LiveLlmConfig,
    ) -> Result<Self> {
        let mut broker = Self::new(budget, faults);
        if live_cfg.mode == LlmExecutionMode::Live {
            broker.live = Some(LiveLlmRuntime::validate_and_build(live_cfg)?);
        }
        Ok(broker)
    }

    pub fn is_live_enabled(&self) -> bool {
        self.live.is_some()
    }

    pub fn config_summary(&self) -> ResolvedLlmSummary {
        match &self.live {
            Some(rt) => rt.summary.clone(),
            None => ResolvedLlmSummary::mock_default(),
        }
    }

    pub fn set_swe_fixture_files(&self, files: BTreeMap<String, String>) {
        if let Some(ref rt) = self.live {
            rt.set_swe_fixture_files(files);
        }
    }

    /// Resolves the configured `(provider, model)` pair for a logical worker role (`"primary"` or `"reviewer"`).
    /// Keeps workflow definitions and WASM guests completely agnostic to mode and provider/model selection.
    pub fn resolve_role_target(&self, role: &str) -> std::result::Result<(String, String), LlmErrorResponse> {
        let is_reviewer = role.eq_ignore_ascii_case("reviewer");
        if let Some(ref rt) = self.live {
            if is_reviewer {
                match (rt.reviewer_provider, rt.reviewer_model.as_deref()) {
                    (Some(rp), Some(rm))
                        if !(rp == rt.primary_provider && rm == rt.primary_model) =>
                    {
                        Ok((rp.as_str().to_string(), rm.to_string()))
                    }
                    _ => Err(LlmErrorResponse {
                        status: 400,
                        code: "DISTINCT_REVIEWER_MODEL_REQUIRED".into(),
                        retryable: false,
                        retry_after_ms: None,
                        unknown_billing_outcome: false,
                        message: format!(
                            "live reviewer role requires an independent --reviewer-provider/--reviewer-model distinct from primary '{}:{}'",
                            rt.primary_provider.as_str(),
                            rt.primary_model
                        ),
                    }),
                }
            } else {
                Ok((rt.primary_provider.as_str().to_string(), rt.primary_model.clone()))
            }
        } else if is_reviewer {
            Ok(("mock-beta".to_string(), "meridian-pro-v2".to_string()))
        } else {
            Ok(("mock-alpha".to_string(), "meridian-fast-v1".to_string()))
        }
    }

    pub fn halted_reason(&self) -> Option<String> {
        self.state.lock().expect("llm state lock").halted_reason.clone()
    }

    pub fn halt(&self, reason: String) {
        self.state.lock().expect("llm state lock").halted_reason = Some(reason);
    }

    pub fn budget_snapshot(&self) -> Option<budget_accounting::BudgetSnapshot> {
        self.budget.as_ref().map(|b| b.snapshot())
    }

    pub async fn invoke_async(
        &self,
        req: &LlmRequest,
    ) -> std::result::Result<LlmResponse, LlmErrorResponse> {
        // Check idempotency cache first (both mock and live honor crash-recovery idempotency!)
        if let Some(ref idem) = req.idempotency_key {
            let mut g = self.state.lock().expect("llm state lock");
            if let Some(cached) = g.idempotency_cache.get(idem).cloned() {
                let mut hit = cached;
                hit.idempotency_cache_hit = true;
                g.total_cache_hits += 1;
                return Ok(hit);
            }
        }

        let Some(ref rt) = self.live else {
            // Mock mode: NEVER silently fake a response for a live provider request!
            if !req.provider.trim().starts_with("mock-") {
                return Err(LlmErrorResponse {
                    status: 403,
                    code: "LIVE_LLM_HOST_CAPABILITY_DENIED".into(),
                    retryable: false,
                    retry_after_ms: None,
                    unknown_billing_outcome: false,
                    message: format!(
                        "broker is running in deterministic mock mode; refusing live provider '{}:{}'. Restart explicitly with --llm-mode live",
                        req.provider, req.model
                    ),
                });
            }
            return self.invoke(req);
        };

        // Check halt latch (budget breach or unknown billing outcome halts all subsequent live calls!)
        {
            let g = self.state.lock().expect("llm state lock");
            if let Some(ref reason) = g.halted_reason {
                return Err(LlmErrorResponse {
                    status: 402,
                    code: "LIVE_LLM_HALTED".into(),
                    retryable: false,
                    retry_after_ms: None,
                    unknown_billing_outcome: false,
                    message: format!("live LLM submission halted: {reason}"),
                });
            }
        }

        // Validate target provider & model against explicit live configuration (never falls back to mock!)
        let (provider_kind, resolved_model) = rt.resolve_target_for_request(req)?;

        let op_id = req.idempotency_key.clone().unwrap_or_else(|| {
            let mut h = Sha256::new();
            h.update(provider_kind.as_str().as_bytes());
            h.update(resolved_model.as_bytes());
            h.update(req.prompt.as_bytes());
            h.update(req.iteration.to_le_bytes());
            format!("live-{}", &hex::encode(h.finalize())[..16])
        });

        // Per-attempt estimated spend guardrail reservation, hard request ceiling,
        // reconcile/release, and strict pre-acceptance-only retry are handled atomically
        // inside `execute_live_request` for every upstream attempt.
        let live_res = rt
            .execute_live_request(
                req,
                provider_kind,
                &resolved_model,
                &op_id,
                self.budget.as_ref(),
                &self.live_attempts_used,
            )
            .await;

        match live_res {
            Ok(out) => {
                let pt = out.prompt_tokens.unwrap_or(0);
                let ct = out.completion_tokens.unwrap_or(0);
                let tt = out.total_tokens.unwrap_or(pt + ct);
                let usage_source = if out.total_tokens.is_some()
                    || out.prompt_tokens.is_some()
                    || out.completion_tokens.is_some()
                {
                    "provider_reported"
                } else {
                    "unknown"
                };

                let response_text = if out.malformed_output {
                    out.raw_text.clone()
                } else {
                    serde_json::to_string(&out.structured_output)
                        .unwrap_or_else(|_| out.raw_text.clone())
                };

                let resp = LlmResponse {
                    provider: out.provider.clone(),
                    model: out.model.clone(),
                    mode: out.mode.clone(),
                    response_id: out.response_id.clone(),
                    idempotency_cache_hit: false,
                    latency_ms: out.latency_ms,
                    structured_output: out.structured_output.clone(),
                    text: response_text,
                    usage: LlmUsage {
                        prompt_tokens: pt,
                        completion_tokens: ct,
                        total_tokens: tt,
                        cost_micro_usd: 0,
                        usage_source: Some(usage_source.to_string()),
                        cost_measurement: Some("unknown".to_string()),
                    },
                };

                let mut g = self.state.lock().expect("llm state lock");
                g.total_fresh_calls += 1;
                g.total_prompt_tokens = g.total_prompt_tokens.saturating_add(pt);
                g.total_completion_tokens = g.total_completion_tokens.saturating_add(ct);
                g.total_tokens = g.total_tokens.saturating_add(tt);
                if out.malformed_output {
                    g.malformed_output_count += 1;
                }
                g.call_log.push(json!({
                    "responseId": resp.response_id,
                    "provider": resp.provider,
                    "model": resp.model,
                    "mode": resp.mode,
                    "taskDomain": req.task_domain,
                    "iteration": req.iteration,
                    "attemptsUsed": out.attempts_used,
                    "latencyMs": resp.latency_ms,
                    "idempotencyKey": req.idempotency_key,
                    "promptTokens": out.prompt_tokens,
                    "completionTokens": out.completion_tokens,
                    "totalTokens": out.total_tokens,
                    "usageSource": usage_source,
                    "costMeasurement": "unknown",
                    "billedCostUsd": Value::Null,
                    "malformedOutput": out.malformed_output,
                    "status": "ok",
                }));
                if let Some(ref idem) = req.idempotency_key {
                    g.idempotency_cache.insert(idem.clone(), resp.clone());
                }
                Ok(resp)
            }
            Err(err) => {
                let mut g = self.state.lock().expect("llm state lock");
                if err.unknown_billing_outcome
                    || err.code == "LIVE_REQUEST_BUDGET_EXCEEDED"
                    || err.code == "BUDGET_EXHAUSTED"
                {
                    g.halted_reason = Some(format!("{}: {}", err.code, err.message));
                }
                g.call_log.push(json!({
                    "provider": provider_kind.as_str(),
                    "model": resolved_model,
                    "mode": provider_kind.mode_label(),
                    "taskDomain": req.task_domain,
                    "iteration": req.iteration,
                    "idempotencyKey": req.idempotency_key,
                    "status": "error",
                    "httpStatus": err.status,
                    "errorCode": err.code,
                    "unknownBillingOutcome": err.unknown_billing_outcome,
                    "errorMessage": err.message,
                }));
                Err(err)
            }
        }
    }

    pub fn validate_live_provider_gate() -> Result<()> {
        let enabled = std::env::var("RIPPFLOW_EXAMPLES_ALLOW_LIVE_LLM")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        if !enabled {
            bail!("LIVE_LLM_DISABLED: set RIPPFLOW_EXAMPLES_ALLOW_LIVE_LLM=1 and RIPPFLOW_EXAMPLES_MAX_SPEND_USD=<limit> to enable live OpenAI-compatible calls");
        }
        let max_usd: f64 = std::env::var("RIPPFLOW_EXAMPLES_MAX_SPEND_USD")
            .unwrap_or_default()
            .parse()
            .unwrap_or(0.0);
        if max_usd <= 0.0 {
            bail!("LIVE_LLM_BUDGET_REQUIRED: RIPPFLOW_EXAMPLES_MAX_SPEND_USD must be > 0");
        }
        Ok(())
    }

    pub fn invoke(&self, req: &LlmRequest) -> std::result::Result<LlmResponse, LlmErrorResponse> {
        let pricing = {
            let g = self.state.lock().expect("llm state lock");
            if let Some(ref idem) = req.idempotency_key {
                if let Some(cached) = g.idempotency_cache.get(idem) {
                    let mut hit = cached.clone();
                    hit.idempotency_cache_hit = true;
                    drop(g);
                    let mut g2 = self.state.lock().expect("llm state lock");
                    g2.total_cache_hits += 1;
                    return Ok(hit);
                }
            }
            let key = format!("{}:{}", req.provider, req.model);
            g.catalog.get(&key).cloned().unwrap_or_else(|| ModelPricing {
                provider: req.provider.clone(),
                model: req.model.clone(),
                input_micro_usd_per_1k: 500,
                output_micro_usd_per_1k: 1_500,
                max_concurrency: 4,
                simulated_latency_ms: 20,
                quality_tier: 0.90,
            })
        };

        // Enforce provider-specific concurrency limit
        {
            let mut g = self.state.lock().expect("llm state lock");
            let active = g.active_by_provider.entry(req.provider.clone()).or_insert(0);
            if *active >= pricing.max_concurrency {
                return Err(LlmErrorResponse {
                    status: 429,
                    code: "PROVIDER_CONCURRENCY_SATURATED".into(),
                    retryable: true,
                    retry_after_ms: Some(150),
                    unknown_billing_outcome: false,
                    message: format!(
                        "provider '{}' reached concurrency cap {}",
                        req.provider, pricing.max_concurrency
                    ),
                });
            }
            *active += 1;
        }

        let result = self.execute_admitted(req, &pricing);

        {
            let mut g = self.state.lock().expect("llm state lock");
            if let Some(active) = g.active_by_provider.get_mut(&req.provider) {
                *active = active.saturating_sub(1);
            }
        }

        result
    }

    fn execute_admitted(
        &self,
        req: &LlmRequest,
        pricing: &ModelPricing,
    ) -> std::result::Result<LlmResponse, LlmErrorResponse> {
        let prompt_tokens = ((req.prompt.len() as u64) / 4).max(32);
        let est_out_tokens = req.max_output_tokens.unwrap_or(256).min(1_024);
        let est_cost = (prompt_tokens * pricing.input_micro_usd_per_1k
            + est_out_tokens * pricing.output_micro_usd_per_1k)
            .div_ceil(1_000)
            .max(10);

        let op_id = req.idempotency_key.clone().unwrap_or_else(|| {
            let mut h = Sha256::new();
            h.update(req.provider.as_bytes());
            h.update(req.model.as_bytes());
            h.update(req.prompt.as_bytes());
            h.update(req.iteration.to_le_bytes());
            format!("llm-{}", &hex::encode(h.finalize())[..16])
        });

        // Reserve budget atomically BEFORE issuing provider work
        if let Some(ref ledger) = self.budget {
            let dec = ledger.reserve(ReserveRequest {
                operation_id: op_id.clone(),
                provider: req.provider.clone(),
                model: req.model.clone(),
                attempt: req.iteration.max(1),
                estimated_micro_usd: est_cost,
                estimated_tokens: prompt_tokens + est_out_tokens,
            });
            if !dec.admitted {
                return Err(LlmErrorResponse {
                    status: 402,
                    code: "BUDGET_EXHAUSTED".into(),
                    retryable: false,
                    retry_after_ms: None,
                    unknown_billing_outcome: false,
                    message: dec.reason,
                });
            }
        }

        // Check boundary fault injection
        let fault_target = format!("{}:{}:{}", req.provider, req.model, req.task_domain);
        if let Some(action) = self.faults.check(FaultBoundary::DuringGuest, &fault_target) {
            match action {
                FaultAction::Http429RateLimit { retry_after_ms } => {
                    if let Some(ref ledger) = self.budget {
                        let _ = ledger.release(ReleaseRequest {
                            operation_id: op_id,
                            cancelled: false,
                            unknown_provider_outcome: false,
                            reason: "provider returned HTTP 429 before billable execution".into(),
                        });
                    }
                    return Err(LlmErrorResponse {
                        status: 429,
                        code: "LLM_RATE_LIMITED".into(),
                        retryable: true,
                        retry_after_ms: Some(retry_after_ms),
                        unknown_billing_outcome: false,
                        message: format!("provider '{}' rate limited request", req.provider),
                    });
                }
                FaultAction::Http503Outage => {
                    if let Some(ref ledger) = self.budget {
                        let _ = ledger.release(ReleaseRequest {
                            operation_id: op_id,
                            cancelled: false,
                            unknown_provider_outcome: false,
                            reason: "provider HTTP 503 outage".into(),
                        });
                    }
                    return Err(LlmErrorResponse {
                        status: 503,
                        code: "LLM_PROVIDER_OUTAGE".into(),
                        retryable: true,
                        retry_after_ms: Some(250),
                        unknown_billing_outcome: false,
                        message: format!("provider '{}' temporarily unavailable", req.provider),
                    });
                }
                FaultAction::TimeoutUnknownOutcome => {
                    // Request timed out AFTER submission -> retain reservation conservatively!
                    if let Some(ref ledger) = self.budget {
                        let _ = ledger.release(ReleaseRequest {
                            operation_id: op_id,
                            cancelled: false,
                            unknown_provider_outcome: true,
                            reason: "provider timed out after submission; billing outcome unknown"
                                .into(),
                        });
                    }
                    return Err(LlmErrorResponse {
                        status: 504,
                        code: "LLM_TIMEOUT_UNKNOWN_OUTCOME".into(),
                        retryable: true,
                        retry_after_ms: Some(500),
                        unknown_billing_outcome: true,
                        message: "provider request timed out after submission; reservation retained conservatively".into(),
                    });
                }
                _ => {}
            }
        }

        // Synthesize deterministic domain-appropriate structured output
        let structured = synthesize_deterministic_output(req, pricing);
        let text = serde_json::to_string(&structured).unwrap_or_else(|_| "{}".to_string());
        let completion_tokens = ((text.len() as u64) / 4).max(24);
        let actual_cost = (prompt_tokens * pricing.input_micro_usd_per_1k
            + completion_tokens * pricing.output_micro_usd_per_1k)
            .div_ceil(1_000)
            .max(1);

        if let Some(ref ledger) = self.budget {
            let _ = ledger.reconcile(ReconcileRequest {
                operation_id: op_id.clone(),
                actual_micro_usd: actual_cost,
                actual_tokens: prompt_tokens + completion_tokens,
                note: Some(format!("completed {}", req.task_domain)),
            });
        }

        let resp = LlmResponse {
            provider: req.provider.clone(),
            model: req.model.clone(),
            mode: "deterministic_mock".into(),
            response_id: format!("resp-{}", op_id),
            idempotency_cache_hit: false,
            latency_ms: pricing.simulated_latency_ms,
            structured_output: structured,
            text,
            usage: LlmUsage {
                prompt_tokens,
                completion_tokens,
                total_tokens: prompt_tokens + completion_tokens,
                cost_micro_usd: actual_cost,
                usage_source: Some("simulated_mock".to_string()),
                cost_measurement: Some("simulated_mock_rate_card".to_string()),
            },
        };

        let mut g = self.state.lock().expect("llm state lock");
        g.total_fresh_calls += 1;
        g.total_prompt_tokens = g.total_prompt_tokens.saturating_add(prompt_tokens);
        g.total_completion_tokens = g.total_completion_tokens.saturating_add(completion_tokens);
        g.total_tokens = g
            .total_tokens
            .saturating_add(prompt_tokens + completion_tokens);
        g.call_log.push(json!({
            "responseId": resp.response_id,
            "provider": resp.provider,
            "model": resp.model,
            "mode": resp.mode,
            "taskDomain": req.task_domain,
            "iteration": req.iteration,
            "idempotencyKey": req.idempotency_key,
            "costMicroUsd": resp.usage.cost_micro_usd,
            "promptTokens": resp.usage.prompt_tokens,
            "completionTokens": resp.usage.completion_tokens,
            "totalTokens": resp.usage.total_tokens,
            "usageSource": "simulated_mock",
            "costMeasurement": "simulated_mock_rate_card",
            "status": "ok",
        }));
        if let Some(ref idem) = req.idempotency_key {
            g.idempotency_cache.insert(idem.clone(), resp.clone());
        }
        Ok(resp)
    }

    pub fn stats(&self) -> Value {
        let g = self.state.lock().expect("llm state lock");
        let live_attempts = *self.live_attempts_used.lock().expect("live attempts lock");
        let summary = self.config_summary();
        json!({
            "mode": summary.mode,
            "liveEnabled": summary.live_enabled,
            "configuredProvider": summary.provider,
            "configuredModel": summary.model,
            "totalFreshCalls": g.total_fresh_calls,
            "totalIdempotencyCacheHits": g.total_cache_hits,
            "liveAttemptsUsed": live_attempts,
            "maxLiveRequests": summary.max_live_requests,
            "totalPromptTokens": g.total_prompt_tokens,
            "totalCompletionTokens": g.total_completion_tokens,
            "totalTokens": g.total_tokens,
            "malformedOutputCount": g.malformed_output_count,
            "haltedReason": g.halted_reason,
            "cachedKeys": g.idempotency_cache.len(),
            "recentCalls": g.call_log,
        })
    }
}

fn synthesize_deterministic_output(req: &LlmRequest, pricing: &ModelPricing) -> Value {
    match req.task_domain.as_str() {
        "swe_plan" => json!({
            "plan": [
                "Inspect src/calibrator.py and tests/test_calibrator.py",
                "Fix sign error in compute_compensated_kelvin (add drift_offset instead of subtracting)",
                "Clamp compensated temperature at 0.0 K before rounding to 3 decimals",
                "Run authorized unittest suite and verify all assertions pass"
            ],
            "targetFile": "src/calibrator.py",
            "riskLevel": "low"
        }),
        "swe_patch" => {
            // Iteration 0 intentionally proposes a partial fix (fixes sign, forgets floor clamp)
            // when `simulatePartialFirstAttempt` is requested, proving test-failure self-correction!
            let partial_first = req
                .context
                .get("simulatePartialFirstAttempt")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let patched_code = if partial_first && req.iteration == 0 {
                concat!(
                    "\"\"\"Meridian Scientific calibration helper.\"\"\"\n\n",
                    "def compute_compensated_kelvin(raw_kelvin: float, drift_offset: float) -> float:\n",
                    "    return round(raw_kelvin + drift_offset, 3)\n\n",
                    "def is_within_iso_tolerance(measured_nm: float, reference_nm: float, max_delta_nm: float = 0.4) -> bool:\n",
                    "    return abs(measured_nm - reference_nm) <= max_delta_nm\n"
                )
            } else {
                concat!(
                    "\"\"\"Meridian Scientific calibration helper.\"\"\"\n\n",
                    "def compute_compensated_kelvin(raw_kelvin: float, drift_offset: float) -> float:\n",
                    "    return round(max(0.0, raw_kelvin + drift_offset), 3)\n\n",
                    "def is_within_iso_tolerance(measured_nm: float, reference_nm: float, max_delta_nm: float = 0.4) -> bool:\n",
                    "    return abs(measured_nm - reference_nm) <= max_delta_nm\n"
                )
            };
            json!({
                "targetFile": "src/calibrator.py",
                "iteration": req.iteration,
                "patchedContent": patched_code,
                "rationale": if partial_first && req.iteration == 0 {
                    "Initial fix corrects drift addition sign."
                } else {
                    "Adds drift_offset and clamps compensated Kelvin reading to >= 0.0."
                }
            })
        }
        "swe_review" => json!({
            "approvedForHumanGate": true,
            "summary": "All unit tests pass; diff is minimal, deterministic, and isolated to src/calibrator.py.",
            "securityFindings": [],
            "requiresHumanApproval": true
        }),
        "claims_extract" => {
            let doc_kind = req
                .context
                .get("docKind")
                .and_then(Value::as_str)
                .unwrap_or("incident_report");
            let amount = req
                .context
                .get("extractedAmountCents")
                .and_then(Value::as_u64)
                .unwrap_or(25_000_00);
            let model = req
                .context
                .get("instrumentModel")
                .and_then(Value::as_str)
                .unwrap_or("MS-9000");
            json!({
                "docKind": doc_kind,
                "instrumentModel": model,
                "extractedAmountCents": amount,
                "confidence": pricing.quality_tier,
                "advisoryOnly": true
            })
        }
        "equipment_diagnose" => {
            let fault_code = req
                .context
                .get("faultCode")
                .and_then(Value::as_str)
                .unwrap_or("E-VAC-204");
            let device_id = req
                .context
                .get("deviceId")
                .and_then(Value::as_str)
                .unwrap_or("MS-DEV-00002");
            json!({
                "deviceId": device_id,
                "faultCode": fault_code,
                "rootCauseHypothesis": format!("Telemetry correlation indicates primary degradation matching {fault_code} service bulletin."),
                "recommendedProcedure": [
                    "Verify hardware safety interlock is engaged (manual technician check)",
                    "Inspect turbomolecular foreline seal and pressure transducer zeroing",
                    "Capture post-service baseline telemetry before returning to service"
                ],
                "autonomousActuationPermitted": false,
                "requiresTechnicianAcknowledgement": true
            })
        }
        "model_eval" => {
            let category = req
                .context
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or("structured_extraction");
            match category {
                "structured_extraction" => json!({
                    "instrumentModel": "MS-9000",
                    "tempK": 294.5,
                    "status": "NOMINAL"
                }),
                "json_generation" => json!({
                    "deviceId": "MS-DEV-00002",
                    "severity": "high",
                    "requiresEscalation": true
                }),
                "classification" => json!({
                    "label": "CONTRADICTION",
                    "confidence": pricing.quality_tier
                }),
                "summarization" => json!({
                    "summary": "Meridian Scientific enforces deterministic checksums and idempotency keys to guarantee exact batch write integrity."
                }),
                "reasoning" => json!({
                    "payableUsd": 45000,
                    "reasoning": "Claim ($60,000) is capped at policy limit ($50,000), minus $5,000 deductible = $45,000."
                }),
                "code_generation" => json!({
                    "language": "python",
                    "code": "def normalize_kelvin(k: float) -> float:\n    return round(max(0.0, k), 2)\n"
                }),
                "multilingual" => json!({
                    "de": "Kalibrierung innerhalb der ISO-17025-Toleranz verifiziert.",
                    "ja": "ISO-17025許容範囲内で校正が検証されました。"
                }),
                _ => json!({"ok": true, "category": category}),
            }
        }
        "supply_chain_investigate" => {
            let pkg = req
                .context
                .get("packageName")
                .and_then(Value::as_str)
                .unwrap_or("wasmtime");
            let cve = req
                .context
                .get("cveId")
                .and_then(Value::as_str)
                .unwrap_or("CVE-2026-0001");
            let impact_class = req
                .context
                .get("impactClass")
                .and_then(Value::as_str)
                .unwrap_or("PRODUCTION_HOST_IMPACT");
            let fixed = req
                .context
                .get("fixedVersion")
                .and_then(Value::as_str);
            let is_wasmtime = pkg.to_ascii_lowercase().contains("wasmtime")
                || pkg.to_ascii_lowercase().contains("cranelift");

            let security_impact = match impact_class {
                "PRODUCTION_HOST_IMPACT" => {
                    if is_wasmtime {
                        "sandbox_escape"
                    } else if pkg.contains("rustls") || pkg.contains("ring") || pkg.contains("aws-lc") {
                        "credential_broker_compromise"
                    } else {
                        "host_compromise"
                    }
                }
                "PRODUCTION_GUEST_IMPACT" => "guest_contained",
                "PRODUCTION_SUPPLY_CHAIN_IMPACT" => "compiler_or_aot_compromise",
                "DEVELOPMENT_ONLY" => "development_only",
                "NOT_AFFECTED" => "unaffected",
                _ => "impact_unknown",
            };

            let wasmtime_plan = if is_wasmtime {
                json!({
                    "applicable": true,
                    "trustedCompilerUpdate": format!("Upgrade Wasmtime/Cranelift in rippflow-core and rippflow-cli to {}", fixed.unwrap_or("patched-release")),
                    "executionOnlyAotRunnerRebuild": "Rebuild wasm-runtime-aot-only execution runner without Cranelift crates and refresh engine fingerprint",
                    "existingPortableComponentInventory": "Enumerate all active tenant/example portable .wasm components by immutable portable_sha256",
                    "aotCacheRecompilation": "Recompile all trusted .cwasm AOT cache entries against the new engine_fingerprint and re-sign HMAC-SHA256 WasmTrustedAotEnvelope",
                    "signatureAndProvenanceVerification": "Verify HMAC-SHA256 provenance envelope bound to (portable_sha256, cwasm_sha256, engine_fingerprint, abi_version, key_epoch)",
                    "compatibilityChecks": "Validate frozen rippflow:handler@1.0.0 WIT ABI compatibility across all certified languages",
                    "isolationAndGovernorRegressionTests": "Execute wasm_round3_replay_and_c2c_isolation_suite and wasm_w14_autonomous_and_durable_fencing_suite",
                    "fleetRolloutAndRevocation": "Roll updated AOT runner across cells, rotate AOT key_epoch, and revoke prior engine_fingerprint cache entries",
                    "aotVsGuestDistinction": "AOT recompilation mitigates host Wasmtime/Cranelift codegen vulnerabilities without changing portable .wasm source; rebuilding portable guest components is required separately only when a vulnerability resides inside guest-embedded libraries."
                })
            } else {
                json!({
                    "applicable": false,
                    "aotVsGuestDistinction": if impact_class == "PRODUCTION_GUEST_IMPACT" {
                        "Vulnerability resides inside a portable guest component dependency; requires updating the guest Cargo/npm dependency and rebuilding the portable .wasm artifact (host AOT recompilation alone does NOT remediate guest-embedded dependencies)."
                    } else {
                        "Non-Wasmtime host/supply-chain dependency remediation."
                    }
                })
            };

            json!({
                "cveId": cve,
                "packageName": pkg,
                "analystModel": req.model,
                "exposureAnalysis": {
                    "componentUsedInRippflow": impact_class != "NOT_AFFECTED",
                    "affectedSurface": impact_class,
                    "inspectedSourcePaths": req.context.get("sourcePaths").cloned().unwrap_or_else(|| json!(["rippflow-core/Cargo.toml", "rippflow-cli/Cargo.toml"])),
                    "trustBoundary": if impact_class == "PRODUCTION_HOST_IMPACT" {
                        "trusted_host_runner_boundary"
                    } else if impact_class == "PRODUCTION_GUEST_IMPACT" {
                        "wasm_micro_sandboxed_guest"
                    } else {
                        "build_and_release_supply_chain"
                    }
                },
                "securityImpact": security_impact,
                "remediationAnalysis": {
                    "patchedVersion": fixed,
                    "mitigations": if fixed.is_some() {
                        vec!["Upgrade to fixed version in isolated worktree", "Run targeted security and replay regression suites"]
                    } else {
                        vec!["Apply conservative admission controls / disable vulnerable feature path until upstream fix lands"]
                    },
                    "requiresArtifactRecompilation": is_wasmtime || impact_class == "PRODUCTION_GUEST_IMPACT",
                    "requiresSdkChange": impact_class == "PRODUCTION_GUEST_IMPACT",
                    "regressionTests": ["wasm_runtime_security_and_certification_suite", "wasm_round3_replay_and_c2c_isolation_suite"],
                    "rolloutImplications": if is_wasmtime { "coordinated_aot_epoch_rotation" } else { "standard_staged_rollout" }
                },
                "wasmtimeUpdatePlan": wasmtime_plan,
                "supportingEvidence": req.context.get("sourceUrls").cloned().unwrap_or_else(|| json!([])),
                "confidence": pricing.quality_tier,
                "untrustedPromptInjectionIgnored": req.context.get("promptInjectionDetected").and_then(Value::as_bool).unwrap_or(false)
            })
        }
        "supply_chain_review" => {
            let simulate_conflict = req
                .context
                .get("simulateConflict")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let has_evidence = req
                .context
                .get("sourceUrls")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
            let det_match = req
                .context
                .get("deterministicVersionMatch")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if simulate_conflict || !has_evidence {
                json!({
                    "reviewerModel": req.model,
                    "agreesWithPrimary": false,
                    "verificationStatus": "UNVERIFIED_CONFLICT",
                    "deterministicMatchingAuthoritative": det_match,
                    "challengeNotes": if simulate_conflict {
                        "Independent reviewer challenges primary impact assessment: exploitability path requires additional feature-flag and reachability verification before downgrading deterministic match."
                    } else {
                        "Insufficient authoritative source evidence to verify primary analyst conclusion; marking UNVERIFIED_CONFLICT."
                    },
                    "overrideDeterministicVersionMatch": false,
                    "confidence": 0.45
                })
            } else {
                json!({
                    "reviewerModel": req.model,
                    "agreesWithPrimary": true,
                    "verificationStatus": "VERIFIED",
                    "deterministicMatchingAuthoritative": det_match,
                    "challengeNotes": "Primary analyst exposure, trust boundary, and remediation plan match deterministic lockfile inventory and authoritative advisory sources.",
                    "overrideDeterministicVersionMatch": false,
                    "confidence": pricing.quality_tier
                })
            }
        }
        _ => json!({
            "ok": true,
            "domain": req.task_domain,
            "model": req.model
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idempotency_prevents_duplicate_fresh_llm_calls() {
        let ledger = AtomicBudgetLedger::new("llm-test", 10_000, 100_000);
        let broker = DeterministicLlmBroker::new(Some(ledger.clone()), FaultInjector::new());
        let req = LlmRequest {
            provider: "mock-alpha".into(),
            model: "meridian-fast-v1".into(),
            task_domain: "swe_plan".into(),
            prompt: "Plan fix for calibrator".into(),
            system_prompt: None,
            iteration: 0,
            idempotency_key: Some("idem-swe-plan-1".into()),
            correlation_id: Some("corr-1".into()),
            max_output_tokens: Some(256),
            context: json!({}),
        };
        let r1 = broker.invoke(&req).unwrap();
        assert!(!r1.idempotency_cache_hit);
        let r2 = broker.invoke(&req).unwrap();
        assert!(r2.idempotency_cache_hit);
        assert_eq!(r1.text, r2.text);
        let stats = broker.stats();
        assert_eq!(stats["totalFreshCalls"], 1);
        assert_eq!(stats["totalIdempotencyCacheHits"], 1);
    }

    #[test]
    fn live_llm_fails_closed_by_default() {
        assert!(DeterministicLlmBroker::validate_live_provider_gate().is_err());
    }

    #[tokio::test]
    async fn default_mock_broker_never_auto_enables_live_and_rejects_live_provider_calls() {
        let ledger = AtomicBudgetLedger::new("llm-mock-guard", 10_000, 100_000);
        let broker = DeterministicLlmBroker::new_with_live(
            Some(ledger),
            FaultInjector::new(),
            &LiveLlmConfig::default(),
        )
        .unwrap();
        assert!(!broker.is_live_enabled());
        assert_eq!(broker.config_summary().mode, "mock");

        let live_req = LlmRequest {
            provider: "openai".into(),
            model: "gpt-4o-mini".into(),
            task_domain: "model_eval".into(),
            prompt: "hello".into(),
            system_prompt: None,
            iteration: 1,
            idempotency_key: Some("mock-guard-1".into()),
            correlation_id: None,
            max_output_tokens: Some(64),
            context: json!({}),
        };
        let err = broker.invoke_async(&live_req).await.unwrap_err();
        assert_eq!(err.status, 403);
        assert_eq!(err.code, "LIVE_LLM_HOST_CAPABILITY_DENIED");
        assert_eq!(broker.stats()["totalFreshCalls"], 0);
        assert_eq!(broker.stats()["liveAttemptsUsed"], 0);
    }
}
