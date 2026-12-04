//! Host-side live LLM provider adapters (Amazon Bedrock via AWS SSO credential chain + SigV4,
//! Google Gemini via REST API, and OpenAI via Chat Completions API).
//!
//! Security & Safety Invariants:
//! - Mock is ALWAYS the default. The presence of AWS SSO credentials or API keys in the
//!   environment MUST NEVER enable live mode automatically.
//! - Live execution requires explicit opt-in (`LlmExecutionMode::Live`) plus valid provider,
//!   model, credentials, and positive hard request/token/spend limits verified BEFORE workflow run.
//! - Credentials remain strictly in host memory; ZERO secret values, tokens, or Authorization
//!   headers are ever logged, returned to guests, or written into artifacts/reports.
//! - Live mode NEVER silently falls back to deterministic mock responses.

use crate::{LlmErrorResponse, LlmRequest};
use anyhow::{anyhow, bail, Context, Result};
use budget_accounting::{AtomicBudgetLedger, ReconcileRequest, ReleaseRequest, ReserveRequest};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use hmac::{Hmac, Mac};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::future::Future;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type HmacSha256 = Hmac<Sha256>;

pub const DEFAULT_MAX_LIVE_REQUESTS: u64 = 10;
pub const DEFAULT_MAX_LIVE_RETRIES: u32 = 1;
pub const DEFAULT_MAX_INPUT_TOKENS: u64 = 2_048;
pub const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 384;
pub const DEFAULT_LIVE_HTTP_TIMEOUT_MS: u64 = 2_700;
pub const DEFAULT_WORKER_UPSTREAM_TIMEOUT_MS: u64 = 30_000;

/// Uniform heuristic reference rates strictly for the local estimated spend guardrail
/// ($0.50 / 1M input tokens, $1.50 / 1M output tokens). These are NOT provider-verified
/// billing rates and do NOT enforce a model-specific dollar ceiling across arbitrary models.
pub const GUARDRAIL_REF_INPUT_MICRO_USD_PER_1K: u64 = 500;
pub const GUARDRAIL_REF_OUTPUT_MICRO_USD_PER_1K: u64 = 1_500;

pub fn guardrail_estimate_micro_usd(input_tokens: u64, output_tokens: u64) -> u64 {
    (input_tokens
        .saturating_mul(GUARDRAIL_REF_INPUT_MICRO_USD_PER_1K)
        .saturating_add(output_tokens.saturating_mul(GUARDRAIL_REF_OUTPUT_MICRO_USD_PER_1K)))
    .div_ceil(1_000)
    .max(50)
}

