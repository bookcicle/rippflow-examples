use anyhow::Result;
use clap::Parser;
use llm_providers::{
    live::{
        DEFAULT_MAX_INPUT_TOKENS, DEFAULT_MAX_LIVE_RETRIES, DEFAULT_MAX_OUTPUT_TOKENS,
        DEFAULT_WORKER_UPSTREAM_TIMEOUT_MS,
    },
    LiveLlmConfig, LlmExecutionMode,
};
use std::path::PathBuf;
use test_harness::llm_worker::{start_worker, WorkerConfig};

#[derive(Parser)]
#[command(
    name = "rf-llm-worker",
    about = "External async_tool (llm_inference) worker for Rippflow WASM reference applications"
)]
struct Args {
    #[arg(long, default_value = "127.0.0.1:0")]
    bind: String,
    /// Path to durable SQLite job deduplication & telemetry store.
    #[arg(long)]
    jobs_db: PathBuf,
    /// Optional read-only synthetic SWE workspace for swe_plan/swe_patch context.
    #[arg(long)]
    swe_workspace: Option<PathBuf>,
    /// Optional file where the bound http://127.0.0.1:<port> URL is written once ready.
    #[arg(long)]
    addr_file: Option<PathBuf>,
    /// Execution mode: "mock" (strict default, zero outbound calls) or "live" (explicit opt-in).
    #[arg(long, default_value = "mock")]
    mode: String,
    /// Required in --mode live: bedrock | gemini | openai.
    #[arg(long)]
    provider: Option<String>,
    /// Required in --mode live: exact provider model or Bedrock inference profile ID.
    #[arg(long)]
    model: Option<String>,
    /// Optional distinct reviewer provider for App 07 dual-model verification.
    #[arg(long)]
    reviewer_provider: Option<String>,
    /// Optional distinct reviewer model ID for App 07 dual-model verification.
    #[arg(long)]
    reviewer_model: Option<String>,
    /// Optional AWS SSO / CLI profile name for Bedrock live mode.
    #[arg(long)]
    aws_profile: Option<String>,
    /// Optional AWS region for Bedrock live mode.
    #[arg(long)]
    aws_region: Option<String>,
    /// HARD ceiling on upstream live inference attempts (including retries). Required > 0 in live mode.
    #[arg(long = "max-requests", visible_alias = "max-live-requests", default_value_t = 0)]
    max_requests: u64,
    /// HARD maximum retries per logical operation (0 or 1; pre-acceptance failures only).
    #[arg(long = "max-retries", visible_alias = "max-live-retries", default_value_t = DEFAULT_MAX_LIVE_RETRIES)]
    max_retries: u32,
    /// HARD per-request input token ceiling in live mode.
    #[arg(long, default_value_t = DEFAULT_MAX_INPUT_TOKENS)]
    max_input_tokens: u64,
    /// HARD per-request output token ceiling in live mode.
    #[arg(long, default_value_t = DEFAULT_MAX_OUTPUT_TOKENS)]
    max_output_tokens: u64,
    /// Estimated USD spend guardrail using a uniform reference rate ($0.50/1M in, $1.50/1M out) per attempt.
    /// NOT a model-specific or verified provider dollar ceiling; hard enforced limits are --max-requests and token caps.
    #[arg(long = "estimated-spend-guardrail-usd", visible_alias = "max-spend-usd", default_value_t = 0.25)]
    estimated_spend_guardrail_usd: f64,
    /// Upstream provider HTTPS timeout in milliseconds (decoupled from wasm-micro 3000ms cap; default: 30000).
    #[arg(long = "upstream-timeout-ms", visible_alias = "live-http-timeout-ms", default_value_t = DEFAULT_WORKER_UPSTREAM_TIMEOUT_MS)]
    upstream_timeout_ms: u64,
    /// Internal token ledger cap for mock/live accounting.
    #[arg(long, default_value_t = 1_000_000)]
    budget_tokens: u64,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let mode = LlmExecutionMode::parse(&args.mode)?;

    let budget_micro_usd = if mode == LlmExecutionMode::Live && args.estimated_spend_guardrail_usd > 0.0 {
        ((args.estimated_spend_guardrail_usd * 1_000_000.0).round() as u64).max(1)
    } else {
        5_000_000
    };

    let llm_live = LiveLlmConfig {
        mode,
        provider: args.provider,
        model: args.model,
        reviewer_provider: args.reviewer_provider,
        reviewer_model: args.reviewer_model,
        aws_profile: args.aws_profile,
        aws_region: args.aws_region,
        max_live_requests: args.max_requests,
        max_retries_per_call: args.max_retries,
        max_input_tokens: args.max_input_tokens,
        max_output_tokens: args.max_output_tokens,
        max_spend_usd: args.estimated_spend_guardrail_usd,
        http_timeout_ms: args.upstream_timeout_ms,
    };

    let (addr, ctx, handle) = start_worker(WorkerConfig {
        bind_addr: args.bind,
        jobs_db_path: args.jobs_db,
        swe_workspace: args.swe_workspace,
        budget_max_micro_usd: budget_micro_usd,
        budget_max_tokens: args.budget_tokens,
        llm_live,
    })
    .await?;

    let summary = ctx.config_summary();
    eprintln!(
        "[rf-llm-worker] mode={} provider={} model={}{}{}{} credentialSource={} hardMaxRequests={} hardMaxOutTokens={} upstreamTimeoutMs={} estSpendGuardrailUsd={:.2}",
        summary.mode,
        summary.provider,
        summary.model,
        summary
            .reviewer_model
            .as_deref()
            .map(|rm| format!(
                " reviewer={}:{}",
                summary.reviewer_provider.as_deref().unwrap_or(&summary.provider),
                rm
            ))
            .unwrap_or_default(),
        summary
            .region
            .as_deref()
            .map(|r| format!(" region={r}"))
            .unwrap_or_default(),
        summary
            .aws_profile
            .as_deref()
            .map(|p| format!(" awsProfile={p}"))
            .unwrap_or_default(),
        summary.credential_source,
        summary.max_live_requests,
        summary.max_output_tokens,
        summary.http_timeout_ms,
        summary.estimated_spend_guardrail_usd,
    );

    let base_url = format!("http://{addr}");
    if let Some(ref f) = args.addr_file {
        std::fs::write(f, &base_url)?;
    }
    println!("{base_url}");
    let _ = tokio::signal::ctrl_c().await;
    handle.abort();
    Ok(())
}
