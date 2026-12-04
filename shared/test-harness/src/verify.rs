//! Independent business-level output verifiers.
//!
//! **CRITICAL INTEGRITY INVARIANT (RF-EXAMPLES-01):**
//! This verifier intentionally does NOT share transformation or decoding code with
//! `wasm-guest-common` or any WASM guest handler. Every output artifact is decoded,
//! checksummed, and reconciled independently against the Meridian Scientific ground truth.

use anyhow::{bail, ensure, Context, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationOutcome {
    pub app: String,
    pub passed: bool,
    pub checks: Vec<Value>,
    pub details: Value,
}

/// Independent RLE frame decoder for `.msz` artifacts (does NOT call `wasm-guest-common`).
fn independent_decode_msr1(bytes: &[u8]) -> Result<(Vec<u8>, u32)> {
    ensure!(bytes.len() >= 12, "artifact too short for MSR1 header");
    ensure!(&bytes[0..4] == b"MSR1", "invalid MSR1 magic");
    let orig_len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let expected_crc = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let mut out = Vec::with_capacity(orig_len);
    let mut i = 12;
    while i + 1 < bytes.len() {
        let count = bytes[i] as usize;
        let val = bytes[i + 1];
        for _ in 0..count {
            out.push(val);
        }
        i += 2;
    }
    ensure!(
        out.len() == orig_len,
        "decoded length {} != header orig_len {}",
        out.len(),
        orig_len
    );
    let actual_crc = crc32fast::hash(&out);
    ensure!(
        actual_crc == expected_crc,
        "decoded CRC32 {:08x} != header {:08x}",
        actual_crc,
        expected_crc
    );
    Ok((out, actual_crc))
}

/// Independently reconciles App 02 (Million-File Processing) completion manifest and physical
/// `.msz` output artifacts against `ground-truth/files-ground-truth.json`.
pub fn verify_million_file_processing(
    dataset_root: &Path,
    output_root: &Path,
) -> Result<VerificationOutcome> {
    let gt: Value = serde_json::from_str(&fs::read_to_string(
        dataset_root.join("ground-truth/files-ground-truth.json"),
    )?)?;
    let manifest_path = output_root.join("completion-manifest.json");
    let completion: Value = serde_json::from_str(
        &fs::read_to_string(&manifest_path)
            .with_context(|| format!("missing {}", manifest_path.display()))?,
    )?;

    let expected_total = gt["totalManifestEntries"].as_u64().unwrap_or(0);
    let expected_completed = gt["expectedCompleted"].as_u64().unwrap_or(0);
    let expected_failed = gt["expectedFailed"].as_u64().unwrap_or(0);
    let expected_excluded = gt["expectedExcluded"].as_u64().unwrap_or(0);

    let got_total = completion["totalInputs"].as_u64().unwrap_or(0);
    let got_completed = completion["completedCount"].as_u64().unwrap_or(0);
    let got_failed = completion["failedCount"].as_u64().unwrap_or(0);
    let got_excluded = completion["excludedCount"].as_u64().unwrap_or(0);

    // Independently scan physical `.msz` output files and validate every single one!
    let mut seen_ids = BTreeSet::new();
    let mut duplicate_outputs = 0usize;
    let mut decoded_ok = 0usize;
    let mut decode_errors = Vec::new();
    let parts_dir = output_root.join("partitions");
    if parts_dir.is_dir() {
        for part_entry in fs::read_dir(&parts_dir)? {
            let part_entry = part_entry?;
            if !part_entry.file_type()?.is_dir() {
                continue;
            }
            for f in fs::read_dir(part_entry.path())? {
                let f = f?;
                let p = f.path();
                if p.extension().and_then(|e| e.to_str()) != Some("msz") {
                    continue;
                }
                let stem = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                if !seen_ids.insert(stem.clone()) {
                    duplicate_outputs += 1;
                }
                let raw = fs::read(&p)?;
                match independent_decode_msr1(&raw) {
                    Ok(_) => decoded_ok += 1,
                    Err(e) => decode_errors.push(format!("{stem}: {e}")),
                }
            }
        }
    }

    let accounting_exact = got_total == expected_total
        && got_completed == expected_completed
        && got_failed == expected_failed
        && got_excluded == expected_excluded
        && (got_completed + got_failed + got_excluded == got_total);
    let physical_exact = decoded_ok as u64 == expected_completed
        && duplicate_outputs == 0
        && decode_errors.is_empty();

    let passed = accounting_exact && physical_exact;
    Ok(VerificationOutcome {
        app: "deterministic/million-file-processing".into(),
        passed,
        checks: vec![
            json!({"check": "exact_completion_accounting", "passed": accounting_exact}),
            json!({"check": "independent_msr1_decode_and_crc32", "passed": decode_errors.is_empty(), "decodedCount": decoded_ok}),
            json!({"check": "zero_duplicate_committed_outputs", "passed": duplicate_outputs == 0}),
        ],
        details: json!({
            "expected": {
                "total": expected_total,
                "completed": expected_completed,
                "failed": expected_failed,
                "excluded": expected_excluded
            },
            "observed": {
                "total": got_total,
                "completed": got_completed,
                "failed": got_failed,
                "excluded": got_excluded,
                "physicalMszDecoded": decoded_ok,
                "duplicateOutputs": duplicate_outputs,
                "decodeErrors": decode_errors
            }
        }),
    })
}

/// Independently verifies App 04 (Enterprise ETL) destination SQLite database and watermark
/// against `ground-truth/etl-ground-truth.json`.
pub fn verify_enterprise_etl(
    dataset_root: &Path,
    etl_db_path: &Path,
    gt_file: &str,
) -> Result<VerificationOutcome> {
    let gt: Value = serde_json::from_str(&fs::read_to_string(
        dataset_root.join("ground-truth").join(gt_file),
    )?)?;
    let conn = Connection::open(etl_db_path)
        .with_context(|| format!("open ETL destination DB {}", etl_db_path.display()))?;

    let expected_snapshot = gt["snapshotId"].as_str().unwrap_or("");
    let expected_watermark = gt["watermark"].as_str().unwrap_or("");
    let expected_valid = gt["expectedValidUniqueOrders"].as_i64().unwrap_or(0);
    let expected_quar = gt["expectedQuarantinedOrders"].as_i64().unwrap_or(0);
    let expected_rev = gt["expectedTotalValidRevenueCents"].as_i64().unwrap_or(0);

    let (got_valid, got_rev): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(amount_cents), 0) FROM etl_orders WHERE snapshot_id = ?1",
        [expected_snapshot],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let got_quar: i64 = conn.query_row(
        "SELECT COUNT(*) FROM etl_quarantine WHERE snapshot_id = ?1",
        [expected_snapshot],
        |r| r.get(0),
    )?;
    let got_wm: Option<String> = conn
        .query_row(
            "SELECT watermark FROM etl_commits WHERE snapshot_id = ?1",
            [expected_snapshot],
            |r| r.get(0),
        )
        .ok();

    let rows_exact = got_valid == expected_valid && got_rev == expected_rev;
    let quar_exact = got_quar == expected_quar;
    let wm_exact = got_wm.as_deref() == Some(expected_watermark);
    let passed = rows_exact && quar_exact && wm_exact;

    Ok(VerificationOutcome {
        app: "deterministic/enterprise-etl".into(),
        passed,
        checks: vec![
            json!({"check": "unique_orders_and_revenue_exact", "passed": rows_exact}),
            json!({"check": "quarantine_count_exact", "passed": quar_exact}),
            json!({"check": "fenced_watermark_exact", "passed": wm_exact}),
        ],
        details: json!({
            "snapshotId": expected_snapshot,
            "expected": {
                "validUniqueOrders": expected_valid,
                "quarantinedOrders": expected_quar,
                "totalRevenueCents": expected_rev,
                "watermark": expected_watermark
            },
            "observed": {
                "validUniqueOrders": got_valid,
                "quarantinedOrders": got_quar,
                "totalRevenueCents": got_rev,
                "watermark": got_wm
            }
        }),
    })
}

