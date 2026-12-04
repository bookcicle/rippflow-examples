use anyhow::Result;
use clap::Parser;
use llm_providers::{
    live::{
        DEFAULT_LIVE_HTTP_TIMEOUT_MS, DEFAULT_MAX_INPUT_TOKENS, DEFAULT_MAX_LIVE_RETRIES,
        DEFAULT_MAX_OUTPUT_TOKENS,
    },
    LiveLlmConfig, LlmExecutionMode,
};
use std::path::PathBuf;
use test_harness::broker::{start_broker, BrokerConfig};

#[derive(Parser)]
#[command(
    name = "rf-broker",
    about = "Local host-brokered HTTP capability server for Rippflow WASM reference apps"
)]
struct Args {
    #[arg(long, default_value = "127.0.0.1:0")]
    bind: String,
    #[arg(long)]
    dataset_root: PathBuf,
    #[arg(long)]
    output_root: PathBuf,
    #[arg(long)]
    etl_db: PathBuf,
    #[arg(long)]
    swe_workspace: Option<PathBuf>,
    #[arg(long, default_value_t = 5_000_000)]
    budget_micro_usd: u64,
    #[arg(long, default_value_t = 1_000_000)]
    budget_tokens: u64,
    #[arg(long)]
    addr_file: Option<PathBuf>,

    /// Explicit LLM execution mode: "mock" (default, zero outbound calls) or "live" (explicit opt-in).
    #[arg(long, default_value = "mock")]
    llm_mode: String,
    /// Required in --llm-mode live: bedrock | gemini | openai.
    #[arg(long)]
    llm_provider: Option<String>,
    /// Required in --llm-mode live: exact provider model or Bedrock inference profile ID.
    #[arg(long)]
    llm_model: Option<String>,
    /// Optional distinct reviewer provider for App 07 dual-model live verification.
    #[arg(long)]
    llm_reviewer_provider: Option<String>,
    /// Optional distinct reviewer model ID for App 07 dual-model live verification.
    #[arg(long)]
    llm_reviewer_model: Option<String>,
    /// Optional AWS SSO / CLI profile name for Bedrock live mode.
    #[arg(long)]
    aws_profile: Option<String>,
    /// Optional AWS region for Bedrock live mode (defaults to AWS_REGION / profile region / us-east-1).
    #[arg(long)]
    aws_region: Option<String>,
    /// Hard ceiling on live upstream inference requests (including retries). Required > 0 in live mode.
    #[arg(long, default_value_t = 0)]
    max_live_requests: u64,
    /// Maximum retries per logical live call (0 or 1).
    #[arg(long, default_value_t = DEFAULT_MAX_LIVE_RETRIES)]
    max_live_retries: u32,
    /// Conservative per-request input token limit in live mode.
    #[arg(long, default_value_t = DEFAULT_MAX_INPUT_TOKENS)]
    max_input_tokens: u64,
    /// Conservative per-request output token limit in live mode.
    #[arg(long, default_value_t = DEFAULT_MAX_OUTPUT_TOKENS)]
    max_output_tokens: u64,
    /// Estimated USD spend guardrail using a uniform reference rate ($0.50/1M in, $1.50/1M out) per attempt.
    /// NOT a model-specific or verified provider dollar ceiling; hard limits are --max-live-requests and token caps.
    #[arg(long = "estimated-spend-guardrail-usd", visible_alias = "max-spend-usd", default_value_t = 0.0)]
    max_spend_usd: f64,
    /// Per-request upstream HTTPS timeout in milliseconds in live mode.
    #[arg(long, default_value_t = DEFAULT_LIVE_HTTP_TIMEOUT_MS)]
    live_http_timeout_ms: u64,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let mode = LlmExecutionMode::parse(&args.llm_mode)?;

    let budget_micro_usd = if mode == LlmExecutionMode::Live && args.max_spend_usd > 0.0 {
        let from_usd = (args.max_spend_usd * 1_000_000.0).round() as u64;
        from_usd.min(args.budget_micro_usd).max(1)
    } else {
        args.budget_micro_usd
    };

    let llm_live = LiveLlmConfig {
        mode,
        provider: args.llm_provider,
        model: args.llm_model,
        reviewer_provider: args.llm_reviewer_provider,
        reviewer_model: args.llm_reviewer_model,
        aws_profile: args.aws_profile,
        aws_region: args.aws_region,
        max_live_requests: args.max_live_requests,
        max_retries_per_call: args.max_live_retries,
        max_input_tokens: args.max_input_tokens,
        max_output_tokens: args.max_output_tokens,
        max_spend_usd: args.max_spend_usd,
        http_timeout_ms: args.live_http_timeout_ms,
    };

    let (addr, ctx, handle) = start_broker(BrokerConfig {
        bind_addr: args.bind,
        dataset_root: args.dataset_root,
        output_root: args.output_root,
        etl_db_path: args.etl_db,
        swe_isolated_workspace: args.swe_workspace,
        budget_max_micro_usd: budget_micro_usd,
        budget_max_tokens: args.budget_tokens,
        llm_live,
    })
    .await?;

    let summary = ctx.llm.config_summary();
    eprintln!(
        "[rf-broker] mode={} provider={} model={}{}{} credentialSource={} hardMaxLiveRequests={} estSpendGuardrailUsd={:.2}",
        summary.mode,
        summary.provider,
        summary.model,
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
