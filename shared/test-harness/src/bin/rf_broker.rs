use anyhow::Result;
use clap::Parser;
use std::path::PathBuf;
use test_harness::broker::{start_broker, BrokerConfig};

#[derive(Parser)]
#[command(name = "rf-broker", about = "Local host-brokered HTTP capability server for Rippflow WASM reference apps")]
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
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let (addr, _ctx, handle) = start_broker(BrokerConfig {
        bind_addr: args.bind,
        dataset_root: args.dataset_root,
        output_root: args.output_root,
        etl_db_path: args.etl_db,
        swe_isolated_workspace: args.swe_workspace,
        budget_max_micro_usd: args.budget_micro_usd,
        budget_max_tokens: args.budget_tokens,
    })
    .await?;

    let base_url = format!("http://{addr}");
    if let Some(ref f) = args.addr_file {
        std::fs::write(f, &base_url)?;
    }
    println!("{base_url}");
    let _ = tokio::signal::ctrl_c().await;
    handle.abort();
    Ok(())
}