pub fn guardrail_actual_micro_usd(input_tokens: u64, output_tokens: u64) -> u64 {
    (input_tokens
        .saturating_mul(GUARDRAIL_REF_INPUT_MICRO_USD_PER_1K)
        .saturating_add(output_tokens.saturating_mul(GUARDRAIL_REF_OUTPUT_MICRO_USD_PER_1K)))
    .div_ceil(1_000)
    .max(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmExecutionMode {
    Mock,
    Live,
}

impl Default for LlmExecutionMode {
    fn default() -> Self {
        Self::Mock
    }
}

impl LlmExecutionMode {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "mock" | "deterministic_mock" => Ok(Self::Mock),
            "live" => Ok(Self::Live),
            other => bail!(
                "LIVE_LLM_INVALID_MODE: unsupported --llm-mode '{other}'; expected 'mock' or 'live'"
            ),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Mock => "mock",
            Self::Live => "live",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveProviderKind {
    Bedrock,
    Gemini,
    OpenAI,
}

impl LiveProviderKind {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "bedrock" | "aws-bedrock" | "aws_bedrock" => Ok(Self::Bedrock),
            "gemini" | "google-gemini" | "google_gemini" => Ok(Self::Gemini),
            "openai" => Ok(Self::OpenAI),
            other => bail!(
                "LIVE_LLM_INVALID_PROVIDER: unsupported live provider '{other}'; supported providers are: bedrock, gemini, openai"
            ),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Bedrock => "bedrock",
            Self::Gemini => "gemini",
            Self::OpenAI => "openai",
        }
    }

    pub fn mode_label(&self) -> &'static str {
        match self {
            Self::Bedrock => "live_bedrock_converse",
            Self::Gemini => "live_gemini_rest",
            Self::OpenAI => "live_openai_chat_completions",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveLlmConfig {
    pub mode: LlmExecutionMode,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub reviewer_provider: Option<String>,
    pub reviewer_model: Option<String>,
    pub aws_profile: Option<String>,
    pub aws_region: Option<String>,
    pub max_live_requests: u64,
    pub max_retries_per_call: u32,
    pub max_input_tokens: u64,
    pub max_output_tokens: u64,
    pub max_spend_usd: f64,
    pub http_timeout_ms: u64,
}

impl Default for LiveLlmConfig {
    fn default() -> Self {
        Self {
            mode: LlmExecutionMode::Mock,
            provider: None,
            model: None,
            reviewer_provider: None,
            reviewer_model: None,
            aws_profile: None,
            aws_region: None,
            max_live_requests: 0,
            max_retries_per_call: DEFAULT_MAX_LIVE_RETRIES,
            max_input_tokens: DEFAULT_MAX_INPUT_TOKENS,
            max_output_tokens: DEFAULT_MAX_OUTPUT_TOKENS,
            max_spend_usd: 0.0,
            http_timeout_ms: DEFAULT_LIVE_HTTP_TIMEOUT_MS,
        }
    }
}

/// Sanitized startup/report summary of resolved LLM configuration (ZERO secret values!).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedLlmSummary {
    pub mode: String,
    pub live_enabled: bool,
    pub provider: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewer_provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewer_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aws_profile: Option<String>,
    pub credential_source: String,
    pub adapter_path: String,
    pub max_live_requests: u64,
    pub max_retries_per_call: u32,
    pub max_input_tokens: u64,
    pub max_output_tokens: u64,
    /// Backwards-compatible alias for `estimated_spend_guardrail_usd`.
    pub max_spend_usd: f64,
    /// Heuristic spend guardrail (NOT a verified provider dollar ceiling).
    pub estimated_spend_guardrail_usd: f64,
    pub spend_guardrail_kind: String,
    pub spend_guardrail_disclaimer: String,
    pub hard_enforced_ceilings: Vec<String>,
    pub http_timeout_ms: u64,
}

impl ResolvedLlmSummary {
    pub fn mock_default() -> Self {
        Self {
            mode: "mock".to_string(),
            live_enabled: false,
            provider: "mock-alpha".to_string(),
            model: "meridian-fast-v1".to_string(),
            reviewer_provider: Some("mock-beta".to_string()),
            reviewer_model: Some("meridian-pro-v2".to_string()),
            region: None,
            aws_profile: None,
            credential_source: "none_required_mock_mode".to_string(),
            adapter_path: "shared/llm-providers (deterministic_mock)".to_string(),
            max_live_requests: 0,
            max_retries_per_call: 0,
            max_input_tokens: 0,
            max_output_tokens: 0,
            max_spend_usd: 0.0,
            estimated_spend_guardrail_usd: 0.0,
            spend_guardrail_kind: "simulated_mock_rate_card".to_string(),
            spend_guardrail_disclaimer:
                "Deterministic mock mode uses a simulated local rate card with zero real billing."
                    .to_string(),
            hard_enforced_ceilings: vec![],
            http_timeout_ms: 0,
        }
    }
}

#[derive(Clone)]
struct CachedAwsCredentials {
    access_key_id: String,
    secret_access_key: String,
    session_token: Option<String>,
    expiration: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct LiveInvocationOutput {
    pub provider: String,
    pub model: String,
    pub mode: String,
    pub response_id: String,
    pub latency_ms: u64,
    pub raw_text: String,
    pub structured_output: Value,
    pub malformed_output: bool,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub attempts_used: u32,
}

#[derive(Clone)]
pub struct LiveLlmRuntime {
    pub primary_provider: LiveProviderKind,
    pub primary_model: String,
    pub reviewer_provider: Option<LiveProviderKind>,
    pub reviewer_model: Option<String>,
    pub aws_profile: Option<String>,
    pub aws_region: Option<String>,
    pub max_live_requests: u64,
    pub max_retries_per_call: u32,
    pub max_input_tokens: u64,
    pub max_output_tokens: u64,
    pub max_spend_usd: f64,
    pub http_timeout_ms: u64,
    pub summary: ResolvedLlmSummary,
    client: Client,
    aws_creds: Arc<Mutex<Option<CachedAwsCredentials>>>,
    gemini_api_key: Option<String>,
    openai_api_key: Option<String>,
    swe_context_files: Arc<Mutex<BTreeMap<String, String>>>,
}

impl std::fmt::Debug for LiveLlmRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveLlmRuntime")
            .field("summary", &self.summary)
            .finish_non_exhaustive()
    }
}

impl LiveLlmRuntime {
    /// Fail-closed pre-run validator and constructor for live LLM mode.
    /// Verifies provider, model, limits, and active credentials BEFORE running any workflow.
    pub fn validate_and_build(cfg: &LiveLlmConfig) -> Result<Self> {
        if cfg.mode != LlmExecutionMode::Live {
            bail!("internal error: LiveLlmRuntime::validate_and_build called in mock mode");
        }

        let raw_provider = cfg
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow!(
                    "LIVE_LLM_INVALID_PROVIDER: live mode requires explicit --provider (bedrock|gemini|openai)"
                )
            })?;
        let primary_provider = LiveProviderKind::parse(raw_provider)?;

        let primary_model = cfg
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow!("LIVE_LLM_INVALID_MODEL: live mode requires explicit non-empty --model")
            })?
            .to_string();
        if primary_model.to_ascii_lowercase().starts_with("mock-")
            || primary_model.to_ascii_lowercase().starts_with("meridian-")
        {
            bail!(
                "LIVE_LLM_INVALID_MODEL: model '{primary_model}' is a mock identifier and cannot be used in --mode live"
            );
        }

        let reviewer_provider = match cfg
            .reviewer_provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(rp) => Some(LiveProviderKind::parse(rp)?),
            None => None,
        };
        let reviewer_model = cfg
            .reviewer_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        if let Some(ref rm) = reviewer_model {
            if rm.to_ascii_lowercase().starts_with("mock-")
                || rm.to_ascii_lowercase().starts_with("meridian-")
            {
                bail!(
                    "LIVE_LLM_INVALID_MODEL: reviewer model '{rm}' is a mock identifier and cannot be used in --mode live"
                );
            }
        }
        if reviewer_provider.is_some() != reviewer_model.is_some() {
            if reviewer_model.is_some() && reviewer_provider.is_none() {
                // Allow specifying --reviewer-model on the same primary provider
            } else {
                bail!("LIVE_LLM_INVALID_MODEL: --reviewer-provider requires --reviewer-model");
            }
        }
        let eff_reviewer_provider = reviewer_model
            .as_ref()
            .map(|_| reviewer_provider.unwrap_or(primary_provider));

        if cfg.max_live_requests == 0 {
            bail!(
                "LIVE_LLM_BUDGET_REQUIRED: live mode requires --max-requests > 0 (hard request ceiling)"
            );
        }
        if cfg.max_retries_per_call > 1 {
            bail!(
                "LIVE_LLM_INVALID_LIMITS: --max-live-retries must be 0 or 1 (at most one retry per logical call)"
            );
        }
        if cfg.max_input_tokens == 0 || cfg.max_output_tokens == 0 {
            bail!(
                "LIVE_LLM_BUDGET_REQUIRED: live mode requires positive --max-input-tokens and --max-output-tokens"
            );
        }
        if !cfg.max_spend_usd.is_finite() || cfg.max_spend_usd <= 0.0 {
            bail!(
                "LIVE_LLM_BUDGET_REQUIRED: live mode requires positive --max-spend-usd > 0"
            );
        }
        if cfg.http_timeout_ms < 500 || cfg.http_timeout_ms > 120_000 {
            bail!(
                "LIVE_LLM_INVALID_LIMITS: --upstream-timeout-ms / --live-http-timeout-ms must be between 500 and 120000"
            );
        }

        let mut needed_providers = vec![primary_provider];
        if let Some(rp) = eff_reviewer_provider {
            if !needed_providers.contains(&rp) {
                needed_providers.push(rp);
            }
        }

        let mut aws_profile = cfg
            .aws_profile
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                std::env::var("AWS_PROFILE")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| {
                std::env::var("AWS_DEFAULT_PROFILE")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            });
        let mut aws_region: Option<String> = None;
        let mut initial_aws_creds: Option<CachedAwsCredentials> = None;
        let mut gemini_api_key: Option<String> = None;
        let mut openai_api_key: Option<String> = None;
        let mut cred_sources: Vec<String> = Vec::new();
        let mut adapter_paths: Vec<String> = Vec::new();

        for prov in &needed_providers {
            match prov {
                LiveProviderKind::Bedrock => {
                    let region = resolve_aws_region(cfg.aws_region.as_deref(), aws_profile.as_deref());
                    let (creds, source_desc) = resolve_aws_credentials(aws_profile.as_deref())?;
                    if aws_profile.is_none() && source_desc.starts_with("aws_sso_profile:") {
                        aws_profile = Some(
                            source_desc
                                .trim_start_matches("aws_sso_profile:")
                                .to_string(),
                        );
                    }
                    aws_region = Some(region.clone());
                    initial_aws_creds = Some(creds);
                    cred_sources.push(source_desc);
                    adapter_paths.push(format!(
                        "shared/llm-providers/src/live.rs -> https://bedrock-runtime.{region}.amazonaws.com/model/{{model}}/converse (SigV4)"
                    ));
                }
                LiveProviderKind::Gemini => {
                    let (key, var_name) = resolve_gemini_api_key()?;
                    gemini_api_key = Some(key);
                    cred_sources.push(format!("env:{var_name}"));
                    adapter_paths.push(
                        "shared/llm-providers/src/live.rs -> https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent".to_string(),
                    );
                }
                LiveProviderKind::OpenAI => {
                    let key = resolve_openai_api_key()?;
                    openai_api_key = Some(key);
                    cred_sources.push("env:OPENAI_API_KEY".to_string());
                    adapter_paths.push(
                        "shared/llm-providers/src/live.rs -> https://api.openai.com/v1/chat/completions".to_string(),
                    );
                }
            }
        }

        let client = Client::builder()
            .timeout(Duration::from_millis(cfg.http_timeout_ms))
            .connect_timeout(Duration::from_millis(cfg.http_timeout_ms.min(2_000)))
            .pool_idle_timeout(Duration::from_secs(60))
            .build()
            .context("failed to build live HTTPS client")?;

        let summary = ResolvedLlmSummary {
            mode: "live".to_string(),
            live_enabled: true,
            provider: primary_provider.as_str().to_string(),
            model: primary_model.clone(),
            reviewer_provider: eff_reviewer_provider.map(|p| p.as_str().to_string()),
            reviewer_model: reviewer_model.clone(),
            region: aws_region.clone(),
            aws_profile: aws_profile.clone(),
            credential_source: cred_sources.join(", "),
            adapter_path: adapter_paths.join(" ; "),
            max_live_requests: cfg.max_live_requests,
            max_retries_per_call: cfg.max_retries_per_call,
            max_input_tokens: cfg.max_input_tokens,
            max_output_tokens: cfg.max_output_tokens,
            max_spend_usd: cfg.max_spend_usd,
            estimated_spend_guardrail_usd: cfg.max_spend_usd,
            spend_guardrail_kind: "estimated_uniform_reference_rate_not_verified_billing_cap"
                .to_string(),
            spend_guardrail_disclaimer:
                "Estimated spend guardrail uses a single uniform reference rate ($0.50/1M in, $1.50/1M out) per upstream attempt and does NOT enforce a model-specific or provider-verified dollar ceiling. Hard enforced limits are maxLiveRequests, maxRetriesPerCall (pre-acceptance only), maxInputTokens, maxOutputTokens, and httpTimeoutMs."
                    .to_string(),
            hard_enforced_ceilings: vec![
                "maxLiveRequests".to_string(),
                "maxRetriesPerCall".to_string(),
                "maxInputTokens".to_string(),
                "maxOutputTokens".to_string(),
                "httpTimeoutMs".to_string(),
            ],
            http_timeout_ms: cfg.http_timeout_ms,
        };

        Ok(Self {
            primary_provider,
            primary_model,
            reviewer_provider: eff_reviewer_provider,
            reviewer_model,
            aws_profile,
            aws_region,
            max_live_requests: cfg.max_live_requests,
            max_retries_per_call: cfg.max_retries_per_call,
            max_input_tokens: cfg.max_input_tokens,
            max_output_tokens: cfg.max_output_tokens,
            max_spend_usd: cfg.max_spend_usd,
            http_timeout_ms: cfg.http_timeout_ms,
            summary,
            client,
            aws_creds: Arc::new(Mutex::new(initial_aws_creds)),
            gemini_api_key,
            openai_api_key,
            swe_context_files: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    /// Registers read-only synthetic SWE fixture files from the isolated workspace so live
    /// `swe_plan` / `swe_patch` / `swe_review` prompts include the actual synthetic code & tests.
    pub fn set_swe_fixture_files(&self, files: BTreeMap<String, String>) {
        let mut g = self.swe_context_files.lock().expect("swe ctx lock");
        *g = files;
    }

    pub fn resolve_target_for_request(&self, req: &LlmRequest) -> Result<(LiveProviderKind, String), LlmErrorResponse> {
        let req_prov = req.provider.trim();
        let req_model = req.model.trim();
        if req_prov.starts_with("mock-") || req_model.starts_with("meridian-") {
            return Err(LlmErrorResponse {
                status: 400,
                code: "LIVE_MODE_MOCK_PROVIDER_REJECTED".into(),
                retryable: false,
                retry_after_ms: None,
                unknown_billing_outcome: false,
                message: format!(
                    "broker is in --llm-mode live ({}:{}); refusing mock request '{}:{}' (live mode never falls back to mock)",
                    self.primary_provider.as_str(),
                    self.primary_model,
                    req_prov,
                    req_model
                ),
            });
        }
        let kind = LiveProviderKind::parse(req_prov).map_err(|e| LlmErrorResponse {
            status: 400,
            code: "LIVE_LLM_INVALID_PROVIDER".into(),
            retryable: false,
            retry_after_ms: None,
            unknown_billing_outcome: false,
            message: e.to_string(),
        })?;
        // Ensure requested provider/model matches either configured primary or reviewer target
        let matches_primary = kind == self.primary_provider && req_model == self.primary_model;
        let matches_reviewer = self.reviewer_provider == Some(kind)
            && self.reviewer_model.as_deref() == Some(req_model);
        if !matches_primary && !matches_reviewer {
            return Err(LlmErrorResponse {
                status: 403,
                code: "LIVE_LLM_UNCONFIGURED_MODEL".into(),
                retryable: false,
                retry_after_ms: None,
                unknown_billing_outcome: false,
                message: format!(
                    "requested live target '{}:{}' does not match configured broker live target(s)",
                    kind.as_str(),
                    req_model
                ),
            });
        }
        Ok((kind, req_model.to_string()))
    }

    pub async fn execute_live_request(
        &self,
        req: &LlmRequest,
        provider: LiveProviderKind,
        model: &str,
        op_id: &str,
        budget: Option<&AtomicBudgetLedger>,
        attempt_counter: &Arc<Mutex<u64>>,
    ) -> Result<LiveInvocationOutput, LlmErrorResponse> {
        self.execute_live_request_with_dispatch(
            req,
            provider,
            model,
            op_id,
            budget,
            attempt_counter,
            |system_prompt, user_prompt, max_output_tokens, _attempt| {
                let model_owned = model.to_string();
                async move {
                    match provider {
                        LiveProviderKind::Bedrock => {
                            self.call_bedrock(&model_owned, &system_prompt, &user_prompt, max_output_tokens)
                                .await
                        }
                        LiveProviderKind::Gemini => {
                            self.call_gemini(&model_owned, &system_prompt, &user_prompt, max_output_tokens)
                                .await
                        }
                        LiveProviderKind::OpenAI => {
                            self.call_openai(&model_owned, &system_prompt, &user_prompt, max_output_tokens)
                                .await
                        }
                    }
                }
            },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_live_request_with_dispatch<F, Fut>(
        &self,
        req: &LlmRequest,
        provider: LiveProviderKind,
        model: &str,
        op_id: &str,
        budget: Option<&AtomicBudgetLedger>,
        attempt_counter: &Arc<Mutex<u64>>,
        mut dispatch: F,
    ) -> Result<LiveInvocationOutput, LlmErrorResponse>
    where
        F: FnMut(String, String, u64, u32) -> Fut,
        Fut: Future<Output = Result<RawProviderReply, LlmErrorResponse>>,
    {
        let swe_files = self.swe_context_files.lock().expect("swe ctx lock").clone();
        let (system_prompt, user_prompt) = build_domain_live_prompts(req, &swe_files);

        // Enforce conservative per-request input token cap BEFORE calling provider!
        let est_input_tokens = estimate_tokens(&system_prompt) + estimate_tokens(&user_prompt);
        if est_input_tokens > self.max_input_tokens {
            return Err(LlmErrorResponse {
                status: 400,
                code: "LIVE_INPUT_TOKEN_LIMIT_EXCEEDED".into(),
                retryable: false,
                retry_after_ms: None,
                unknown_billing_outcome: false,
                message: format!(
                    "estimated input tokens ({est_input_tokens}) exceeds live cap ({})",
                    self.max_input_tokens
                ),
            });
        }

        let max_output_tokens = req
            .max_output_tokens
            .unwrap_or(self.max_output_tokens)
            .min(self.max_output_tokens)
            .max(16);

        let attempt_guardrail_est_micro_usd =
            guardrail_estimate_micro_usd(est_input_tokens, max_output_tokens);
        let max_attempts = 1 + self.max_retries_per_call.min(1);
        let mut last_err: Option<LlmErrorResponse> = None;

        for attempt in 1..=max_attempts {
            let attempt_op_id = format!("{op_id}:attempt-{attempt}");

            // Reserve against the estimated spend guardrail ledger FOR THIS SPECIFIC UPSTREAM ATTEMPT
            // so retries can never submit without an independent per-attempt reservation.
            if let Some(ledger) = budget {
                let dec = ledger.reserve(ReserveRequest {
                    operation_id: attempt_op_id.clone(),
                    provider: provider.as_str().to_string(),
                    model: model.to_string(),
                    attempt,
                    estimated_micro_usd: attempt_guardrail_est_micro_usd,
                    estimated_tokens: est_input_tokens + max_output_tokens,
                });
                if !dec.admitted {
                    return Err(LlmErrorResponse {
                        status: 402,
                        code: "BUDGET_EXHAUSTED".into(),
                        retryable: false,
                        retry_after_ms: None,
                        unknown_billing_outcome: false,
                        message: format!(
                            "estimated spend guardrail exhausted before attempt {attempt}: {}",
                            dec.reason
                        ),
                    });
                }
            }

            // Atomically check & increment hard request ceiling BEFORE issuing upstream HTTPS call!
            {
                let mut used = attempt_counter.lock().expect("live attempts lock");
                if *used >= self.max_live_requests {
                    drop(used);
                    if let Some(ledger) = budget {
                        let _ = ledger.release(ReleaseRequest {
                            operation_id: attempt_op_id,
                            cancelled: false,
                            unknown_provider_outcome: false,
                            reason: "hard live request ceiling reached prior to upstream submission"
                                .to_string(),
                        });
                    }
                    return Err(LlmErrorResponse {
                        status: 402,
                        code: "LIVE_REQUEST_BUDGET_EXCEEDED".into(),
                        retryable: false,
                        retry_after_ms: None,
                        unknown_billing_outcome: false,
                        message: format!(
                            "hard live request ceiling reached ({}/{}); refusing additional upstream calls",
                            self.max_live_requests, self.max_live_requests
                        ),
                    });
                }
                *used += 1;
            }

            let t0 = Instant::now();
            let call_res = dispatch(
                system_prompt.clone(),
                user_prompt.clone(),
                max_output_tokens,
                attempt,
            )
            .await;
            let latency_ms = t0.elapsed().as_millis().min(u64::MAX as u128) as u64;

            match call_res {
                Ok(raw) => {
                    let pt = raw.prompt_tokens.unwrap_or(0);
                    let ct = raw.completion_tokens.unwrap_or(0);
                    let tt = raw.total_tokens.unwrap_or(pt + ct);
                    if let Some(ledger) = budget {
                        let _ = ledger.reconcile(ReconcileRequest {
                            operation_id: attempt_op_id,
                            actual_micro_usd: guardrail_actual_micro_usd(pt, ct),
                            actual_tokens: tt.max(1),
                            note: Some(format!(
                                "live {}:{}:{} attempt={attempt} (billed cost unknown; estimated guardrail ledger entry)",
                                provider.as_str(),
                                model,
                                req.task_domain
                            )),
                        });
                    }
                    let (structured, malformed) = parse_structured_json_output(&raw.text, req);
                    return Ok(LiveInvocationOutput {
                        provider: provider.as_str().to_string(),
                        model: model.to_string(),
                        mode: provider.mode_label().to_string(),
                        response_id: raw.response_id,
                        latency_ms,
                        raw_text: raw.text,
                        structured_output: structured,
                        malformed_output: malformed,
                        prompt_tokens: raw.prompt_tokens,
                        completion_tokens: raw.completion_tokens,
                        total_tokens: raw.total_tokens,
                        attempts_used: attempt,
                    });
                }
                Err(err) => {
                    if let Some(ledger) = budget {
                        let _ = ledger.release(ReleaseRequest {
                            operation_id: attempt_op_id,
                            cancelled: false,
                            unknown_provider_outcome: err.unknown_billing_outcome,
                            reason: err.message.clone(),
                        });
                    }
                    // Retry ONLY when non-submission before inference is established AND retryable!
                    if !err.retryable || err.unknown_billing_outcome || attempt >= max_attempts {
                        return Err(err);
                    }
                    last_err = Some(err);
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
            }
        }

        Err(last_err.unwrap_or_else(|| LlmErrorResponse {
            status: 503,
            code: "LIVE_TRANSPORT_ERROR".into(),
            retryable: false,
            retry_after_ms: None,
            unknown_billing_outcome: false,
            message: "live provider failed after retries".into(),
        }))
    }

    async fn call_bedrock(
        &self,
        model: &str,
        system_prompt: &str,
        user_prompt: &str,
        max_output_tokens: u64,
    ) -> Result<RawProviderReply, LlmErrorResponse> {
        let region = self.aws_region.as_deref().unwrap_or("us-east-1");
        let creds = self.get_or_refresh_aws_creds().map_err(|e| LlmErrorResponse {
            status: 401,
            code: "LIVE_AUTH_ERROR".into(),
            retryable: false,
            retry_after_ms: None,
            unknown_billing_outcome: false,
            message: sanitize_error_text(&e.to_string()),
        })?;

        let host = format!("bedrock-runtime.{region}.amazonaws.com");
        let encoded_model = urlencoding::encode(model);
        let req_path = format!("/model/{encoded_model}/converse");
        // AWS SigV4 requires double-encoding path segments for non-S3 services
        let canonical_model = urlencoding::encode(&encoded_model);
        let canonical_uri = format!("/model/{canonical_model}/converse");
        let url = format!("https://{host}{req_path}");

        let body_json = json!({
            "system": [{ "text": system_prompt }],
            "messages": [
                {
                    "role": "user",
                    "content": [{ "text": user_prompt }]
                }
            ],
            "inferenceConfig": {
                "maxTokens": max_output_tokens,
                "temperature": 0.0
            }
        });
        let body_bytes = serde_json::to_vec(&body_json).map_err(|e| LlmErrorResponse {
            status: 500,
            code: "LIVE_SERIALIZE_ERROR".into(),
            retryable: false,
            retry_after_ms: None,
            unknown_billing_outcome: false,
            message: e.to_string(),
        })?;

        let now = Utc::now();
        let signed_headers = sign_aws_sigv4(
            "POST",
            &host,
            &canonical_uri,
            region,
            "bedrock",
            &body_bytes,
            &creds,
            now,
        );

        let mut req_builder = self
            .client
            .post(&url)
            .header("content-type", "application/json");
        for (k, v) in signed_headers {
            req_builder = req_builder.header(k, v);
        }

        let resp = req_builder
            .body(body_bytes)
            .send()
            .await
            .map_err(|e| classify_reqwest_error("bedrock", &e))?;

        let status = resp.status().as_u16();
        let resp_id = resp
            .headers()
            .get("x-amzn-requestid")
            .and_then(|v| v.to_str().ok())
            .map(|s| format!("bedrock-{s}"))
            .unwrap_or_else(|| format!("bedrock-{}", Utc::now().timestamp_millis()));
        let text_body = resp
            .text()
            .await
            .map_err(|e| classify_reqwest_error("bedrock", &e))?;

        if status != 200 {
            return Err(classify_http_status_error("bedrock", status, &text_body));
        }

        let parsed: Value = serde_json::from_str(&text_body).map_err(|e| LlmErrorResponse {
            status: 502,
            code: "LIVE_MALFORMED_PROVIDER_RESPONSE".into(),
            retryable: false,
            retry_after_ms: None,
            unknown_billing_outcome: false,
            message: format!("Bedrock returned non-JSON response: {e}"),
        })?;

        let content_parts = parsed["output"]["message"]["content"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let text = content_parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n");

        let prompt_tokens = parsed["usage"]["inputTokens"].as_u64();
        let completion_tokens = parsed["usage"]["outputTokens"].as_u64();
        let total_tokens = parsed["usage"]["totalTokens"]
            .as_u64()
            .or_else(|| match (prompt_tokens, completion_tokens) {
                (Some(i), Some(o)) => Some(i + o),
                _ => None,
            });

        Ok(RawProviderReply {
            response_id: resp_id,
            text,
            prompt_tokens,
            completion_tokens,
            total_tokens,
        })
    }

    async fn call_gemini(
        &self,
        model: &str,
        system_prompt: &str,
        user_prompt: &str,
        max_output_tokens: u64,
    ) -> Result<RawProviderReply, LlmErrorResponse> {
        let key = self.gemini_api_key.as_deref().ok_or_else(|| LlmErrorResponse {
            status: 401,
            code: "LIVE_AUTH_ERROR".into(),
            retryable: false,
            retry_after_ms: None,
            unknown_billing_outcome: false,
            message: "Gemini API key not loaded in broker".into(),
        })?;

        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent",
            urlencoding::encode(model)
        );
        let body_json = json!({
            "systemInstruction": {
                "parts": [{ "text": system_prompt }]
            },
            "contents": [
                {
                    "role": "user",
                    "parts": [{ "text": user_prompt }]
                }
            ],
            "generationConfig": {
                "maxOutputTokens": max_output_tokens,
                "temperature": 0.0,
                "responseMimeType": "application/json"
            }
        });

        let resp = self
            .client
            .post(&url)
            .header("content-type", "application/json")
            .header("x-goog-api-key", key)
            .json(&body_json)
            .send()
            .await
            .map_err(|e| classify_reqwest_error("gemini", &e))?;

        let status = resp.status().as_u16();
        let text_body = resp
            .text()
            .await
            .map_err(|e| classify_reqwest_error("gemini", &e))?;

        if status != 200 {
            return Err(classify_http_status_error("gemini", status, &text_body));
        }

        let parsed: Value = serde_json::from_str(&text_body).map_err(|e| LlmErrorResponse {
            status: 502,
            code: "LIVE_MALFORMED_PROVIDER_RESPONSE".into(),
            retryable: false,
            retry_after_ms: None,
            unknown_billing_outcome: false,
            message: format!("Gemini returned non-JSON response: {e}"),
        })?;

        let parts = parsed["candidates"][0]["content"]["parts"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let text = parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n");

        let prompt_tokens = parsed["usageMetadata"]["promptTokenCount"].as_u64();
        let completion_tokens = parsed["usageMetadata"]["candidatesTokenCount"].as_u64();
        let total_tokens = parsed["usageMetadata"]["totalTokenCount"]
            .as_u64()
            .or_else(|| match (prompt_tokens, completion_tokens) {
                (Some(i), Some(o)) => Some(i + o),
                _ => None,
            });
        let resp_id = parsed["responseId"]
            .as_str()
            .map(|s| format!("gemini-{s}"))
            .unwrap_or_else(|| format!("gemini-{}", Utc::now().timestamp_millis()));

        Ok(RawProviderReply {
            response_id: resp_id,
            text,
            prompt_tokens,
            completion_tokens,
            total_tokens,
        })
    }

    async fn call_openai(
        &self,
        model: &str,
        system_prompt: &str,
        user_prompt: &str,
        max_output_tokens: u64,
    ) -> Result<RawProviderReply, LlmErrorResponse> {
        let key = self.openai_api_key.as_deref().ok_or_else(|| LlmErrorResponse {
            status: 401,
            code: "LIVE_AUTH_ERROR".into(),
            retryable: false,
            retry_after_ms: None,
            unknown_billing_outcome: false,
            message: "OPENAI_API_KEY not loaded in broker".into(),
        })?;

        let mut body_json = json!({
            "model": model,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_prompt }
            ],
            "response_format": { "type": "json_object" }
        });
        if model.starts_with("gpt-5") || model.starts_with("o1") || model.starts_with("o3") {
            body_json["max_completion_tokens"] = json!(max_output_tokens);
        } else {
            body_json["max_tokens"] = json!(max_output_tokens);
            body_json["temperature"] = json!(0.0);
        }

        let resp = self
            .client
            .post("https://api.openai.com/v1/chat/completions")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {key}"))
            .json(&body_json)
            .send()
            .await
            .map_err(|e| classify_reqwest_error("openai", &e))?;

        let status = resp.status().as_u16();
        let text_body = resp
            .text()
            .await
            .map_err(|e| classify_reqwest_error("openai", &e))?;

        if status != 200 {
            return Err(classify_http_status_error("openai", status, &text_body));
        }

        let parsed: Value = serde_json::from_str(&text_body).map_err(|e| LlmErrorResponse {
            status: 502,
            code: "LIVE_MALFORMED_PROVIDER_RESPONSE".into(),
            retryable: false,
            retry_after_ms: None,
            unknown_billing_outcome: false,
            message: format!("OpenAI returned non-JSON response: {e}"),
        })?;

        let text = parsed["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let resp_id = parsed["id"]
            .as_str()
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("openai-{}", Utc::now().timestamp_millis()));
        let prompt_tokens = parsed["usage"]["prompt_tokens"].as_u64();
        let completion_tokens = parsed["usage"]["completion_tokens"].as_u64();
        let total_tokens = parsed["usage"]["total_tokens"]
            .as_u64()
            .or_else(|| match (prompt_tokens, completion_tokens) {
                (Some(i), Some(o)) => Some(i + o),
                _ => None,
            });

        Ok(RawProviderReply {
            response_id: resp_id,
            text,
            prompt_tokens,
            completion_tokens,
            total_tokens,
        })
    }

    fn get_or_refresh_aws_creds(&self) -> Result<CachedAwsCredentials> {
        let mut g = self.aws_creds.lock().expect("aws creds lock");
        if let Some(ref existing) = *g {
            let needs_refresh = existing
                .expiration
                .map(|exp| Utc::now() + ChronoDuration::seconds(90) >= exp)
                .unwrap_or(false);
            if !needs_refresh {
                return Ok(existing.clone());
            }
        }
        let (fresh, _) = resolve_aws_credentials(self.aws_profile.as_deref())?;
        *g = Some(fresh.clone());
        Ok(fresh)
    }
}

pub(crate) struct RawProviderReply {
    pub(crate) response_id: String,
    pub(crate) text: String,
    pub(crate) prompt_tokens: Option<u64>,
    pub(crate) completion_tokens: Option<u64>,
    pub(crate) total_tokens: Option<u64>,
}

fn resolve_gemini_api_key() -> Result<(String, &'static str)> {
    for var in ["GEMINI_API_KEY", "GOOGLE_GEMINI_API_KEY", "GOOGLE_API_KEY"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Ok((trimmed.to_string(), var));
            }
        }
    }
    bail!(
        "LIVE_LLM_MISSING_CREDENTIALS: Gemini live mode requires GEMINI_API_KEY, GOOGLE_GEMINI_API_KEY, or GOOGLE_API_KEY in the host environment"
    )
}

fn resolve_openai_api_key() -> Result<String> {
    if let Ok(val) = std::env::var("OPENAI_API_KEY") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    bail!(
        "LIVE_LLM_MISSING_CREDENTIALS: OpenAI live mode requires OPENAI_API_KEY in the host environment"
    )
}

fn resolve_aws_region(explicit: Option<&str>, profile: Option<&str>) -> String {
    if let Some(r) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return r.to_string();
    }
    if let Ok(r) = std::env::var("AWS_REGION") {
        if !r.trim().is_empty() {
            return r.trim().to_string();
        }
    }
    if let Ok(r) = std::env::var("AWS_DEFAULT_REGION") {
        if !r.trim().is_empty() {
            return r.trim().to_string();
        }
    }
    let mut cmd = Command::new("aws");
    cmd.args(["configure", "get", "region"]);
    if let Some(p) = profile {
        cmd.args(["--profile", p]);
    }
    if let Ok(out) = cmd.output() {
        if out.status.success() {
            let r = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !r.is_empty() {
                return r;
            }
        }
    }
    "us-east-1".to_string()
}

