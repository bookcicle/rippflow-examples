use anyhow::Result;
use clap::{Parser, Subcommand};
use meridian_gen::{
    clean_dataset, estimate_disk_usage, generate_dataset, generate_stream_event, verify_dataset,
    DatasetProfile, GenerationConfig,
};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "meridian-gen",
    about = "Meridian Scientific multithreaded synthetic enterprise dataset and event-stream generator"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Estimate disk usage before generating a dataset profile
    Estimate {
        #[arg(long, value_enum, default_value = "smoke")]
        profile: DatasetProfile,
        #[arg(long)]
        files: Option<usize>,
        #[arg(long)]
        etl_records: Option<usize>,
        #[arg(long)]
        devices: Option<usize>,
        #[arg(long)]
        claims: Option<usize>,
        #[arg(long, default_value_t = 512)]
        avg_file_bytes: usize,
        #[arg(long, value_delimiter = ',')]
        domains: Vec<String>,
    },
    /// Generate a seeded synthetic Meridian Scientific dataset on disk
    Generate {
        #[arg(long, value_enum, default_value = "smoke")]
        profile: DatasetProfile,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value_t = 20261203)]
        seed: u64,
        #[arg(long)]
        files: Option<usize>,
        #[arg(long)]
        etl_records: Option<usize>,
        #[arg(long)]
        devices: Option<usize>,
        #[arg(long)]
        claims: Option<usize>,
        #[arg(long, default_value_t = 0.04)]
        defect_rate: f64,
        #[arg(long, default_value_t = 0.05)]
        duplicate_rate: f64,
        #[arg(long, default_value_t = 0.02)]
        missing_rate: f64,
        #[arg(long, default_value_t = 1)]
        batch: u32,
        #[arg(long, default_value_t = false)]
        incremental: bool,
        #[arg(long, value_delimiter = ',')]
        domains: Vec<String>,
    },
    /// Verify dataset manifest checksums and physical files
    Verify {
        #[arg(long)]
        out: PathBuf,
    },
    /// Safely clean a generated Meridian Scientific dataset directory
    Clean {
        #[arg(long)]
        out: PathBuf,
    },
    /// Emit an on-demand simulated enterprise event stream (10 event types)
    Stream {
        #[arg(long, default_value = "accelerated")]
        mode: String,
        #[arg(long, default_value_t = 100)]
        rate: u64,
        #[arg(long, default_value_t = 20)]
        count: u64,
        #[arg(long, default_value_t = 20261203)]
        seed: u64,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Estimate {
            profile,
            files,
            etl_records,
            devices,
            claims,
            avg_file_bytes,
            domains,
        } => {
            let mut cfg = GenerationConfig::for_profile(profile, 20261203);
            if let Some(v) = files {
                cfg.profile.files = v;
            }
            if let Some(v) = etl_records {
                cfg.profile.etl_records = v;
            }
            if let Some(v) = devices {
                cfg.profile.devices = v;
            }
            if let Some(v) = claims {
                cfg.profile.claims = v;
            }
            cfg.avg_file_bytes = avg_file_bytes;
            if !domains.is_empty() {
                cfg.domains = domains;
            }
            let est = estimate_disk_usage(&cfg);
            println!("{}", serde_json::to_string_pretty(&est)?);
        }
        Commands::Generate {
            profile,
            out,
            seed,
            files,
            etl_records,
            devices,
            claims,
            defect_rate,
            duplicate_rate,
            missing_rate,
            batch,
            incremental,
            domains,
        } => {
            let mut cfg = GenerationConfig::for_profile(profile, seed);
            if let Some(v) = files {
                cfg.profile.files = v;
            }
            if let Some(v) = etl_records {
                cfg.profile.etl_records = v;
            }
            if let Some(v) = devices {
                cfg.profile.devices = v;
            }
            if let Some(v) = claims {
                cfg.profile.claims = v;
            }
            cfg.defect_rate = defect_rate;
            cfg.duplicate_rate = duplicate_rate;
            cfg.missing_rate = missing_rate;
            cfg.batch = batch;
            cfg.incremental = incremental;
            if !domains.is_empty() {
                cfg.domains = domains;
            }
            let summary = generate_dataset(&out, &cfg)?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        Commands::Verify { out } => {
            let report = verify_dataset(&out)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            if !report.ok {
                std::process::exit(1);
            }
        }
        Commands::Clean { out } => {
            clean_dataset(&out)?;
            println!("{{\"ok\":true,\"cleaned\":\"{}\"}}", out.display());
        }
        Commands::Stream {
            mode,
            rate,
            count,
            seed,
        } => {
            let delay = if mode.eq_ignore_ascii_case("realtime") && rate > 0 {
                Some(Duration::from_micros(1_000_000 / rate.max(1)))
            } else {
                None
            };
            for seq in 0..count {
                let evt = generate_stream_event(seed, seq);
                println!("{}", serde_json::to_string(&evt)?);
                if let Some(d) = delay {
                    thread::sleep(d);
                }
            }
        }
    }
    Ok(())
}