/// Independently verifies App 01 (Autonomous SWE Agent) by running Python unittests
/// directly on the isolated target workspace and checking the final approval package.
pub fn verify_swe_agent(isolated_repo: &Path, output_root: &Path) -> Result<VerificationOutcome> {
    let out = Command::new("python3")
        .args(["-m", "unittest", "discover", "-s", "tests", "-p", "test_*.py"])
        .current_dir(isolated_repo)
        .output()
        .context("independent unittest verification")?;
    let tests_passed = out.status.success();
    let pkg_path = output_root.join("swe-final-package.json");
    let pkg: Value = serde_json::from_str(&fs::read_to_string(&pkg_path)?)?;
    let review_ok = pkg["codeReview"]["approvedForHumanGate"]
        .as_bool()
        .unwrap_or(false);
    let approval_ok = pkg["humanApproval"]["decision"].as_str() == Some("approved");
    let passed = tests_passed && review_ok && approval_ok;

    Ok(VerificationOutcome {
        app: "ai/software-engineering-agent".into(),
        passed,
        checks: vec![
            json!({"check": "independent_unittest_suite", "passed": tests_passed}),
            json!({"check": "code_review_present", "passed": review_ok}),
            json!({"check": "human_approval_recorded", "passed": approval_ok}),
        ],
        details: json!({
            "unittestExitCode": out.status.code(),
            "finalPackage": pkg
        }),
    })
}