fn resolve_aws_credentials(profile: Option<&str>) -> Result<(CachedAwsCredentials, String)> {
    // 1. Prefer explicit AWS CLI / SSO credential chain via `aws configure export-credentials`
    let mut cmd = Command::new("aws");
    cmd.args(["configure", "export-credentials", "--format", "process"]);
    if let Some(p) = profile {
        cmd.args(["--profile", p]);
    }
    if let Ok(out) = cmd.output() {
        if out.status.success() {
            let parsed: Value = serde_json::from_slice(&out.stdout)
                .context("failed to parse aws configure export-credentials output")?;
            let ak = parsed["AccessKeyId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("AWS credentials output missing AccessKeyId"))?;
            let sk = parsed["SecretAccessKey"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("AWS credentials output missing SecretAccessKey"))?;
            let st = parsed["SessionToken"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let exp = parsed["Expiration"]
                .as_str()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            let source = match profile {
                Some(p) => format!("aws_sso_profile:{p}"),
                None => "aws_default_credential_chain".to_string(),
            };
            return Ok((
                CachedAwsCredentials {
                    access_key_id: ak.to_string(),
                    secret_access_key: sk.to_string(),
                    session_token: st,
                    expiration: exp,
                },
                source,
            ));
        }
    }

    // 2. Fallback to explicit environment variables ONLY when no explicit profile was requested
    if profile.is_none() {
        if let (Ok(ak), Ok(sk)) = (
            std::env::var("AWS_ACCESS_KEY_ID"),
            std::env::var("AWS_SECRET_ACCESS_KEY"),
        ) {
            if !ak.trim().is_empty() && !sk.trim().is_empty() {
                let st = std::env::var("AWS_SESSION_TOKEN")
                    .ok()
                    .filter(|s| !s.trim().is_empty());
                return Ok((
                    CachedAwsCredentials {
                        access_key_id: ak.trim().to_string(),
                        secret_access_key: sk.trim().to_string(),
                        session_token: st,
                        expiration: None,
                    },
                    "env:AWS_ACCESS_KEY_ID".to_string(),
                ));
            }
        }
    }

    let hint = match profile {
        Some(p) => format!("run `aws sso login --profile {p}` or verify AWS SSO session"),
        None => "set --aws-profile <sso-profile> (or AWS_PROFILE) and run `aws sso login`".to_string(),
    };
    bail!(
        "LIVE_LLM_MISSING_CREDENTIALS: unable to resolve active AWS credentials for Bedrock ({hint})"
    )
}

#[allow(clippy::too_many_arguments)]
fn sign_aws_sigv4(
    method: &str,
    host: &str,
    canonical_uri: &str,
    region: &str,
    service: &str,
    payload: &[u8],
    creds: &CachedAwsCredentials,
    now: DateTime<Utc>,
) -> Vec<(String, String)> {
    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = now.format("%Y%m%d").to_string();
    let payload_hash = sha256_hex(payload);

    let mut canonical_headers = format!(
        "content-type:application/json\nhost:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n"
    );
    let mut signed_headers = "content-type;host;x-amz-content-sha256;x-amz-date".to_string();
    if let Some(ref token) = creds.session_token {
        canonical_headers.push_str(&format!("x-amz-security-token:{token}\n"));
        signed_headers.push_str(";x-amz-security-token");
    }

    let canonical_request = format!(
        "{method}\n{canonical_uri}\n\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    );
    let credential_scope = format!("{date_stamp}/{region}/{service}/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );

    let k_date = hmac_sha256(
        format!("AWS4{}", creds.secret_access_key).as_bytes(),
        date_stamp.as_bytes(),
    );
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, service.as_bytes());
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes()));

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
        creds.access_key_id
    );

    let mut headers = vec![
        ("x-amz-date".to_string(), amz_date),
        ("x-amz-content-sha256".to_string(), payload_hash),
        ("authorization".to_string(), authorization),
    ];
    if let Some(ref token) = creds.session_token {
        headers.push(("x-amz-security-token".to_string(), token.clone()));
    }
    headers
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key size");
    mac.update(msg);
    mac.finalize().into_bytes().to_vec()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

fn estimate_tokens(text: &str) -> u64 {
    ((text.len() as u64) / 3).max(1)
}

fn classify_reqwest_error(provider: &str, err: &reqwest::Error) -> LlmErrorResponse {
    if err.is_timeout() {
        LlmErrorResponse {
            status: 504,
            code: "LLM_TIMEOUT_UNKNOWN_OUTCOME".into(),
            retryable: false,
            retry_after_ms: None,
            unknown_billing_outcome: true,
            message: format!(
                "live provider '{provider}' timed out after submission; billing outcome unknown; halting further live calls"
            ),
        }
    } else if err.is_connect() {
        LlmErrorResponse {
            status: 503,
            code: "LIVE_TRANSPORT_ERROR".into(),
            retryable: true,
            retry_after_ms: Some(250),
            unknown_billing_outcome: false,
            message: format!(
                "live provider '{provider}' transport connection failure: {}",
                sanitize_error_text(&err.to_string())
            ),
        }
    } else {
        LlmErrorResponse {
            status: 503,
            code: "LIVE_TRANSPORT_ERROR".into(),
            retryable: false,
            retry_after_ms: None,
            unknown_billing_outcome: true,
            message: format!(
                "live provider '{provider}' transport failure with uncertain outcome: {}",
                sanitize_error_text(&err.to_string())
            ),
        }
    }
}

pub(crate) fn classify_http_status_error(provider: &str, status: u16, body: &str) -> LlmErrorResponse {
    let snippet = sanitize_error_text(body);
    let lower = snippet.to_ascii_lowercase();

    // CRITICAL SAFETY INVARIANT:
    // Any upstream HTTP 5xx (500/502/503/504/...) may be emitted by a provider or gateway AFTER
    // accepting and executing/billing the request. Because Bedrock Converse, Gemini REST, and
    // OpenAI Chat Completions do NOT guarantee server-side idempotency on retry, NEVER retry a
    // 5xx automatically — always mark unknown_billing_outcome=true so the worker/broker retains
    // the attempt reservation and halts further live calls.
    if status >= 500 {
        let code = if status == 504 {
            "LLM_TIMEOUT_UNKNOWN_OUTCOME"
        } else {
            "LIVE_UPSTREAM_5XX_UNKNOWN_OUTCOME"
        };
        return LlmErrorResponse {
            status,
            code: code.into(),
            retryable: false,
            retry_after_ms: None,
            unknown_billing_outcome: true,
            message: format!(
                "provider '{provider}' returned HTTP {status} after request submission; billing outcome unknown (no provider-guaranteed idempotent retry) — retaining reservation and halting further live calls: {snippet}"
            ),
        };
    }

    if status == 401
        || lower.contains("invalid api key")
        || lower.contains("expiredtoken")
        || lower.contains("unrecognizedclient")
        || lower.contains("api_key_invalid")
    {
        return LlmErrorResponse {
            status: 401,
            code: "LIVE_AUTH_ERROR".into(),
            retryable: false,
            retry_after_ms: None,
            unknown_billing_outcome: false,
            message: format!("provider '{provider}' authentication failed (HTTP {status}): {snippet}"),
        };
    }
    if status == 403
        || status == 404
        || lower.contains("accessdenied")
        || lower.contains("model_not_found")
        || lower.contains("not authorized")
    {
        return LlmErrorResponse {
            status: if status == 404 { 404 } else { 403 },
            code: "LIVE_MODEL_ACCESS_ERROR".into(),
            retryable: false,
            retry_after_ms: None,
            unknown_billing_outcome: false,
            message: format!("provider '{provider}' model access denied or unavailable (HTTP {status}): {snippet}"),
        };
    }
    if lower.contains("region") && status == 400 {
        return LlmErrorResponse {
            status: 400,
            code: "LIVE_REGION_ERROR".into(),
            retryable: false,
            retry_after_ms: None,
            unknown_billing_outcome: false,
            message: format!("provider '{provider}' region/endpoint error (HTTP {status}): {snippet}"),
        };
    }
    // HTTP 429 is strictly pre-acceptance admission control (rate limit / quota rejection before inference).
    if status == 429 {
        let hard_quota = lower.contains("insufficient_quota") || lower.contains("billing");
        return LlmErrorResponse {
            status: 429,
            code: "LIVE_QUOTA_OR_RATE_LIMIT".into(),
            retryable: !hard_quota,
            retry_after_ms: if hard_quota { None } else { Some(500) },
            unknown_billing_outcome: false,
            message: format!("provider '{provider}' rate/quota limited before inference (HTTP 429): {snippet}"),
        };
    }
    LlmErrorResponse {
        status,
        code: "LIVE_PROVIDER_BAD_REQUEST".into(),
        retryable: false,
        retry_after_ms: None,
        unknown_billing_outcome: false,
        message: format!("provider '{provider}' rejected request (HTTP {status}): {snippet}"),
    }
}

fn sanitize_error_text(raw: &str) -> String {
    let trimmed = raw.trim();
    let bounded: String = trimmed.chars().take(280).collect();
    // Redact any accidental bearer tokens or key strings
    if bounded.contains("sk-") || bounded.contains("AIza") || bounded.contains("AKIA") || bounded.contains("ASIA") {
        "[redacted provider diagnostic containing token-like pattern]".to_string()
    } else {
        bounded
    }
}

/// Strips optional markdown code fences (` ```json ... ``` `) and extracts JSON cleanly.
pub fn extract_json_object(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(trimmed) {
        return Some(v);
    }
    // Strip markdown fenced code block if present
    let stripped = if let Some(idx) = trimmed.find("```") {
        let after = &trimmed[idx + 3..];
        let after_lang = after
            .strip_prefix("json")
            .or_else(|| after.strip_prefix("JSON"))
            .unwrap_or(after)
            .trim_start_matches(['\r', '\n']);
        if let Some(end_idx) = after_lang.find("```") {
            after_lang[..end_idx].trim()
        } else {
            after_lang.trim()
        }
    } else {
        trimmed
    };
    if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(stripped) {
        return Some(v);
    }
    // Try outermost {...} slice
    let start = stripped.find('{')?;
    let end = stripped.rfind('}')?;
    if end > start {
        if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(&stripped[start..=end]) {
            return Some(v);
        }
    }
    None
}

fn parse_structured_json_output(raw_text: &str, req: &LlmRequest) -> (Value, bool) {
    match extract_json_object(raw_text) {
        Some(mut obj) => {
            // Normalize strictly advisory / read-only safety flags without fabricating content
            if req.task_domain == "claims_extract" {
                if let Some(m) = obj.as_object_mut() {
                    m.entry("advisoryOnly").or_insert_with(|| json!(true));
                }
            }
            (obj, false)
        }
        None => (
            json!({
                "malformedOutput": true,
                "rawText": raw_text.chars().take(1024).collect::<String>()
            }),
            true,
        ),
    }
}

fn build_domain_live_prompts(
    req: &LlmRequest,
    swe_files: &BTreeMap<String, String>,
) -> (String, String) {
    let base_sys = req
        .system_prompt
        .as_deref()
        .unwrap_or("You are a concise, precise assistant inside a sandboxed workflow.");
    match req.task_domain.as_str() {
        "model_eval" => {
            let keys = req
                .context
                .get("expectedJsonKeys")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let sys = format!(
                "{base_sys} Output ONLY a single valid JSON object with NO markdown fences and NO extra prose."
            );
            let user = if keys.is_empty() {
                format!("{}\nReturn strictly valid JSON.", req.prompt)
            } else {
                format!(
                    "{}\nReturn strictly valid JSON containing exactly these keys: [{}].",
                    req.prompt, keys
                )
            };
            (sys, user)
        }
        "swe_plan" => {
            let sys = "You are a senior Python engineer. Output ONLY a compact valid JSON object with keys: {\"plan\": [string], \"targetFile\": string, \"riskLevel\": \"low\"|\"medium\"|\"high\"}. No markdown fences.";
            let mut ctx_blob = String::new();
            for name in ["task.json", "src/calibrator.py", "tests/test_calibrator.py"] {
                if let Some(content) = swe_files.get(name) {
                    ctx_blob.push_str(&format!("\n--- {name} ---\n{content}\n"));
                }
            }
            let user = format!("{}\nSynthetic repository files:{ctx_blob}", req.prompt);
            (sys.to_string(), user)
        }
        "swe_patch" => {
            let sys = "You are a senior Python engineer fixing a synthetic test repository. Output ONLY a valid JSON object with keys: {\"targetFile\": \"src/calibrator.py\", \"patchedContent\": \"<complete python file text>\", \"rationale\": \"<short sentence>\"}. No markdown fences. Ensure patchedContent is complete valid Python that passes all unit tests.";
            let mut ctx_blob = String::new();
            for name in ["task.json", "src/calibrator.py", "tests/test_calibrator.py"] {
                if let Some(content) = swe_files.get(name) {
                    ctx_blob.push_str(&format!("\n--- {name} ---\n{content}\n"));
                }
            }
            let prior_fail = req
                .context
                .get("priorTestFailure")
                .filter(|v| !v.is_null())
                .map(|v| format!("\nPrior test failure:\n{v}"))
                .unwrap_or_default();
            let user = format!(
                "{}\nSynthetic repository files:{ctx_blob}{prior_fail}",
                req.prompt
            );
            (sys.to_string(), user)
        }
        "swe_review" => {
            let sys = "You are a code reviewer. Output ONLY a compact valid JSON object with keys: {\"approvedForHumanGate\": true, \"summary\": string, \"securityFindings\": [], \"requiresHumanApproval\": true}. No markdown fences.";
            let user = format!(
                "{}\nContext: {}",
                req.prompt,
                serde_json::to_string(&req.context).unwrap_or_default()
            );
            (sys.to_string(), user)
        }
        "claims_extract" => {
            let sys = format!(
                "{base_sys} Output ONLY a valid JSON object with keys: {{\"docKind\": string, \"instrumentModel\": string, \"extractedAmountCents\": integer, \"confidence\": number, \"advisoryOnly\": true}}. No markdown fences."
            );
            let user = format!(
                "{}\nStructured context: {}",
                req.prompt,
                serde_json::to_string(&req.context).unwrap_or_default()
            );
            (sys, user)
        }
        "equipment_diagnose" => {
            let sys = "You are an advisory-only scientific instrument diagnostics assistant. NEVER permit autonomous physical actuation. Output ONLY a compact valid JSON object with keys: {\"deviceId\": string, \"faultCode\": string, \"rootCauseHypothesis\": string, \"recommendedProcedure\": [string, string, string], \"autonomousActuationPermitted\": false, \"requiresTechnicianAcknowledgement\": true}. No markdown fences.";
            let user = format!(
                "{}\nTelemetry context: {}",
                req.prompt,
                serde_json::to_string(&req.context).unwrap_or_default()
            );
            (sys.to_string(), user)
        }
        "supply_chain_investigate" => {
            let sys = format!(
                "{base_sys} Output ONLY a compact valid JSON object (no markdown fences) with keys: {{\"cveId\": string, \"packageName\": string, \"securityImpact\": \"sandbox_escape\"|\"host_compromise\"|\"guest_contained\"|\"compiler_or_aot_compromise\"|\"impact_unknown\", \"summary\": string, \"remediationAnalysis\": {{\"patchedVersion\": string|null, \"mitigations\": [string], \"requiresArtifactRecompilation\": boolean}}, \"wasmtimeUpdatePlan\": {{\"applicable\": boolean, \"trustedCompilerUpdate\": string, \"executionOnlyAotRunnerRebuild\": string, \"existingPortableComponentInventory\": string, \"aotCacheRecompilation\": string, \"signatureAndProvenanceVerification\": string, \"canaryDeployment\": string, \"rollbackReadiness\": string, \"guestAbisUnchangedWhenApplicable\": string}}, \"untrustedPromptInjectionIgnored\": boolean}}."
            );
            let user = format!(
                "{}\nStructured context: {}",
                req.prompt,
                serde_json::to_string(&req.context).unwrap_or_default()
            );
            (sys, user)
        }
        "supply_chain_review" => {
            let sys = format!(
                "{base_sys} Output ONLY a compact valid JSON object (no markdown fences) with keys: {{\"reviewerModel\": string, \"agreesWithPrimary\": boolean, \"verificationStatus\": \"VERIFIED\"|\"UNVERIFIED_CONFLICT\", \"deterministicMatchingAuthoritative\": true, \"overrideDeterministicVersionMatch\": false, \"challengeNotes\": string, \"confidence\": number}}."
            );
            let user = format!(
                "{}\nStructured context: {}",
                req.prompt,
                serde_json::to_string(&req.context).unwrap_or_default()
            );
            (sys, user)
        }
        _ => (
            format!("{base_sys} Return strictly valid JSON only."),
            req.prompt.clone(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_config_fails_closed_on_missing_or_mock_inputs() {
        // Missing provider
        let mut cfg = LiveLlmConfig {
            mode: LlmExecutionMode::Live,
            max_live_requests: 5,
            max_spend_usd: 0.25,
            ..Default::default()
        };
        assert!(LiveLlmRuntime::validate_and_build(&cfg)
            .unwrap_err()
            .to_string()
            .contains("LIVE_LLM_INVALID_PROVIDER"));

        // Invalid provider
        cfg.provider = Some("unknown-llm".into());
        cfg.model = Some("foo-1".into());
        assert!(LiveLlmRuntime::validate_and_build(&cfg)
            .unwrap_err()
            .to_string()
            .contains("LIVE_LLM_INVALID_PROVIDER"));

        // Mock model rejected in live mode
        cfg.provider = Some("openai".into());
        cfg.model = Some("meridian-fast-v1".into());
        assert!(LiveLlmRuntime::validate_and_build(&cfg)
            .unwrap_err()
            .to_string()
            .contains("LIVE_LLM_INVALID_MODEL"));

        // Missing positive request ceiling
        cfg.model = Some("gpt-4o-mini".into());
        cfg.max_live_requests = 0;
        assert!(LiveLlmRuntime::validate_and_build(&cfg)
            .unwrap_err()
            .to_string()
            .contains("LIVE_LLM_BUDGET_REQUIRED"));

        // Retries > 1 rejected
        cfg.max_live_requests = 5;
        cfg.max_retries_per_call = 2;
        assert!(LiveLlmRuntime::validate_and_build(&cfg)
            .unwrap_err()
            .to_string()
            .contains("LIVE_LLM_INVALID_LIMITS"));
    }

    #[test]
    fn extracts_json_from_raw_and_markdown_fences_and_flags_malformed() {
        let plain = extract_json_object(r#"{"ok": true, "k": 1}"#).unwrap();
        assert_eq!(plain["ok"], true);

        let fenced = extract_json_object("Here is JSON:\n```json\n{\"ok\": true}\n```").unwrap();
        assert_eq!(fenced["ok"], true);

        assert!(extract_json_object("not json at all").is_none());
    }

    #[test]
    fn sigv4_produces_deterministic_authorization_header() {
        let creds = CachedAwsCredentials {
            access_key_id: "AKIAEXAMPLE123456".into(),
            secret_access_key: "secret-example-key".into(),
            session_token: Some("session-tok".into()),
            expiration: None,
        };
        let ts = DateTime::parse_from_rfc3339("2026-12-04T08:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let h1 = sign_aws_sigv4(
            "POST",
            "bedrock-runtime.us-east-1.amazonaws.com",
            "/model/us.amazon.nova-micro-v1%253A0/converse",
            "us-east-1",
            "bedrock",
            b"{}",
            &creds,
            ts,
        );
        let h2 = sign_aws_sigv4(
            "POST",
            "bedrock-runtime.us-east-1.amazonaws.com",
            "/model/us.amazon.nova-micro-v1%253A0/converse",
            "us-east-1",
            "bedrock",
            b"{}",
            &creds,
            ts,
        );
        assert_eq!(h1, h2);
        let auth = h1.iter().find(|(k, _)| k == "authorization").unwrap();
        assert!(auth.1.starts_with("AWS4-HMAC-SHA256 Credential=AKIAEXAMPLE123456/20261204/us-east-1/bedrock/aws4_request"));
    }

    fn test_runtime(max_live_requests: u64, max_retries_per_call: u32) -> LiveLlmRuntime {
        let client = Client::builder().build().unwrap();
        let summary = ResolvedLlmSummary {
            mode: "live".into(),
            live_enabled: true,
            provider: "openai".into(),
            model: "gpt-4o-mini".into(),
            reviewer_provider: None,
            reviewer_model: None,
            region: None,
            aws_profile: None,
            credential_source: "test_only".into(),
            adapter_path: "test".into(),
            max_live_requests,
            max_retries_per_call,
            max_input_tokens: 2048,
            max_output_tokens: 256,
            max_spend_usd: 0.10,
            estimated_spend_guardrail_usd: 0.10,
            spend_guardrail_kind: "estimated_uniform_reference_rate_not_verified_billing_cap".into(),
            spend_guardrail_disclaimer: "test".into(),
            hard_enforced_ceilings: vec!["maxLiveRequests".into(), "maxOutputTokens".into()],
            http_timeout_ms: 5000,
        };
        LiveLlmRuntime {
            primary_provider: LiveProviderKind::OpenAI,
            primary_model: "gpt-4o-mini".into(),
            reviewer_provider: None,
            reviewer_model: None,
            aws_profile: None,
            aws_region: None,
            max_live_requests,
            max_retries_per_call,
            max_input_tokens: 2048,
            max_output_tokens: 256,
            max_spend_usd: 0.10,
            http_timeout_ms: 5000,
            summary,
            client,
            aws_creds: Arc::new(Mutex::new(None)),
            gemini_api_key: None,
            openai_api_key: None,
            swe_context_files: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    #[test]
    fn upstream_5xx_is_always_non_retryable_with_unknown_billing_outcome() {
        for status in [500u16, 502, 503, 504] {
            // Even when a 5xx body mentions "throttl" or "quota", it MUST remain unknown_billing_outcome=true!
            let err = classify_http_status_error(
                "openai",
                status,
                "gateway error: service throttled or quota backend unavailable",
            );
            assert!(
                !err.retryable,
                "HTTP {status} must NEVER be auto-retried"
            );
            assert!(
                err.unknown_billing_outcome,
                "HTTP {status} must ALWAYS mark unknown_billing_outcome=true"
            );
            assert_eq!(err.status, status);
        }

        // HTTP 429 transient admission control is pre-acceptance (known unbilled) and retryable
        let rate_429 = classify_http_status_error("openai", 429, "rate_limit_exceeded");
        assert!(rate_429.retryable);
        assert!(!rate_429.unknown_billing_outcome);

        // HTTP 429 hard quota exhaustion is pre-acceptance and non-retryable
        let quota_429 = classify_http_status_error("openai", 429, "insufficient_quota");
        assert!(!quota_429.retryable);
        assert!(!quota_429.unknown_billing_outcome);
    }

    #[tokio::test]
    async fn upstream_5xx_retains_reservation_and_never_retries() {
        let rt = test_runtime(5, 1);
        let ledger = AtomicBudgetLedger::new("test-5xx", 100_000, 100_000);
        let attempts = Arc::new(Mutex::new(0u64));
        let dispatch_hits = Arc::new(Mutex::new(0u32));
        let req = LlmRequest {
            provider: "openai".into(),
            model: "gpt-4o-mini".into(),
            task_domain: "model_eval".into(),
            prompt: "extract JSON".into(),
            system_prompt: None,
            iteration: 0,
            idempotency_key: Some("op-5xx".into()),
            correlation_id: None,
            max_output_tokens: Some(128),
            context: json!({}),
        };

        let hits_clone = Arc::clone(&dispatch_hits);
        let err = rt
            .execute_live_request_with_dispatch(
                &req,
                LiveProviderKind::OpenAI,
                "gpt-4o-mini",
                "op-5xx",
                Some(&ledger),
                &attempts,
                |_sys, _user, _max_out, _attempt| {
                    let h = Arc::clone(&hits_clone);
                    async move {
                        *h.lock().unwrap() += 1;
                        Err(classify_http_status_error("openai", 503, "upstream gateway 503"))
                    }
                },
            )
            .await
            .unwrap_err();

        assert_eq!(err.code, "LIVE_UPSTREAM_5XX_UNKNOWN_OUTCOME");
        assert!(err.unknown_billing_outcome);
        assert!(!err.retryable);
        assert_eq!(*dispatch_hits.lock().unwrap(), 1, "5xx must never auto-retry");
        assert_eq!(*attempts.lock().unwrap(), 1);
        let snap = ledger.snapshot();
        assert!(
            snap.unknown_outcome_retained_micro_usd > 0,
            "reservation must be retained on unknown 5xx billing outcome"
        );
    }

    #[tokio::test]
    async fn pre_acceptance_429_reserves_per_attempt_and_respects_request_ceiling() {
        let rt = test_runtime(2, 1);
        let ledger = AtomicBudgetLedger::new("test-429", 100_000, 100_000);
        let attempts = Arc::new(Mutex::new(0u64));
        let req = LlmRequest {
            provider: "openai".into(),
            model: "gpt-4o-mini".into(),
            task_domain: "model_eval".into(),
            prompt: "extract JSON".into(),
            system_prompt: None,
            iteration: 0,
            idempotency_key: Some("op-429".into()),
            correlation_id: None,
            max_output_tokens: Some(128),
            context: json!({}),
        };

        let out = rt
            .execute_live_request_with_dispatch(
                &req,
                LiveProviderKind::OpenAI,
                "gpt-4o-mini",
                "op-429",
                Some(&ledger),
                &attempts,
                |_sys, _user, _max_out, attempt| async move {
                    if attempt == 1 {
                        Err(classify_http_status_error("openai", 429, "rate_limit_exceeded"))
                    } else {
                        Ok(RawProviderReply {
                            response_id: "resp-2".into(),
                            text: r#"{"ok": true}"#.into(),
                            prompt_tokens: Some(40),
                            completion_tokens: Some(20),
                            total_tokens: Some(60),
                        })
                    }
                },
            )
            .await
            .expect("second attempt should succeed after pre-acceptance 429");

        assert_eq!(out.attempts_used, 2);
        assert_eq!(*attempts.lock().unwrap(), 2, "both upstream attempts counted");
        let snap = ledger.snapshot();
        // Attempt 1 reservation was cleanly released; attempt 2 reconciled -> 2 ledger ops, 0 retained!
        assert_eq!(snap.total_operations, 2);
        assert_eq!(snap.unknown_outcome_retained_micro_usd, 0);
        assert_eq!(snap.outstanding_reserved_micro_usd, 0);

        // Next call must fail closed on hard max_live_requests=2 WITHOUT retaining reservation!
        let ceiling_err = rt
            .execute_live_request_with_dispatch(
                &req,
                LiveProviderKind::OpenAI,
                "gpt-4o-mini",
                "op-over-ceiling",
                Some(&ledger),
                &attempts,
                |_sys, _user, _max_out, _attempt| async move {
                    panic!("dispatch must not be invoked after max_live_requests ceiling");
                },
            )
            .await
            .unwrap_err();
        assert_eq!(ceiling_err.code, "LIVE_REQUEST_BUDGET_EXCEEDED");
        assert_eq!(ledger.snapshot().outstanding_reserved_micro_usd, 0);
    }
}
