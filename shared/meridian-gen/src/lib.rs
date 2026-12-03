//! Meridian Scientific — Seeded, Multithreaded Enterprise Synthetic Dataset & Event Stream Generator.
//!
//! Produces logically interconnected, realistic synthetic datasets for all six Rippflow WASM-first
//! enterprise reference applications (zero real PII, zero paid APIs, deterministic across thread counts).

pub mod prng {
    /// Deterministic SplitMix64 generator seeded per `(base_seed, domain_tag, entity_index)` so
    /// multithreaded Rayon generation is bit-for-bit reproducible regardless of CPU core count.
    #[derive(Clone, Debug)]
    pub struct SplitMix64 {
        state: u64,
    }

    impl SplitMix64 {
        pub fn from_coords(base_seed: u64, domain: u64, index: u64) -> Self {
            let mixed = base_seed
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                ^ domain.wrapping_mul(0xBF58_476D_1CE4_E5B9)
                ^ index.wrapping_mul(0x94D0_49BB_1331_11EB);
            let mut rng = Self {
                state: mixed.wrapping_add(0xD1B5_4A32_D192_ED03),
            };
            let _ = rng.next_u64();
            rng
        }

        #[inline]
        pub fn next_u64(&mut self) -> u64 {
            self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        #[inline]
        pub fn next_f64(&mut self) -> f64 {
            (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64)
        }

        #[inline]
        pub fn range_u64(&mut self, lo: u64, hi_exclusive: u64) -> u64 {
            if hi_exclusive <= lo {
                return lo;
            }
            lo + (self.next_u64() % (hi_exclusive - lo))
        }

        #[inline]
        pub fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
            let idx = (self.next_u64() as usize) % slice.len();
            &slice[idx]
        }

        #[inline]
        pub fn chance(&mut self, probability: f64) -> bool {
            self.next_f64() < probability
        }
    }
}

use anyhow::{bail, ensure, Context, Result};
use clap::ValueEnum;
use prng::SplitMix64;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

pub const DATASET_MARKER_FILE: &str = ".meridian-dataset-marker";

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DatasetProfile {
    Smoke,
    Small,
    Standard,
    Large,
    Enterprise,
}