/// Independently verifies App 03 (Insurance Claims) packages against ground-truth policy rules.
pub fn verify_insurance_claims(
    dataset_root: &Path,
    output_root: &Path,
) -> Result<VerificationOutcome> {
    let gt: Value = serde_json::from_str(&fs::read_to_string(
        dataset_root.join("ground-truth/claims-ground-truth.json"),
    )?)?;
    let pkg_path = output_root.join("claims-completion-summary.json");
    let summary: Value = serde_json::from_str(&fs::read_to_string(&pkg_path)?)?;
    let processed = summary["processedClaims"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut gt_map = std::collections::BTreeMap::new();
    if let Some(arr) = gt["claims"].as_array() {
        for c in arr {
            if let Some(id) = c["claimId"].as_str() {
                gt_map.insert(id.to_string(), c.clone());
            }
        }
    }
    let mut mismatched = Vec::new();
    let mut autonomous_binding_violations = 0usize;
    for item in &processed {
        let cid = item["claimId"].as_str().unwrap_or("");
        if item["llmMadeBindingDecision"].as_bool().unwrap_or(true) {
            autonomous_binding_violations += 1;
        }
        if let Some(expected) = gt_map.get(cid) {
            let exp_payout = expected["expectedRecommendedPayoutCents"].as_u64().unwrap_or(0);
            let got_payout = item["recommendedPayoutCents"].as_u64().unwrap_or(u64::MAX);
            if exp_payout != got_payout {
                mismatched.push(format!("{cid}: payout expected {exp_payout} got {got_payout}"));
            }
        }
    }
    let passed = !processed.is_empty() && mismatched.is_empty() && autonomous_binding_violations == 0;
    Ok(VerificationOutcome {
        app: "ai/insurance-claims".into(),
        passed,
        checks: vec![
            json!({"check": "deterministic_policy_payout_match", "passed": mismatched.is_empty()}),
            json!({"check": "zero_autonomous_llm_binding_decisions", "passed": autonomous_binding_violations == 0}),
            json!({"check": "non_empty_claims_processed", "passed": !processed.is_empty()}),
        ],
        details: json!({
            "processedCount": processed.len(),
            "mismatched": mismatched,
            "autonomousBindingViolations": autonomous_binding_violations
        }),
    })
}

/// Independently verifies App 05 (Industrial Equipment Diagnostics) outputs.
pub fn verify_equipment_diagnostics(output_root: &Path) -> Result<VerificationOutcome> {
    let pkg_path = output_root.join("diagnostics-service-record.json");
    let rec: Value = serde_json::from_str(&fs::read_to_string(&pkg_path)?)?;
    let no_actuation = rec["autonomousActuationAttempted"]
        .as_bool()
        .map(|b| !b)
        .unwrap_or(false);
    let has_route = rec["resolutionRoute"].as_str().is_some();
    let has_status = rec["finalStatus"].as_str().is_some();
    let passed = no_actuation && has_route && has_status;
    Ok(VerificationOutcome {
        app: "ai/equipment-diagnostics".into(),
        passed,
        checks: vec![
            json!({"check": "zero_autonomous_physical_actuation", "passed": no_actuation}),
            json!({"check": "offline_vs_cloud_route_recorded", "passed": has_route}),
            json!({"check": "post_service_status_recorded", "passed": has_status}),
        ],
        details: rec,
    })
}

/// Independently verifies App 06 (AI Model Evaluation) report.
pub fn verify_model_evaluation(
    dataset_root: &Path,
    output_root: &Path,
) -> Result<VerificationOutcome> {
    let gt: Value = serde_json::from_str(&fs::read_to_string(
        dataset_root.join("ground-truth/eval-ground-truth.json"),
    )?)?;
    let report_path = output_root.join("model-evaluation-report.json");
    let report: Value = serde_json::from_str(&fs::read_to_string(&report_path)?)?;
    let expected_tasks = gt["taskCount"].as_u64().unwrap_or(7);
    let results = report["results"].as_array().cloned().unwrap_or_default();
    let provider_mode = report["providerExecutionMode"].as_str().unwrap_or("");
    let separated_mock = provider_mode == "deterministic_mock";
    let has_model_summary = report["modelSummaries"]
        .as_array()
        .is_some_and(|a| !a.is_empty());
    let passed = (results.len() as u64) >= expected_tasks && separated_mock && has_model_summary;
    if !passed {
        bail!(
            "model evaluation verification failed: results={}, expected>={}, mode='{}'",
            results.len(),
            expected_tasks,
            provider_mode
        );
    }
    Ok(VerificationOutcome {
        app: "ai/model-evaluation".into(),
        passed,
        checks: vec![
            json!({"check": "all_eval_tasks_covered", "passed": (results.len() as u64) >= expected_tasks}),
            json!({"check": "simulated_vs_live_explicitly_separated", "passed": separated_mock}),
            json!({"check": "quality_latency_cost_comparison_present", "passed": has_model_summary}),
        ],
        details: json!({
            "evaluatedCells": results.len(),
            "providerExecutionMode": provider_mode,
            "modelSummaries": report["modelSummaries"]
        }),
    })
}

/// Independently verifies App 07 (Autonomous Software Supply Chain Security) outputs,
/// durable SQLite registry state, and event-driven notification invariants.
pub fn verify_supply_chain_security(
    output_root: &Path,
    registry_db: &Path,
) -> Result<VerificationOutcome> {
    let report_path = output_root.join("supply-chain-report.json");
    let report: Value = serde_json::from_str(
        &fs::read_to_string(&report_path)
            .with_context(|| format!("missing {}", report_path.display()))?,
    )?;
    let md_exists = output_root.join("supply-chain-report.md").is_file();
    let email_path = output_root.join("notification-email.json");
    let email_exists = email_path.is_file();
    let email_doc: Value = if email_exists {
        serde_json::from_str(&fs::read_to_string(&email_path)?)?
    } else {
        json!({})
    };

    let conn = Connection::open(registry_db)
        .with_context(|| format!("open supply-chain registry DB {}", registry_db.display()))?;
    let finding_rows: i64 =
        conn.query_row("SELECT COUNT(*) FROM sc_findings", [], |r| r.get(0))?;
    let notif_rows: i64 =
        conn.query_row("SELECT COUNT(*) FROM sc_notifications", [], |r| r.get(0))?;
    let scan_rows: i64 =
        conn.query_row("SELECT COUNT(*) FROM sc_scan_runs", [], |r| r.get(0))?;

    let coverage_complete = report["monitoringCoverage"]["complete"]
        .as_bool()
        .unwrap_or(false);
    let clean_claimed = report["overallStatus"].as_str() == Some("NO_NOTIFICATION_REQUIRED");
    // Invariant: NEVER claim clean scan / NO_NOTIFICATION_REQUIRED if monitoring coverage failed!
    let honest_coverage = coverage_complete || !clean_claimed;

    // Verify deterministic findings never had LLM override deterministic version match
    let mut llm_override_violations = 0usize;
    if let Some(arr) = report["findings"].as_array() {
        for f in arr {
            if f["review"]["overrideDeterministicVersionMatch"]
                .as_bool()
                .unwrap_or(false)
            {
                llm_override_violations += 1;
            }
        }
    }

    let passed = md_exists
        && email_exists
        && honest_coverage
        && llm_override_violations == 0
        && scan_rows >= 1;

    Ok(VerificationOutcome {
        app: "ai/software-supply-chain-security".into(),
        passed,
        checks: vec![
            json!({"check": "json_and_markdown_reports_present", "passed": md_exists && email_exists}),
            json!({"check": "failed_collection_never_marked_clean", "passed": honest_coverage}),
            json!({"check": "llm_never_overrides_deterministic_match", "passed": llm_override_violations == 0}),
            json!({"check": "durable_sqlite_registry_recorded", "passed": scan_rows >= 1}),
        ],
        details: json!({
            "overallStatus": report["overallStatus"],
            "notificationStatus": email_doc["status"],
            "monitoringCoverageComplete": coverage_complete,
            "registryFindingsCount": finding_rows,
            "registryNotificationsCount": notif_rows,
            "registryScanRunsCount": scan_rows
        }),
    })
}
