use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use test_harness::verify::{
    verify_enterprise_etl, verify_equipment_diagnostics, verify_insurance_claims,
    verify_million_file_processing, verify_model_evaluation, verify_supply_chain_security,
    verify_swe_agent,
};

#[derive(Parser)]
#[command(name = "rf-cert-harness", about = "Independent business-output verifier for Rippflow WASM reference applications")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    VerifyMillionFile {
        #[arg(long)]
        dataset: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
    VerifyEtl {
        #[arg(long)]
        dataset: PathBuf,
        #[arg(long)]
        etl_db: PathBuf,
        #[arg(long, default_value = "etl-ground-truth.json")]
        ground_truth: String,
    },
    VerifySwe {
        #[arg(long)]
        workspace: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
    VerifyClaims {
        #[arg(long)]
        dataset: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
    VerifyDiagnostics {
        #[arg(long)]
        output: PathBuf,
    },
    VerifyModelEval {
        #[arg(long)]
        dataset: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
    VerifySupplyChain {
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        registry_db: PathBuf,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let res = match cli.cmd {
        Cmd::VerifyMillionFile { dataset, output } => {
            verify_million_file_processing(&dataset, &output)?
        }
        Cmd::VerifyEtl {
            dataset,
            etl_db,
            ground_truth,
        } => verify_enterprise_etl(&dataset, &etl_db, &ground_truth)?,
        Cmd::VerifySwe { workspace, output } => verify_swe_agent(&workspace, &output)?,
        Cmd::VerifyClaims { dataset, output } => verify_insurance_claims(&dataset, &output)?,
        Cmd::VerifyDiagnostics { output } => verify_equipment_diagnostics(&output)?,
        Cmd::VerifyModelEval { dataset, output } => verify_model_evaluation(&dataset, &output)?,
        Cmd::VerifySupplyChain {
            output,
            registry_db,
        } => verify_supply_chain_security(&output, &registry_db)?,
    };
    println!("{}", serde_json::to_string_pretty(&res)?);
    if !res.passed {
        std::process::exit(1);
    }
    Ok(())
}