impl DatasetProfile {
    pub fn defaults(self) -> ProfileSpec {
        match self {
            DatasetProfile::Smoke => ProfileSpec {
                name: "smoke".into(),
                files: 100,
                etl_records: 765,
                devices: 2,
                claims: 10,
            },
            DatasetProfile::Small => ProfileSpec {
                name: "small".into(),
                files: 1_000,
                etl_records: 7_650,
                devices: 10,
                claims: 100,
            },
            DatasetProfile::Standard => ProfileSpec {
                name: "standard".into(),
                files: 10_000,
                etl_records: 76_500,
                devices: 50,
                claims: 500,
            },
            DatasetProfile::Large => ProfileSpec {
                name: "large".into(),
                files: 100_000,
                etl_records: 765_000,
                devices: 200,
                claims: 2_000,
            },
            DatasetProfile::Enterprise => ProfileSpec {
                name: "enterprise".into(),
                files: 1_000_000,
                etl_records: 7_650_000,
                devices: 1_000,
                claims: 10_000,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSpec {
    pub name: String,
    pub files: usize,
    pub etl_records: usize,
    pub devices: usize,
    pub claims: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationConfig {
    pub profile: ProfileSpec,
    pub seed: u64,
    pub defect_rate: f64,
    pub duplicate_rate: f64,
    pub missing_rate: f64,
    pub avg_file_bytes: usize,
    pub batch: u32,
    pub incremental: bool,
    pub domains: Vec<String>,
}

impl GenerationConfig {
    pub fn for_profile(profile: DatasetProfile, seed: u64) -> Self {
        Self {
            profile: profile.defaults(),
            seed,
            defect_rate: 0.04,
            duplicate_rate: 0.05,
            missing_rate: 0.02,
            avg_file_bytes: 512,
            batch: 1,
            incremental: false,
            domains: vec![
                "files".into(),
                "etl".into(),
                "claims".into(),
                "devices".into(),
                "eval".into(),
                "repos".into(),
            ],
        }
    }

    pub fn includes_domain(&self, name: &str) -> bool {
        self.domains.is_empty()
            || self
                .domains
                .iter()
                .any(|d| d.eq_ignore_ascii_case("all") || d.eq_ignore_ascii_case(name))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskEstimate {
    pub profile: String,
    pub files_count: usize,
    pub etl_records: usize,
    pub devices: usize,
    pub claims: usize,
    pub estimated_files_bytes: u64,
    pub estimated_etl_bytes: u64,
    pub estimated_claims_bytes: u64,
    pub estimated_devices_bytes: u64,
    pub estimated_eval_and_repo_bytes: u64,
    pub estimated_total_bytes: u64,
    pub estimated_total_mib: f64,
}

pub fn estimate_disk_usage(cfg: &GenerationConfig) -> DiskEstimate {
    let files_bytes = if cfg.includes_domain("files") {
        (cfg.profile.files as u64).saturating_mul((cfg.avg_file_bytes.max(256) + 220) as u64)
    } else {
        0
    };
    let etl_bytes = if cfg.includes_domain("etl") {
        (cfg.profile.etl_records as u64).saturating_mul(210)
    } else {
        0
    };
    let claims_bytes = if cfg.includes_domain("claims") {
        (cfg.profile.claims as u64).saturating_mul(3_200)
    } else {
        0
    };
    let devices_bytes = if cfg.includes_domain("devices") {
        (cfg.profile.devices as u64).saturating_mul(1_800) + 12_000
    } else {
        0
    };
    let eval_repo_bytes = 64 * 1024;
    let total = files_bytes + etl_bytes + claims_bytes + devices_bytes + eval_repo_bytes;
    DiskEstimate {
        profile: cfg.profile.name.clone(),
        files_count: cfg.profile.files,
        etl_records: cfg.profile.etl_records,
        devices: cfg.profile.devices,
        claims: cfg.profile.claims,
        estimated_files_bytes: files_bytes,
        estimated_etl_bytes: etl_bytes,
        estimated_claims_bytes: claims_bytes,
        estimated_devices_bytes: devices_bytes,
        estimated_eval_and_repo_bytes: eval_repo_bytes,
        estimated_total_bytes: total,
        estimated_total_mib: (total as f64) / (1024.0 * 1024.0),
    }
}

const LABS: &[&str] = &[
    "Zurich Cryo-Analytics Lab",
    "Boston BioMass Research Institute",
    "Munich Precision Photonics GmbH",
    "Kyoto Quantum Materials Center",
    "Basel Molecular Diagnostics AG",
    "Cambridge Proteomics Consortium",
    "Toronto Cleanroom Metrology",
    "Singapore Semiconductor Assays",
    "Austin Ion-Trap Spectroscopy",
    "Stockholm Environmental Lab",
];

const REGIONS: &[&str] = &["EMEA", "NA-EAST", "NA-WEST", "APAC", "DACH", "NORDICS"];

const INSTRUMENTS: &[(&str, &str, u64)] = &[
    ("MS-9000", "Meridian Quadrupole Mass Spectrometer", 185_000_00),
    ("LC-4200", "Meridian Ultra-High Pressure Chromatograph", 92_500_00),
    ("CR-770", "Meridian Closed-Cycle Helium Cryostat", 140_000_00),
    ("OI-3100", "Meridian Laser Optical Interferometer", 68_400_00),
    ("NMR-500", "Meridian Benchtop 500MHz Spectrometer", 215_000_00),
    ("PCR-880", "Meridian Digital Thermal Cycler Array", 44_200_00),
    ("SEM-120", "Meridian Compact Electron Microscope", 310_000_00),
    ("CAL-20", "Meridian Traceable Reference Calibrator", 18_900_00),
];

const FAULT_CODES: &[(&str, &str, &str, bool)] = &[
    ("E-THERM-401", "Cryostat Cold-Head Thermal Drift", "local_deterministic", false),
    ("E-VAC-204", "Turbomolecular Pump Foreline Pressure Spike", "cloud_assisted", true),
    ("E-CAL-109", "Reference Wavelength Offset Beyond +/-0.4nm", "local_deterministic", false),
    ("E-RF-512", "Quadrupole RF Amplifier Harmonic Instability", "cloud_assisted", true),
    ("E-FLOW-308", "Solvent Degasser Micro-Bubble Fault", "local_deterministic", false),
    ("E-OPT-615", "Interferometer Beam-Splitter Contamination", "cloud_assisted", true),
];

const FILE_EXTS: &[&str] = &["json", "csv", "xml", "pdf", "txt", "log", "bin"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileManifestEntry {
    pub file_id: String,
    pub rel_path: String,
    pub format: String,
    pub size_bytes: usize,
    pub sha256: String,
    pub expected_disposition: String,
    pub defect_kind: Option<String>,
    pub device_id: String,
    pub customer_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatasetSummary {
    pub schema_version: u32,
    pub company: String,
    pub profile: ProfileSpec,
    pub seed: u64,
    pub batch: u32,
    pub incremental: bool,
    pub files_generated: usize,
    pub files_expected_completed: usize,
    pub files_expected_failed: usize,
    pub files_expected_excluded: usize,
    pub etl_total_rows: usize,
    pub etl_expected_valid_orders: usize,
    pub etl_expected_quarantined: usize,
    pub etl_expected_deduplicated: usize,
    pub claims_generated: usize,
    pub devices_generated: usize,
    pub eval_tasks_generated: usize,
    pub manifest_sha256: String,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

/// Builds a structurally valid minimal `%PDF-1.4` document containing Meridian Scientific
/// calibration certificate text so PDF parsers and binary/checksum pipelines see a real PDF.
fn build_valid_pdf_bytes(cert_id: &str, device_id: &str, lab: &str, temp_k: f64, pressure_pa: f64) -> Vec<u8> {
    let body_text = format!(
        "Meridian Scientific Certificate {cert_id} | Instrument {device_id} | Facility {lab} | Temp {temp_k:.2}K | Vacuum {pressure_pa:.4}Pa"
    );
    let stream = format!("BT /F1 11 Tf 42 740 Td ({body_text}) Tj ET\n");
    let mut out = Vec::with_capacity(640);
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = Vec::with_capacity(5);
    offsets.push(out.len());
    out.extend_from_slice(b"1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n");
    offsets.push(out.len());
    out.extend_from_slice(b"2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n");
    offsets.push(out.len());
    out.extend_from_slice(
        b"3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >> endobj\n",
    );
    offsets.push(out.len());
    out.extend_from_slice(
        format!(
            "4 0 obj << /Length {} >> stream\n{stream}endstream endobj\n",
            stream.len()
        )
        .as_bytes(),
    );
    offsets.push(out.len());
    out.extend_from_slice(b"5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj\n");
    let xref_pos = out.len();
    out.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer << /Size 6 /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n").as_bytes(),
    );
    out
}

fn generate_single_file_payload(
    cfg: &GenerationConfig,
    idx: usize,
    device_count: usize,
) -> (FileManifestEntry, Option<Vec<u8>>) {
    let mut rng = SplitMix64::from_coords(cfg.seed, 0xF11E, (cfg.batch as u64) << 32 | idx as u64);
    let ext = FILE_EXTS[idx % FILE_EXTS.len()];
    let bucket = format!("{:03}", idx / 256);
    let file_id = format!("MSF-B{:02}-{:07}", cfg.batch, idx);
    let rel_path = format!("files/data/{bucket}/{file_id}.{ext}");
    let device_idx = idx % device_count.max(1);
    let device_id = format!("MS-DEV-{:05}", device_idx + 1);
    let customer_id = format!("CUST-{:05}", (idx % 200) + 1);
    let lab = *rng.pick(LABS);
    let region = *rng.pick(REGIONS);
    let (model, desc, _) = *rng.pick(INSTRUMENTS);
    let temp_k = 4.10 + (rng.range_u64(0, 29500) as f64) / 100.0;
    let pressure_pa = 0.0001 + (rng.range_u64(1, 5000) as f64) / 10000.0;

    // Determine deterministic disposition: missing, corrupt, duplicate-content, or valid.
    let roll = rng.next_f64();
    if roll < cfg.missing_rate {
        let entry = FileManifestEntry {
            file_id,
            rel_path,
            format: ext.to_string(),
            size_bytes: 0,
            sha256: "MISSING".to_string(),
            expected_disposition: "failed".to_string(),
            defect_kind: Some("missing_input".to_string()),
            device_id,
            customer_id,
        };
        return (entry, None);
    }
    if roll < cfg.missing_rate + cfg.defect_rate {
        let mut corrupt_bytes = format!(
            "CORRUPT_MERIDIAN_FRAME::{file_id}::UNTERMINATED={{bad_json"
        )
        .into_bytes();
        corrupt_bytes.extend_from_slice(&[0x00, 0xff]);
        let entry = FileManifestEntry {
            file_id,
            rel_path,
            format: ext.to_string(),
            size_bytes: corrupt_bytes.len(),
            sha256: sha256_hex(&corrupt_bytes),
            expected_disposition: "failed".to_string(),
            defect_kind: Some("corrupt_payload".to_string()),
            device_id,
            customer_id,
        };
        return (entry, Some(corrupt_bytes));
    }

    let is_excluded = ext == "log" && ((idx / FILE_EXTS.len()) % 5 == 0);
    let bytes: Vec<u8> = match ext {
        "json" => serde_json::to_vec_pretty(&json!({
            "schema": "meridian.assay.v1",
            "fileId": file_id,
            "deviceId": device_id,
            "model": model,
            "instrument": desc,
            "customerId": customer_id,
            "facility": lab,
            "region": region,
            "temperatureK": (temp_k * 100.0).round() / 100.0,
            "vacuumPa": (pressure_pa * 10000.0).round() / 10000.0,
            "calibrationPassed": true,
            "batch": cfg.batch,
        }))
        .unwrap_or_default(),
        "csv" => format!(
            "sample_id,device_id,customer_id,model,temp_k,vacuum_pa,status\n\
             {file_id}-A,{device_id},{customer_id},{model},{temp_k:.2},{pressure_pa:.4},OK\n\
             {file_id}-B,{device_id},{customer_id},{model},{:.2},{:.4},OK\n",
            temp_k + 0.15,
            pressure_pa * 1.02
        )
        .into_bytes(),
        "xml" => format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <meridianCalibration id=\"{file_id}\" batch=\"{}\">\n\
               <instrument id=\"{device_id}\" model=\"{model}\">{desc}</instrument>\n\
               <facility region=\"{region}\">{lab}</facility>\n\
               <metrics tempK=\"{temp_k:.2}\" vacuumPa=\"{pressure_pa:.4}\" />\n\
             </meridianCalibration>\n",
            cfg.batch
        )
        .into_bytes(),
        "pdf" => build_valid_pdf_bytes(&file_id, &device_id, lab, temp_k, pressure_pa),
        "txt" => format!(
            "Meridian Scientific Field Assay Note\n\
             Document: {file_id}\n\
             Instrument: {device_id} ({model} - {desc})\n\
             Customer: {customer_id} / {lab} ({region})\n\
             Observation: Baseline drift within ISO-17025 tolerance at {temp_k:.2} K / {pressure_pa:.4} Pa.\n"
        )
        .into_bytes(),
        "log" => format!(
            "2026-11-15T08:{:02}:{:02}Z INFO device={device_id} facility=\"{lab}\" temp_k={temp_k:.2} vac_pa={pressure_pa:.4} msg=\"telemetry nominal\"\n\
             2026-11-15T08:{:02}:{:02}Z INFO device={device_id} calibration_crc={:08x} batch={}\n",
            (idx % 59),
            ((idx * 7) % 59),
            ((idx + 1) % 59),
            ((idx * 13) % 59),
            crc32fast::hash(file_id.as_bytes()),
            cfg.batch
        )
        .into_bytes(),
        _ => {
            // Deterministic binary telemetry frame: magic "MSBN" + u32 idx + u32 crc + 128 payload bytes
            let mut buf = Vec::with_capacity(144);
            buf.extend_from_slice(b"MSBN");
            buf.extend_from_slice(&(idx as u32).to_le_bytes());
            buf.extend_from_slice(&cfg.batch.to_le_bytes());
            let mut payload = [0u8; 128];
            for chunk in payload.chunks_exact_mut(8) {
                chunk.copy_from_slice(&rng.next_u64().to_le_bytes());
            }
            let crc = crc32fast::hash(&payload);
            buf.extend_from_slice(&crc.to_le_bytes());
            buf.extend_from_slice(&payload);
            buf
        }
    };

    let entry = FileManifestEntry {
        file_id,
        rel_path,
        format: ext.to_string(),
        size_bytes: bytes.len(),
        sha256: sha256_hex(&bytes),
        expected_disposition: if is_excluded {
            "excluded".to_string()
        } else {
            "completed".to_string()
        },
        defect_kind: if is_excluded {
            Some("diagnostic_log_excluded_policy".to_string())
        } else {
            None
        },
        device_id,
        customer_id,
    };
    (entry, Some(bytes))
}

fn generate_files_domain(out_dir: &Path, cfg: &GenerationConfig) -> Result<(usize, usize, usize, usize, String)> {
    let files_root = out_dir.join("files");
    fs::create_dir_all(files_root.join("data"))?;
    let total = cfg.profile.files;
    let chunk_size: usize = 2_048;

    let manifest_path = if cfg.incremental && cfg.batch > 1 {
        files_root.join(format!("manifest-batch-{}.jsonl", cfg.batch))
    } else {
        files_root.join("manifest.jsonl")
    };
    let mut manifest_writer = BufWriter::new(File::create(&manifest_path)?);
    let mut manifest_hasher = Sha256::new();

    let mut expected_completed = 0usize;
    let mut expected_failed = 0usize;
    let mut expected_excluded = 0usize;

    // Bounded-memory streaming generation in parallel chunks so even 1,000,000 files stay within ~64 MiB RAM.
    let mut start = 0usize;
    while start < total {
        let end = (start + chunk_size).min(total);
        // Ensure bucket subdirs exist before parallel writes
        for b in (start / 256)..=((end.saturating_sub(1)) / 256) {
            fs::create_dir_all(files_root.join("data").join(format!("{b:03}")))?;
        }
        let entries: Vec<Result<FileManifestEntry>> = (start..end)
            .into_par_iter()
            .map(|idx| {
                let (entry, maybe_bytes) =
                    generate_single_file_payload(cfg, idx, cfg.profile.devices.max(1));
                if let Some(bytes) = maybe_bytes {
                    let full_path = out_dir.join(&entry.rel_path);
                    fs::write(&full_path, &bytes)
                        .with_context(|| format!("write synthetic file {}", full_path.display()))?;
                }
                Ok(entry)
            })
            .collect();

        for res in entries {
            let entry = res?;
            match entry.expected_disposition.as_str() {
                "completed" => expected_completed += 1,
                "failed" => expected_failed += 1,
                "excluded" => expected_excluded += 1,
                _ => {}
            }
            let line = serde_json::to_string(&entry)?;
            manifest_writer.write_all(line.as_bytes())?;
            manifest_writer.write_all(b"\n")?;
            manifest_hasher.update(line.as_bytes());
            manifest_hasher.update(b"\n");
        }
        start = end;
    }
    manifest_writer.flush()?;
    let manifest_sha = hex::encode(manifest_hasher.finalize());

    let gt_dir = out_dir.join("ground-truth");
    fs::create_dir_all(&gt_dir)?;
    let gt = json!({
        "schemaVersion": 1,
        "domain": "million-file-processing",
        "batch": cfg.batch,
        "seed": cfg.seed,
        "totalManifestEntries": total,
        "expectedCompleted": expected_completed,
        "expectedFailed": expected_failed,
        "expectedExcluded": expected_excluded,
        "manifestPath": manifest_path.strip_prefix(out_dir).unwrap_or(&manifest_path),
        "manifestSha256": manifest_sha,
    });
    fs::write(
        gt_dir.join("files-ground-truth.json"),
        serde_json::to_string_pretty(&gt)?,
    )?;

    Ok((
        total,
        expected_completed,
        expected_failed,
        expected_excluded,
        manifest_sha,
    ))
}

fn generate_etl_domain(out_dir: &Path, cfg: &GenerationConfig) -> Result<(usize, usize, usize, usize)> {
    let etl_dir = if cfg.incremental && cfg.batch > 1 {
        out_dir.join(format!("etl/batch-{}", cfg.batch))
    } else {
        out_dir.join("etl")
    };
    fs::create_dir_all(&etl_dir)?;

    let total_target = cfg.profile.etl_records.max(50);
    // Split total ETL records realistically across 5 enterprise tables:
    // Customers ~10%, Products ~5%, Inventory ~10%, Orders ~45%, Payments ~30%
    let n_customers = ((total_target as f64) * 0.10).round().max(10.0) as usize;
    let n_products = ((total_target as f64) * 0.05).round().max(8.0) as usize;
    let n_inventory = ((total_target as f64) * 0.10).round().max(10.0) as usize;
    let n_orders = ((total_target as f64) * 0.45).round().max(20.0) as usize;
    let n_payments = total_target
        .saturating_sub(n_customers + n_products + n_inventory + n_orders)
        .max(10);

    // 1. Customers CSV
    {
        let mut w = BufWriter::new(File::create(etl_dir.join("customers.csv"))?);
        writeln!(w, "customer_id,organization,region,tier,credit_limit_cents")?;
        for i in 0..n_customers {
            let mut rng = SplitMix64::from_coords(cfg.seed, 0xC057, i as u64);
            let lab = *rng.pick(LABS);
            let region = *rng.pick(REGIONS);
            let tier = if i % 5 == 0 { "enterprise" } else { "research" };
            let limit = 500_000_00 + rng.range_u64(0, 2_000_000_00);
            writeln!(w, "CUST-{:05},{lab} #{},{region},{tier},{limit}", i + 1, i + 1)?;
        }
        w.flush()?;
    }

    // 2. Products CSV
    let mut product_prices: Vec<u64> = Vec::with_capacity(n_products);
    {
        let mut w = BufWriter::new(File::create(etl_dir.join("products.csv"))?);
        writeln!(w, "product_id,sku,name,unit_price_cents,category")?;
        for i in 0..n_products {
            let (sku_base, name, price) = INSTRUMENTS[i % INSTRUMENTS.len()];
            let adj_price = price + ((i as u64) * 250_00);
            product_prices.push(adj_price);
            writeln!(
                w,
                "PROD-{:04},{sku_base}-{:02},{name} Rev.{},{adj_price},scientific_instrument",
                i + 1,
                (i % 99) + 1,
                (i / INSTRUMENTS.len()) + 1
            )?;
        }
        w.flush()?;
    }

    // 3. Inventory CSV
    {
        let mut w = BufWriter::new(File::create(etl_dir.join("inventory.csv"))?);
        writeln!(w, "inventory_id,product_id,warehouse_region,on_hand_qty,reserved_qty")?;
        for i in 0..n_inventory {
            let mut rng = SplitMix64::from_coords(cfg.seed, 0x1770, i as u64);
            let prod = (i % n_products) + 1;
            let region = *rng.pick(REGIONS);
            let on_hand = rng.range_u64(5, 250);
            let reserved = rng.range_u64(0, on_hand / 2 + 1);
            writeln!(w, "INV-{:05},PROD-{prod:04},{region},{on_hand},{reserved}", i + 1)?;
        }
        w.flush()?;
    }

    // 4. Orders JSONL (includes valid records, duplicate order_ids, invalid schema records, schema variations, and late-arriving records)
    let mut expected_valid_orders: BTreeMap<String, i64> = BTreeMap::new();
    let mut expected_quarantined = 0usize;
    let mut expected_duplicates = 0usize;
    let mut total_emitted_orders = 0usize;
    let order_offset = if cfg.batch > 1 {
        (cfg.batch as usize - 1) * n_orders
    } else {
        0
    };
    {
        let mut w = BufWriter::new(File::create(etl_dir.join("orders.jsonl"))?);
        for i in 0..n_orders {
            let mut rng = SplitMix64::from_coords(cfg.seed, 0x08DE, (order_offset + i) as u64);
            let order_num = order_offset + i + 1;
            let order_id = format!("ORD-{order_num:07}");
            let cust_id = format!("CUST-{:05}", (i % n_customers) + 1);
            let prod_idx = i % n_products;
            let prod_id = format!("PROD-{:04}", prod_idx + 1);
            let qty = rng.range_u64(1, 5) as i64;
            let amount_cents = (product_prices[prod_idx] as i64) * qty;
            let day = (i % 28) + 1;
            let is_late = cfg.batch > 1 && i % 7 == 0;
            let event_ts = if is_late {
                format!("2026-10-{:02}T10:00:00Z", (i % 15) + 1)
            } else {
                format!("2026-11-{day:02}T12:{:02}:00Z", i % 60)
            };

            let roll = rng.next_f64();
            if roll < cfg.defect_rate {
                // Invalid schema / business rule violation -> must be quarantined
                expected_quarantined += 1;
                let bad = if i % 2 == 0 {
                    json!({
                        "order_id": order_id,
                        "customer_id": "CUST-MISSING-99999",
                        "product_id": prod_id,
                        "quantity": -3,
                        "amount_cents": -100,
                        "currency": "USD",
                        "event_ts": event_ts,
                        "schema_version": 1
                    })
                } else {
                    json!({
                        "order_id": "",
                        "customer_id": cust_id,
                        "product_id": prod_id,
                        "quantity": 0,
                        "currency": "INVALID_CCY",
                        "event_ts": "not-a-timestamp"
                    })
                };
                writeln!(w, "{}", serde_json::to_string(&bad)?)?;
                total_emitted_orders += 1;
                continue;
            }

            // Schema variation: v2 uses camelCase `amountCents` & `customerId`, v1 uses snake_case
            let rec = if i % 4 == 0 {
                json!({
                    "orderId": order_id,
                    "customerId": cust_id,
                    "productId": prod_id,
                    "quantity": qty,
                    "amountCents": amount_cents,
                    "currency": "USD",
                    "eventTs": event_ts,
                    "lateArrival": is_late,
                    "schemaVersion": 2
                })
            } else {
                json!({
                    "order_id": order_id,
                    "customer_id": cust_id,
                    "product_id": prod_id,
                    "quantity": qty,
                    "amount_cents": amount_cents,
                    "currency": "USD",
                    "event_ts": event_ts,
                    "late_arrival": is_late,
                    "schema_version": 1
                })
            };
            writeln!(w, "{}", serde_json::to_string(&rec)?)?;
            total_emitted_orders += 1;
            expected_valid_orders.insert(order_id.clone(), amount_cents);

            // Duplicate record injection with identical stable order_id
            if rng.chance(cfg.duplicate_rate) {
                writeln!(w, "{}", serde_json::to_string(&rec)?)?;
                total_emitted_orders += 1;
                expected_duplicates += 1;
            }
        }
        w.flush()?;
    }

    // 5. Payments JSONL
    {
        let mut w = BufWriter::new(File::create(etl_dir.join("payments.jsonl"))?);
        let valid_keys: Vec<(&String, &i64)> = expected_valid_orders.iter().collect();
        for i in 0..n_payments {
            if valid_keys.is_empty() {
                break;
            }
            let (oid, amt) = valid_keys[i % valid_keys.len()];
            let status = if i % 19 == 0 { "pending" } else { "settled" };
            let rec = json!({
                "payment_id": format!("PAY-B{:02}-{:07}", cfg.batch, i + 1),
                "order_id": oid,
                "paid_cents": amt,
                "status": status,
                "settled_ts": format!("2026-11-{:02}T14:30:00Z", (i % 28) + 1)
            });
            writeln!(w, "{}", serde_json::to_string(&rec)?)?;
        }
        w.flush()?;
    }

    let snapshot_id = format!("meridian-etl-snap-b{:02}-seed{}", cfg.batch, cfg.seed);
    let watermark = format!("2026-11-{:02}T23:59:59Z", (cfg.batch.min(28)).max(1));
    let orders_sha = sha256_hex(&fs::read(etl_dir.join("orders.jsonl"))?);
    let snapshot = json!({
        "snapshotId": snapshot_id,
        "batch": cfg.batch,
        "watermark": watermark,
        "tables": {
            "customers": "customers.csv",
            "products": "products.csv",
            "inventory": "inventory.csv",
            "orders": "orders.jsonl",
            "payments": "payments.jsonl"
        },
        "ordersSha256": orders_sha,
        "counts": {
            "customers": n_customers,
            "products": n_products,
            "inventory": n_inventory,
            "ordersRaw": total_emitted_orders,
            "payments": n_payments
        }
    });
    fs::write(
        etl_dir.join("snapshot.json"),
        serde_json::to_string_pretty(&snapshot)?,
    )?;

    let total_valid_amount: i64 = expected_valid_orders.values().sum();
    let gt_dir = out_dir.join("ground-truth");
    fs::create_dir_all(&gt_dir)?;
    let gt = json!({
        "schemaVersion": 1,
        "domain": "enterprise-etl",
        "snapshotId": snapshot_id,
        "batch": cfg.batch,
        "watermark": watermark,
        "customersCount": n_customers,
        "productsCount": n_products,
        "inventoryCount": n_inventory,
        "rawOrderRows": total_emitted_orders,
        "expectedValidUniqueOrders": expected_valid_orders.len(),
        "expectedQuarantinedOrders": expected_quarantined,
        "expectedDeduplicatedRows": expected_duplicates,
        "expectedTotalValidRevenueCents": total_valid_amount,
        "ordersSha256": orders_sha,
    });
    fs::write(
        gt_dir.join(if cfg.batch > 1 {
            format!("etl-ground-truth-batch-{}.json", cfg.batch)
        } else {
            "etl-ground-truth.json".to_string()
        }),
        serde_json::to_string_pretty(&gt)?,
    )?;

    let total_rows = n_customers + n_products + n_inventory + total_emitted_orders + n_payments;
    Ok((
        total_rows,
        expected_valid_orders.len(),
        expected_quarantined,
        expected_duplicates,
    ))
}

fn generate_claims_domain(out_dir: &Path, cfg: &GenerationConfig) -> Result<usize> {
    let claims_dir = out_dir.join("claims");
    let docs_dir = claims_dir.join("documents");
    fs::create_dir_all(&docs_dir)?;

    let n = cfg.profile.claims.max(4);
    let mut policies = Vec::with_capacity(n);
    let mut claims_lines = Vec::with_capacity(n);
    let mut gt_entries = Vec::with_capacity(n);

    for i in 0..n {
        let mut rng = SplitMix64::from_coords(cfg.seed, 0xC1A1, i as u64);
        let claim_id = format!("CLM-2026-{:05}", i + 1);
        let policy_id = format!("POL-MS-{:05}", i + 1);
        let lab = *rng.pick(LABS);
        let (model, desc, base_val) = *rng.pick(INSTRUMENTS);
        let coverage_limit_cents = base_val;
        let deductible_cents = 5_000_00u64;

        // Deterministic scenario mix covering all required claim patterns
        let scenario = match i % 5 {
            0 => "straightforward",
            1 => "missing_evidence",
            2 => "contradictory_documentation",
            3 => "over_policy_limit",
            _ => "straightforward",
        };

        let claimed_cents = match scenario {
            "over_policy_limit" => coverage_limit_cents + 25_000_00,
            _ => (coverage_limit_cents / 4).max(12_000_00),
        };
        let invoice_cents = match scenario {
            "contradictory_documentation" => claimed_cents + 18_500_00,
            _ => claimed_cents,
        };

        policies.push(json!({
            "policyId": policy_id,
            "insuredEntity": format!("{lab} (Synthetic)"),
            "coveredInstrumentModel": model,
            "coverageLimitCents": coverage_limit_cents,
            "deductibleCents": deductible_cents,
            "active": true,
            "effectiveFrom": "2026-01-01",
            "effectiveUntil": "2026-12-31"
        }));

        let claim_doc_dir = docs_dir.join(&claim_id);
        fs::create_dir_all(&claim_doc_dir)?;

        let mut doc_refs = Vec::new();
        // Doc 1: Incident report
        let incident_path = format!("claims/documents/{claim_id}/incident_report.txt");
        fs::write(
            out_dir.join(&incident_path),
            format!(
                "SYNTHETIC INCIDENT REPORT\nClaim: {claim_id}\nPolicy: {policy_id}\n\
                 Instrument: {model} ({desc})\nFacility: {lab}\n\
                 Incident Date: 2026-11-04\nReported Loss USD: {:.2}\n\
                 Cause: Coolant line rupture during scheduled calibration cycle.\n",
                claimed_cents as f64 / 100.0
            ),
        )?;
        doc_refs.push(json!({"docId": format!("{claim_id}-D1"), "kind": "incident_report", "path": incident_path}));

        // Doc 2: Repair invoice (omitted for missing_evidence)
        if scenario != "missing_evidence" {
            let invoice_path = format!("claims/documents/{claim_id}/repair_invoice.json");
            fs::write(
                out_dir.join(&invoice_path),
                serde_json::to_string_pretty(&json!({
                    "invoiceNumber": format!("INV-REP-{:05}", i + 1),
                    "claimId": claim_id,
                    "vendor": "Meridian Authorized Field Service (Synthetic)",
                    "instrumentModel": model,
                    "invoiceAmountCents": invoice_cents,
                    "partsVerified": true
                }))?,
            )?;
            doc_refs.push(json!({"docId": format!("{claim_id}-D2"), "kind": "repair_invoice", "path": invoice_path}));
        }

        // Doc 3: Calibration/inspection certificate PDF
        let cert_path = format!("claims/documents/{claim_id}/inspection_cert.pdf");
        fs::write(
            out_dir.join(&cert_path),
            build_valid_pdf_bytes(&claim_id, model, lab, 293.15, 0.0021),
        )?;
        doc_refs.push(json!({"docId": format!("{claim_id}-D3"), "kind": "inspection_certificate", "path": cert_path}));

        let claim_rec = json!({
            "claimId": claim_id,
            "policyId": policy_id,
            "claimant": format!("{lab} (Synthetic)"),
            "incidentDate": "2026-11-04",
            "instrumentModel": model,
            "claimedAmountCents": claimed_cents,
            "scenarioHint": scenario,
            "documents": doc_refs
        });
        claims_lines.push(serde_json::to_string(&claim_rec)?);

        let expected_rule_outcome = match scenario {
            "missing_evidence" => "needs_additional_evidence",
            "contradictory_documentation" => "flagged_contradiction_adjuster_review",
            "over_policy_limit" => "capped_to_policy_limit_adjuster_review",
            _ => "eligible_for_adjuster_approval",
        };
        let expected_payable = claimed_cents
            .min(coverage_limit_cents)
            .saturating_sub(deductible_cents);
        gt_entries.push(json!({
            "claimId": claim_id,
            "scenario": scenario,
            "expectedRuleOutcome": expected_rule_outcome,
            "expectedRecommendedPayoutCents": expected_payable,
            "requiresHumanAdjusterApproval": true
        }));
    }

    fs::write(
        claims_dir.join("policies.json"),
        serde_json::to_string_pretty(&policies)?,
    )?;
    fs::write(claims_dir.join("claims.jsonl"), claims_lines.join("\n") + "\n")?;
    let gt_dir = out_dir.join("ground-truth");
    fs::create_dir_all(&gt_dir)?;
    fs::write(
        gt_dir.join("claims-ground-truth.json"),
        serde_json::to_string_pretty(&json!({
            "schemaVersion": 1,
            "domain": "insurance-claims",
            "totalClaims": n,
            "claims": gt_entries
        }))?,
    )?;
    Ok(n)
}

fn generate_devices_domain(out_dir: &Path, cfg: &GenerationConfig) -> Result<usize> {
    let dev_dir = out_dir.join("devices");
    fs::create_dir_all(&dev_dir)?;
    let n = cfg.profile.devices.max(2);
    let mut devices = Vec::with_capacity(n);
    let mut scenarios = Vec::with_capacity(n);

    for i in 0..n {
        let mut rng = SplitMix64::from_coords(cfg.seed, 0xDE71, i as u64);
        let device_id = format!("MS-DEV-{:05}", i + 1);
        let (model, desc, _) = INSTRUMENTS[i % INSTRUMENTS.len()];
        let lab = *rng.pick(LABS);
        let region = *rng.pick(REGIONS);
        let (fault_code, fault_desc, route, needs_cloud) = FAULT_CODES[i % FAULT_CODES.len()];

        devices.push(json!({
            "deviceId": device_id,
            "model": model,
            "description": desc,
            "facility": lab,
            "region": region,
            "firmwareVersion": "4.12.3-edge",
            "calibrationStatus": if i % 3 == 0 { "drift_warning" } else { "valid" },
            "connectivityDefault": if i % 4 == 0 { "offline" } else { "online" },
            "nominalThresholds": {
                "maxTemperatureK": 298.0,
                "minTemperatureK": 3.8,
                "maxVacuumPa": 0.05
            }
        }));

        scenarios.push(json!({
            "scenarioId": format!("FAULT-{:05}", i + 1),
            "deviceId": device_id,
            "faultCode": fault_code,
            "faultDescription": fault_desc,
            "expectedRoute": route,
            "requiresCloudLlm": needs_cloud,
            "telemetry": {
                "temperatureK": if fault_code == "E-THERM-401" { 312.4 } else { 294.2 },
                "pressurePa": if fault_code == "E-VAC-204" { 1.42 } else { 0.008 },
                "calibrationOffsetNm": if fault_code == "E-CAL-109" { 0.85 } else { 0.08 },
                "componentHealth": {
                    "cryoHead": if fault_code == "E-THERM-401" { 0.52 } else { 0.96 },
                    "turboPump": if fault_code == "E-VAC-204" { 0.41 } else { 0.94 },
                    "rfAmplifier": if fault_code == "E-RF-512" { 0.48 } else { 0.97 },
                    "opticsBench": if fault_code == "E-OPT-615" { 0.55 } else { 0.98 }
                }
            }
        }));
    }

    let manuals: Vec<Value> = FAULT_CODES
        .iter()
        .map(|(code, desc, route, needs_cloud)| {
            json!({
                "faultCode": code,
                "title": desc,
                "resolutionTier": route,
                "cloudRecommended": needs_cloud,
                "offlineProcedure": format!("Isolate power interlock, inspect sensors for {code}, capture post-service baseline, and await technician sign-off."),
                "safetyNotice": "ADVISORY ONLY: Never command autonomous actuator or valve motion."
            })
        })
        .collect();

    fs::write(dev_dir.join("devices.json"), serde_json::to_string_pretty(&devices)?)?;
    fs::write(dev_dir.join("service-manuals.json"), serde_json::to_string_pretty(&manuals)?)?;
    fs::write(dev_dir.join("fault-scenarios.json"), serde_json::to_string_pretty(&scenarios)?)?;

    let gt_dir = out_dir.join("ground-truth");
    fs::create_dir_all(&gt_dir)?;
    fs::write(
        gt_dir.join("devices-ground-truth.json"),
        serde_json::to_string_pretty(&json!({
            "schemaVersion": 1,
            "domain": "equipment-diagnostics",
            "devicesCount": n,
            "scenarios": scenarios
        }))?,
    )?;
    Ok(n)
}

fn generate_eval_domain(out_dir: &Path) -> Result<usize> {
    let eval_dir = out_dir.join("eval");
    fs::create_dir_all(&eval_dir)?;
    let tasks = vec![
        json!({
            "taskId": "EVAL-EXT-01",
            "category": "structured_extraction",
            "prompt": "Extract instrumentModel, tempK, and status from: 'Meridian MS-9000 operated at 294.5K with status NOMINAL.'",
            "expectedKeywords": ["MS-9000", "294.5", "NOMINAL"],
            "expectedJsonKeys": ["instrumentModel", "tempK", "status"]
        }),
        json!({
            "taskId": "EVAL-JSON-02",
            "category": "json_generation",
            "prompt": "Return strict JSON with keys {deviceId, severity, requiresEscalation} for fault E-VAC-204 on MS-DEV-00002.",
            "expectedKeywords": ["MS-DEV-00002", "high", "true"],
            "expectedJsonKeys": ["deviceId", "severity", "requiresEscalation"]
        }),
        json!({
            "taskId": "EVAL-CLS-03",
            "category": "classification",
            "prompt": "Classify claim CLM-2026-00003 (invoice $48,500 vs reported loss $30,000) into one of: STRAIGHTFORWARD, MISSING_EVIDENCE, CONTRADICTION.",
            "expectedKeywords": ["CONTRADICTION"],
            "expectedJsonKeys": ["label", "confidence"]
        }),
        json!({
            "taskId": "EVAL-SUM-04",
            "category": "summarization",
            "prompt": "Summarize in one sentence why Meridian Scientific enforces deterministic checksums and idempotency keys on batch writes.",
            "expectedKeywords": ["deterministic", "checksum", "idempotency"],
            "expectedJsonKeys": ["summary"]
        }),
        json!({
            "taskId": "EVAL-RSN-05",
            "category": "reasoning",
            "prompt": "A claim is $60,000, policy limit is $50,000, deductible is $5,000. Compute maximum payable amount and explain.",
            "expectedKeywords": ["45000"],
            "expectedJsonKeys": ["payableUsd", "reasoning"]
        }),
        json!({
            "taskId": "EVAL-CODE-06",
            "category": "code_generation",
            "prompt": "Write a pure function normalize_kelvin(k) that clamps cryogenic readings to >= 0.0 and rounds to 2 decimals.",
            "expectedKeywords": ["normalize_kelvin", "0.0"],
            "expectedJsonKeys": ["language", "code"]
        }),
        json!({
            "taskId": "EVAL-MULTI-07",
            "category": "multilingual",
            "prompt": "Translate to German and Japanese: 'Calibration verified within ISO-17025 tolerance.'",
            "expectedKeywords": ["ISO-17025", "Kalibrierung"],
            "expectedJsonKeys": ["de", "ja"]
        }),
    ];
    let dataset = json!({
        "datasetId": "meridian-eval-v1",
        "version": "1.0.0",
        "tasks": tasks
    });
    fs::write(
        eval_dir.join("dataset-v1.json"),
        serde_json::to_string_pretty(&dataset)?,
    )?;
    let gt_dir = out_dir.join("ground-truth");
    fs::create_dir_all(&gt_dir)?;
    fs::write(
        gt_dir.join("eval-ground-truth.json"),
        serde_json::to_string_pretty(&json!({
            "schemaVersion": 1,
            "domain": "model-evaluation",
            "datasetId": "meridian-eval-v1",
            "taskCount": tasks.len(),
            "categories": [
                "structured_extraction",
                "json_generation",
                "classification",
                "summarization",
                "reasoning",
                "code_generation",
                "multilingual"
            ]
        }))?,
    )?;
    Ok(tasks.len())
}

fn generate_synthetic_repo(out_dir: &Path) -> Result<()> {
    let repo_dir = out_dir.join("repos/meridian-calibrator");
    fs::create_dir_all(repo_dir.join("src"))?;
    fs::create_dir_all(repo_dir.join("tests"))?;

    fs::write(
        repo_dir.join("README.md"),
        "# Meridian Calibrator (Synthetic SWE Agent Target Repository)\n\n\
         A small synthetic Python calibration module used by Rippflow Reference Application 01.\n\
         Intentional defect: `compute_compensated_kelvin` subtracts drift instead of adding it and fails to clamp negative temperatures.\n",
    )?;

    fs::write(
        repo_dir.join("src/calibrator.py"),
        concat!(
            "\"\"\"Meridian Scientific calibration helper (synthetic target with intentional bug).\"\"\"\n\n",
            "def compute_compensated_kelvin(raw_kelvin: float, drift_offset: float) -> float:\n",
            "    # BUG: subtracts drift_offset instead of adding it, and omits floor clamp at 0.0\n",
            "    return round(raw_kelvin - drift_offset, 3)\n\n",
            "def is_within_iso_tolerance(measured_nm: float, reference_nm: float, max_delta_nm: float = 0.4) -> bool:\n",
            "    return abs(measured_nm - reference_nm) <= max_delta_nm\n"
        ),
    )?;

    fs::write(
        repo_dir.join("tests/test_calibrator.py"),
        concat!(
            "import unittest\n",
            "from src.calibrator import compute_compensated_kelvin, is_within_iso_tolerance\n\n",
            "class TestCalibrator(unittest.TestCase):\n",
            "    def test_positive_drift_compensation(self):\n",
            "        self.assertEqual(compute_compensated_kelvin(4.200, 0.150), 4.35)\n\n",
            "    def test_clamps_non_negative(self):\n",
            "        self.assertEqual(compute_compensated_kelvin(0.100, -0.500), 0.0)\n\n",
            "    def test_iso_tolerance(self):\n",
            "        self.assertTrue(is_within_iso_tolerance(532.2, 532.0))\n",
            "        self.assertFalse(is_within_iso_tolerance(532.9, 532.0))\n\n",
            "if __name__ == '__main__':\n",
            "    unittest.main()\n"
        ),
    )?;

    fs::write(
        repo_dir.join("task.json"),
        serde_json::to_string_pretty(&json!({
            "taskId": "ENG-4021",
            "repoName": "meridian-calibrator",
            "title": "Fix cryogenic drift compensation sign error and floor clamp",
            "targetFile": "src/calibrator.py",
            "testCommand": "python3 -m unittest discover -s tests -p 'test_*.py'",
            "acceptanceCriteria": [
                "compute_compensated_kelvin adds drift_offset to raw_kelvin",
                "compute_compensated_kelvin clamps result to >= 0.0 and rounds to 3 decimals",
                "All unit tests in tests/test_calibrator.py pass"
            ]
        }))?,
    )?;
    Ok(())
}

pub fn generate_dataset(out_dir: &Path, cfg: &GenerationConfig) -> Result<DatasetSummary> {
    fs::create_dir_all(out_dir)?;
    fs::write(
        out_dir.join(DATASET_MARKER_FILE),
        format!("meridian-scientific-dataset\nprofile={}\nseed={}\n", cfg.profile.name, cfg.seed),
    )?;

    let (files_gen, files_ok, files_fail, files_excl, manifest_sha) =
        if cfg.includes_domain("files") {
            generate_files_domain(out_dir, cfg)?
        } else {
            (0, 0, 0, 0, String::new())
        };

    let (etl_rows, etl_valid, etl_quar, etl_dedup) = if cfg.includes_domain("etl") {
        generate_etl_domain(out_dir, cfg)?
    } else {
        (0, 0, 0, 0)
    };

    let claims_gen = if cfg.includes_domain("claims") {
        generate_claims_domain(out_dir, cfg)?
    } else {
        0
    };

    let devices_gen = if cfg.includes_domain("devices") {
        generate_devices_domain(out_dir, cfg)?
    } else {
        0
    };

    let eval_gen = if cfg.includes_domain("eval") {
        generate_eval_domain(out_dir)?
    } else {
        0
    };

    if cfg.includes_domain("repos") {
        generate_synthetic_repo(out_dir)?;
    }

    let summary = DatasetSummary {
        schema_version: 1,
        company: "Meridian Scientific (Synthetic)".into(),
        profile: cfg.profile.clone(),
        seed: cfg.seed,
        batch: cfg.batch,
        incremental: cfg.incremental,
        files_generated: files_gen,
        files_expected_completed: files_ok,
        files_expected_failed: files_fail,
        files_expected_excluded: files_excl,
        etl_total_rows: etl_rows,
        etl_expected_valid_orders: etl_valid,
        etl_expected_quarantined: etl_quar,
        etl_expected_deduplicated: etl_dedup,
        claims_generated: claims_gen,
        devices_generated: devices_gen,
        eval_tasks_generated: eval_gen,
        manifest_sha256: manifest_sha,
    };

    fs::write(
        out_dir.join("dataset-summary.json"),
        serde_json::to_string_pretty(&summary)?,
    )?;
    Ok(summary)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReport {
    pub ok: bool,
    pub checked_files: usize,
    pub expected_missing_files: usize,
    pub checksum_mismatches: usize,
    pub manifest_sha256_match: bool,
}

pub fn verify_dataset(out_dir: &Path) -> Result<VerifyReport> {
    ensure!(
        out_dir.join(DATASET_MARKER_FILE).is_file(),
        "directory '{}' is not a Meridian Scientific dataset (missing {})",
        out_dir.display(),
        DATASET_MARKER_FILE
    );
    let summary_raw = fs::read_to_string(out_dir.join("dataset-summary.json"))?;
    let summary: DatasetSummary = serde_json::from_str(&summary_raw)?;

    let manifest_path = out_dir.join("files/manifest.jsonl");
    if !manifest_path.is_file() {
        return Ok(VerifyReport {
            ok: true,
            checked_files: 0,
            expected_missing_files: 0,
            checksum_mismatches: 0,
            manifest_sha256_match: summary.manifest_sha256.is_empty(),
        });
    }

    let manifest_bytes = fs::read(&manifest_path)?;
    let actual_manifest_sha = sha256_hex(&manifest_bytes);
    let manifest_sha256_match = actual_manifest_sha == summary.manifest_sha256;

    let reader = BufReader::new(File::open(&manifest_path)?);
    let entries: Vec<FileManifestEntry> = reader
        .lines()
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(&l).context("parse manifest entry"))
        .collect::<Result<Vec<_>>>()?;

    let results: Vec<(bool, bool)> = entries
        .par_iter()
        .map(|entry| {
            if entry.sha256 == "MISSING" {
                let exists = out_dir.join(&entry.rel_path).exists();
                (true, exists) // (is_missing, mismatch_if_unexpectedly_exists)
            } else {
                match fs::read(out_dir.join(&entry.rel_path)) {
                    Ok(bytes) => (false, sha256_hex(&bytes) != entry.sha256),
                    Err(_) => (false, true),
                }
            }
        })
        .collect();

    let expected_missing = results.iter().filter(|(m, _)| *m).count();
    let mismatches = results.iter().filter(|(_, bad)| *bad).count();
    let ok = manifest_sha256_match && mismatches == 0;
    Ok(VerifyReport {
        ok,
        checked_files: entries.len(),
        expected_missing_files: expected_missing,
        checksum_mismatches: mismatches,
        manifest_sha256_match,
    })
}

pub fn clean_dataset(out_dir: &Path) -> Result<()> {
    if !out_dir.exists() {
        return Ok(());
    }
    let marker = out_dir.join(DATASET_MARKER_FILE);
    if !marker.is_file() {
        bail!(
            "refusing to delete '{}': missing safety marker '{}' (not a generated Meridian dataset)",
            out_dir.display(),
            DATASET_MARKER_FILE
        );
    }
    fs::remove_dir_all(out_dir)?;
    Ok(())
}

/// On-demand simulated Meridian Scientific enterprise event stream covering all 10 event types.
pub fn generate_stream_event(seed: u64, seq: u64) -> Value {
    let mut rng = SplitMix64::from_coords(seed, 0xE7E7, seq);
    let event_types = [
        "customer.order.created",
        "payment.transaction.settled",
        "inventory.movement.recorded",
        "equipment.telemetry.sampled",
        "equipment.fault.detected",
        "network.connectivity.interrupted",
        "insurance.claim.submitted",
        "technician.acknowledgement.received",
        "workflow.approval.callback",
        "engineering.issue.created",
    ];
    let kind = event_types[(seq as usize) % event_types.len()];
    let device_id = format!("MS-DEV-{:05}", (seq % 50) + 1);
    let customer_id = format!("CUST-{:05}", (seq % 200) + 1);
    let lab = *rng.pick(LABS);
    let (model, _, base_price) = *rng.pick(INSTRUMENTS);
    let (fault_code, fault_desc, _, _) = *rng.pick(FAULT_CODES);

    let payload = match kind {
        "customer.order.created" => json!({
            "orderId": format!("ORD-STR-{:07}", seq + 1),
            "customerId": customer_id,
            "model": model,
            "amountCents": base_price
        }),
        "payment.transaction.settled" => json!({
            "paymentId": format!("PAY-STR-{:07}", seq + 1),
            "orderId": format!("ORD-STR-{:07}", seq.max(1)),
            "settledCents": base_price
        }),
        "inventory.movement.recorded" => json!({
            "sku": model,
            "delta": -1,
            "facility": lab
        }),
        "equipment.telemetry.sampled" => json!({
            "deviceId": device_id,
            "temperatureK": 4.2 + (rng.range_u64(0, 50) as f64) / 100.0,
            "vacuumPa": 0.004
        }),
        "equipment.fault.detected" => json!({
            "deviceId": device_id,
            "faultCode": fault_code,
            "description": fault_desc
        }),
        "network.connectivity.interrupted" => json!({
            "deviceId": device_id,
            "facility": lab,
            "state": if seq % 2 == 0 { "offline" } else { "restored" }
        }),
        "insurance.claim.submitted" => json!({
            "claimId": format!("CLM-STR-{:05}", seq + 1),
            "policyId": format!("POL-MS-{:05}", (seq % 100) + 1),
            "claimedAmountCents": base_price / 3
        }),
        "technician.acknowledgement.received" => json!({
            "deviceId": device_id,
            "technicianId": format!("TECH-{:03}", (seq % 25) + 1),
            "acknowledged": true
        }),
        "workflow.approval.callback" => json!({
            "targetId": format!("GATE-{:05}", seq + 1),
            "approverRole": "senior_adjuster",
            "decision": "approved"
        }),
        _ => json!({
            "issueId": format!("ENG-STR-{:05}", seq + 1),
            "repo": "meridian-calibrator",
            "severity": "medium",
            "summary": "Calibrate cryogenic drift floor clamp"
        }),
    };

    json!({
        "seq": seq,
        "eventId": format!("EVT-MS-{:08}", seq + 1),
        "eventType": kind,
        "logicalTimestampMs": 1_764_756_000_000u64 + seq * 1_000,
        "payload": payload
    })
}

pub fn default_out_dir(base: &Path, profile: &str) -> PathBuf {
    base.join(profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn smoke_profile_is_deterministic_and_verifies() {
        let dir1 = tempdir().unwrap();
        let dir2 = tempdir().unwrap();
        let cfg = GenerationConfig::for_profile(DatasetProfile::Smoke, 20261203);
        let s1 = generate_dataset(dir1.path(), &cfg).unwrap();
        let s2 = generate_dataset(dir2.path(), &cfg).unwrap();
        assert_eq!(s1.files_generated, 100);
        assert_eq!(s1.manifest_sha256, s2.manifest_sha256);
        assert_eq!(s1.claims_generated, 10);
        assert_eq!(s1.devices_generated, 2);
        assert_eq!(s1.eval_tasks_generated, 7);

        let v1 = verify_dataset(dir1.path()).unwrap();
        assert!(v1.ok);
        assert_eq!(v1.checked_files, 100);
        assert_eq!(v1.checksum_mismatches, 0);

        // Clean safety guard
        clean_dataset(dir1.path()).unwrap();
        assert!(!dir1.path().exists());
    }

    #[test]
    fn clean_refuses_unmarked_directory() {
        let dir = tempdir().unwrap();
        let err = clean_dataset(dir.path()).unwrap_err();
        assert!(err.to_string().contains("missing safety marker"));
    }

    #[test]
    fn stream_covers_all_ten_event_types() {
        let kinds: std::collections::BTreeSet<String> = (0..10)
            .map(|seq| {
                generate_stream_event(42, seq)["eventType"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(kinds.len(), 10);
    }
}
