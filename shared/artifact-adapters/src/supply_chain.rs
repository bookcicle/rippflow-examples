//! Durable SQLite Findings Registry, Non-Overlapping Nightly Schedule Lease Manager,
//! Event-Driven Notification Deduplicator, Read-Only Repo Inspector, and Explicit
//! Remediation Authorization Gate for RF-EXAMPLES-07 (`ai/software-supply-chain-security`).

use anyhow::{bail, ensure, Context, Result};
use failure_injection::{FaultAction, FaultBoundary, FaultInjector};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_SCHEDULE_LEASE_TTL_MS: i64 = 3_600_000;

pub const PUBLISHED_SUPPLY_CHAIN_REPORT_PATHS: &[&str] = &[
    "supply-chain-report.json",
    "supply-chain-report.md",
    "notification-email.json",
    "weekly-trend-summary.json",
    "critical-alert.json",
];

pub const VALID_FINDING_LIFECYCLE_STATES: &[&str] = &[
    "NEW",
    "INVESTIGATING",
    "CONFIRMED",
    "NOT_AFFECTED",
    "MITIGATION_AVAILABLE",
    "PATCH_AVAILABLE",
    "REMEDIATION_PENDING",
    "RESOLVED",
    "ACCEPTED_RISK",
    "REOPENED",
];

pub const VALID_IMPACT_CLASSES: &[&str] = &[
    "PRODUCTION_HOST_IMPACT",
    "PRODUCTION_GUEST_IMPACT",
    "PRODUCTION_SUPPLY_CHAIN_IMPACT",
    "DEVELOPMENT_ONLY",
    "EXPERIMENTAL_ONLY",
    "NOT_AFFECTED",
    "IMPACT_UNKNOWN",
];

#[derive(Clone)]
pub struct SupplyChainRegistryAdapter {
    db_path: PathBuf,
    read_only_root: PathBuf,
    lock: Arc<Mutex<()>>,
    faults: FaultInjector,
}

impl SupplyChainRegistryAdapter {
    pub fn open(db_path: PathBuf, read_only_root: PathBuf, faults: FaultInjector) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&db_path)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS sc_findings (
                finding_id TEXT PRIMARY KEY,
                cve_id TEXT NOT NULL,
                package_name TEXT NOT NULL,
                affected_release TEXT NOT NULL,
                severity TEXT NOT NULL,
                impact_class TEXT NOT NULL,
                lifecycle_state TEXT NOT NULL,
                remediation_state TEXT NOT NULL,
                advisory_fingerprint TEXT NOT NULL,
                investigated_version INTEGER NOT NULL DEFAULT 0,
                evidence_json TEXT NOT NULL,
                history_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS sc_scan_runs (
                schedule_slot_id TEXT PRIMARY KEY,
                run_id TEXT NOT NULL,
                owner_execution_id TEXT NOT NULL DEFAULT '',
                scheduled_utc TEXT NOT NULL,
                status TEXT NOT NULL,
                missed_previous_slots INTEGER NOT NULL DEFAULT 0,
                summary_json TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                lease_epoch INTEGER NOT NULL DEFAULT 1,
                lease_expires_at_ms INTEGER NOT NULL DEFAULT 0,
                reclaimed_from_run_id TEXT
             );
             CREATE TABLE IF NOT EXISTS sc_notifications (
                dedup_key TEXT PRIMARY KEY,
                finding_id TEXT NOT NULL,
                affected_release TEXT NOT NULL,
                severity TEXT NOT NULL,
                remediation_state TEXT NOT NULL,
                notification_kind TEXT NOT NULL,
                subject TEXT NOT NULL,
                body_json TEXT NOT NULL,
                delivery_count INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS sc_remediation_auth (
                finding_id TEXT PRIMARY KEY,
                authorized_by TEXT NOT NULL,
                allow_pr_creation INTEGER NOT NULL DEFAULT 0,
                authorization_token TEXT NOT NULL,
                created_at TEXT NOT NULL
             );",
        )?;
        // Backward-compatible schema migrations for existing SQLite registries
        let _ = conn.execute(
            "ALTER TABLE sc_scan_runs ADD COLUMN owner_execution_id TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE sc_scan_runs ADD COLUMN lease_epoch INTEGER NOT NULL DEFAULT 1",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE sc_scan_runs ADD COLUMN lease_expires_at_ms INTEGER NOT NULL DEFAULT 0",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE sc_scan_runs ADD COLUMN reclaimed_from_run_id TEXT",
            [],
        );
        Ok(Self {
            db_path,
            read_only_root,
            lock: Arc::new(Mutex::new(())),
            faults,
        })
    }

    fn now_epoch_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(i64::MAX as u128) as i64
    }

    fn normalize_single_segment_rel(rel_path: &str) -> Option<String> {
        let mut normal = Vec::new();
        for comp in Path::new(rel_path).components() {
            match comp {
                Component::CurDir => {}
                Component::Normal(seg) => normal.push(seg.to_str()?.to_string()),
                _ => return None,
            }
        }
        if normal.len() == 1 {
            Some(normal.remove(0))
        } else {
            None
        }
    }

    pub fn is_published_supply_chain_report_path(rel_path: &str) -> bool {
        Self::normalize_single_segment_rel(rel_path)
            .map(|name| PUBLISHED_SUPPLY_CHAIN_REPORT_PATHS.contains(&name.as_str()))
            .unwrap_or(false)
    }

    /// Returns `true` for any supply-chain report path that must ONLY be mutated by an active,
    /// unexpired lease holder via `/v1/supply-chain/reports/publish`: both top-level published
    /// reports AND per-run archived copies under `sc-runs/`.
    pub fn is_protected_supply_chain_report_path(rel_path: &str) -> bool {
        if Self::is_published_supply_chain_report_path(rel_path) {
            return true;
        }
        let mut first_normal: Option<&str> = None;
        for comp in Path::new(rel_path).components() {
            match comp {
                Component::CurDir => {}
                Component::Normal(seg) => {
                    first_normal = seg.to_str();
                    break;
                }
                _ => return false,
            }
        }
        first_normal == Some("sc-runs")
    }

    /// Non-overlapping nightly schedule lease with TTL expiry, fenced reclaim for abandoned
    /// `RUNNING` runs, duplicate schedule event deduplication, and missed-run detection.
    /// Uses the authoritative host clock (`SystemTime::now()`); HTTP callers cannot forge time.
    pub fn acquire_schedule_slot(&self, req: &Value) -> Result<Value> {
        self.acquire_schedule_slot_at(req, Self::now_epoch_ms())
    }

    /// Deterministic clock entry point for schedule lease acquisition (used by unit tests).
    pub fn acquire_schedule_slot_at(&self, req: &Value, now_ms: i64) -> Result<Value> {
        let slot_id = req["scheduleSlotId"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .context("scheduleSlotId required")?;
        let run_id = req["runId"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("manual-run");
        let execution_id = req["executionId"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .context("executionId required")?;
        let scheduled_utc = req["scheduledUtc"].as_str().unwrap_or("2026-12-03T02:00:00Z");
        let missed_slots = req["missedPreviousSlots"].as_i64().unwrap_or(0);
        let lease_ttl_ms = req["leaseTtlMs"]
            .as_i64()
            .filter(|&v| v > 0)
            .unwrap_or(DEFAULT_SCHEDULE_LEASE_TTL_MS);
        let expires_at_ms = now_ms.saturating_add(lease_ttl_ms);

        let _g = self.lock.lock().expect("sc lock");
        let mut conn = Connection::open(&self.db_path)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        // Check all other RUNNING slots: active unexpired leases block overlap; expired leases are fenced-reclaimed.
        let other_running: Vec<(String, String, String, i64, i64)> = {
            let mut stmt = tx.prepare(
                "SELECT schedule_slot_id, run_id, COALESCE(owner_execution_id, ''), COALESCE(lease_epoch, 1), COALESCE(lease_expires_at_ms, 0)
                 FROM sc_scan_runs
                 WHERE status = 'RUNNING' AND schedule_slot_id != ?1
                 ORDER BY lease_epoch ASC, schedule_slot_id ASC",
            )?;
            let rows = stmt
                .query_map(params![slot_id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        };

        for (other_slot, other_run, other_owner_exec, other_epoch, other_expires) in &other_running {
            if *other_expires > now_ms {
                tx.commit()?;
                return Ok(json!({
                    "admitted": false,
                    "reason": "OVERLAPPING_SCAN_IN_PROGRESS",
                    "activeScheduleSlotId": other_slot,
                    "activeRunId": other_run,
                    "activeOwnerExecutionId": other_owner_exec,
                    "activeLeaseEpoch": other_epoch,
                    "activeLeaseExpiresAtMs": other_expires
                }));
            }
        }

        let mut reclaimed_slots: Vec<Value> = Vec::new();
        for (other_slot, other_run, other_owner_exec, other_epoch, other_expires) in &other_running {
            let reclaim_summary = json!({
                "reclaimed": true,
                "reason": "LEASE_EXPIRED_ABANDONED",
                "reclaimedByScheduleSlotId": slot_id,
                "reclaimedByRunId": run_id,
                "reclaimedByExecutionId": execution_id,
                "reclaimedAtEpochMs": now_ms,
                "previousOwnerExecutionId": other_owner_exec,
                "previousLeaseEpoch": other_epoch,
                "previousLeaseExpiresAtMs": other_expires
            });
            tx.execute(
                "UPDATE sc_scan_runs
                 SET status = 'ABANDONED_RECLAIMED', summary_json = ?1, updated_at = ?2
                 WHERE schedule_slot_id = ?3 AND status = 'RUNNING' AND COALESCE(lease_epoch, 1) = ?4",
                params![reclaim_summary.to_string(), scheduled_utc, other_slot, other_epoch],
            )?;
            reclaimed_slots.push(json!({
                "scheduleSlotId": other_slot,
                "runId": other_run,
                "previousOwnerExecutionId": other_owner_exec,
                "previousLeaseEpoch": other_epoch,
                "expiredAtEpochMs": other_expires
            }));
        }

        let next_epoch: i64 = tx.query_row(
            "SELECT COALESCE(MAX(lease_epoch), 0) + 1 FROM sc_scan_runs",
            [],
            |r| r.get(0),
        )?;

        // Check duplicate scheduled execution for the same schedule slot
        let existing: Option<(String, String, String, i64, i64)> = tx
            .query_row(
                "SELECT run_id, COALESCE(owner_execution_id, ''), status, COALESCE(lease_epoch, 1), COALESCE(lease_expires_at_ms, 0)
                 FROM sc_scan_runs WHERE schedule_slot_id = ?1",
                params![slot_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        if let Some((prev_run, prev_owner_exec, prev_status, prev_epoch, prev_expires)) = existing {
            if prev_status == "COMPLETED" || prev_status == "NO_NOTIFICATION_REQUIRED" {
                tx.commit()?;
                return Ok(json!({
                    "admitted": false,
                    "duplicateScheduleEvent": true,
                    "reason": "DUPLICATE_SCHEDULE_SLOT_ALREADY_COMPLETED",
                    "previousRunId": prev_run,
                    "previousOwnerExecutionId": prev_owner_exec,
                    "previousStatus": prev_status,
                    "previousLeaseEpoch": prev_epoch
                }));
            }
            if prev_status == "RUNNING" && prev_expires > now_ms {
                if prev_run != run_id || prev_owner_exec != execution_id {
                    // Reject any second execution arriving during an active unexpired scan, even if it reuses the same runId!
                    tx.commit()?;
                    return Ok(json!({
                        "admitted": false,
                        "duplicateScheduleEvent": true,
                        "reason": "DUPLICATE_SCHEDULE_SLOT_RUNNING",
                        "previousRunId": prev_run,
                        "activeOwnerExecutionId": prev_owner_exec,
                        "activeLeaseEpoch": prev_epoch,
                        "activeLeaseExpiresAtMs": prev_expires
                    }));
                }
                // Unexpired heartbeat/idempotent resume from the EXACT owning execution preserves its active lease_epoch.
                // Expired leases MUST NOT reuse prev_epoch — they fall through to fenced takeover below.
                let updated = tx.execute(
                    "UPDATE sc_scan_runs
                     SET lease_expires_at_ms = ?1, updated_at = ?2
                     WHERE schedule_slot_id = ?3
                       AND status = 'RUNNING'
                       AND run_id = ?4
                       AND COALESCE(owner_execution_id, '') = ?5
                       AND COALESCE(lease_epoch, 1) = ?6
                       AND COALESCE(lease_expires_at_ms, 0) > ?7",
                    params![
                        expires_at_ms,
                        scheduled_utc,
                        slot_id,
                        run_id,
                        execution_id,
                        prev_epoch,
                        now_ms
                    ],
                )?;
                ensure!(
                    updated == 1,
                    "LEASE_FENCED_OUT: heartbeat renewal fenced for schedule slot '{slot_id}'"
                );
                tx.commit()?;
                return Ok(json!({
                    "admitted": true,
                    "resumedSlot": true,
                    "heartbeatRenewed": true,
                    "reclaimedAbandonedSlot": !reclaimed_slots.is_empty(),
                    "reclaimedSlots": reclaimed_slots,
                    "scheduleSlotId": slot_id,
                    "runId": run_id,
                    "ownerExecutionId": execution_id,
                    "leaseEpoch": prev_epoch,
                    "leaseExpiresAtMs": expires_at_ms,
                    "missedRunDetected": missed_slots > 0,
                    "missedPreviousSlots": missed_slots
                }));
            }
            // Fenced takeover of an expired RUNNING same-slot run, or retry of FAILED / ABANDONED_RECLAIMED
            let same_slot_reclaimed = prev_status == "RUNNING" || prev_status == "ABANDONED_RECLAIMED";
            if same_slot_reclaimed {
                reclaimed_slots.push(json!({
                    "scheduleSlotId": slot_id,
                    "runId": prev_run,
                    "previousOwnerExecutionId": prev_owner_exec,
                    "previousLeaseEpoch": prev_epoch,
                    "expiredAtEpochMs": prev_expires
                }));
            }
            tx.execute(
                "UPDATE sc_scan_runs
                 SET run_id = ?1,
                     owner_execution_id = ?2,
                     status = 'RUNNING',
                     lease_epoch = ?3,
                     lease_expires_at_ms = ?4,
                     reclaimed_from_run_id = ?5,
                     updated_at = ?6
                 WHERE schedule_slot_id = ?7",
                params![
                    run_id,
                    execution_id,
                    next_epoch,
                    expires_at_ms,
                    prev_run,
                    scheduled_utc,
                    slot_id
                ],
            )?;
            tx.commit()?;
            return Ok(json!({
                "admitted": true,
                "resumedSlot": true,
                "reclaimedAbandonedSlot": !reclaimed_slots.is_empty(),
                "reclaimedSlots": reclaimed_slots,
                "reclaimedFromRunId": prev_run,
                "reclaimedFromExecutionId": prev_owner_exec,
                "scheduleSlotId": slot_id,
                "runId": run_id,
                "ownerExecutionId": execution_id,
                "leaseEpoch": next_epoch,
                "leaseExpiresAtMs": expires_at_ms,
                "missedRunDetected": missed_slots > 0,
                "missedPreviousSlots": missed_slots
            }));
        }

        let first_reclaimed_run: Option<String> = reclaimed_slots
            .first()
            .and_then(|v| v["runId"].as_str())
            .map(ToString::to_string);
        tx.execute(
            "INSERT INTO sc_scan_runs (
                schedule_slot_id, run_id, owner_execution_id, scheduled_utc, status, missed_previous_slots,
                summary_json, updated_at, lease_epoch, lease_expires_at_ms, reclaimed_from_run_id
             ) VALUES (?1, ?2, ?3, ?4, 'RUNNING', ?5, '{}', ?6, ?7, ?8, ?9)",
            params![
                slot_id,
                run_id,
                execution_id,
                scheduled_utc,
                missed_slots,
                scheduled_utc,
                next_epoch,
                expires_at_ms,
                first_reclaimed_run
            ],
        )?;
        tx.commit()?;
        Ok(json!({
            "admitted": true,
            "duplicateScheduleEvent": false,
            "reclaimedAbandonedSlot": !reclaimed_slots.is_empty(),
            "reclaimedSlots": reclaimed_slots,
            "scheduleSlotId": slot_id,
            "runId": run_id,
            "ownerExecutionId": execution_id,
            "leaseEpoch": next_epoch,
            "leaseExpiresAtMs": expires_at_ms,
            "missedRunDetected": missed_slots > 0,
            "missedPreviousSlots": missed_slots
        }))
    }

    fn extract_required_lease<'a>(
        req: &'a Value,
        op: &str,
    ) -> Result<(&'a str, &'a str, &'a str, i64)> {
        let slot_id = req["scheduleSlotId"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "LEASE_FENCED_OUT: {op} requires non-empty scheduleSlotId, runId, executionId, and positive leaseEpoch"
                )
            })?;
        let run_id = req["runId"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "LEASE_FENCED_OUT: {op} requires non-empty scheduleSlotId, runId, executionId, and positive leaseEpoch"
                )
            })?;
        let execution_id = req["executionId"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "LEASE_FENCED_OUT: {op} requires non-empty scheduleSlotId, runId, executionId, and positive leaseEpoch"
                )
            })?;
        let lease_epoch = req["leaseEpoch"]
            .as_i64()
            .filter(|e| *e > 0)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "LEASE_FENCED_OUT: {op} requires non-empty scheduleSlotId, runId, executionId, and positive leaseEpoch"
                )
            })?;
        Ok((slot_id, run_id, execution_id, lease_epoch))
    }

    fn verify_active_lease_in_tx(
        tx: &rusqlite::Transaction<'_>,
        slot_id: &str,
        run_id: &str,
        execution_id: &str,
        lease_epoch: i64,
        now_ms: i64,
        op: &str,
    ) -> Result<()> {
        let existing: Option<(String, String, String, i64, i64)> = tx
            .query_row(
                "SELECT run_id, COALESCE(owner_execution_id, ''), status, COALESCE(lease_epoch, 1), COALESCE(lease_expires_at_ms, 0)
                 FROM sc_scan_runs WHERE schedule_slot_id = ?1",
                params![slot_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((db_run_id, db_owner_exec, db_status, db_epoch, db_expires_at_ms)) = existing
        else {
            bail!("LEASE_FENCED_OUT: {op} rejected because schedule slot '{slot_id}' does not exist");
        };
        if db_status != "RUNNING" {
            bail!(
                "LEASE_FENCED_OUT: {op} rejected because schedule slot '{slot_id}' is in status '{db_status}' (active run '{db_run_id}', owner execution '{db_owner_exec}', epoch {db_epoch})"
            );
        }
        if db_run_id != run_id {
            bail!(
                "LEASE_FENCED_OUT: {op} rejected because schedule slot '{slot_id}' is owned by run '{db_run_id}', rejecting stale writer '{run_id}'"
            );
        }
        if db_owner_exec != execution_id {
            bail!(
                "LEASE_FENCED_OUT: {op} rejected because schedule slot '{slot_id}' is owned by execution '{db_owner_exec}', rejecting unauthorized execution '{execution_id}'"
            );
        }
        if db_epoch != lease_epoch {
            bail!(
                "LEASE_FENCED_OUT: {op} rejected because schedule slot '{slot_id}' active leaseEpoch is {db_epoch}, rejecting stale epoch {lease_epoch}"
            );
        }
        if db_expires_at_ms > 0 && now_ms >= db_expires_at_ms {
            bail!(
                "LEASE_FENCED_OUT: {op} rejected because schedule slot '{slot_id}' lease expired at {db_expires_at_ms} (now {now_ms})"
            );
        }
        Ok(())
    }

    pub fn complete_schedule_slot(&self, req: &Value) -> Result<Value> {
        self.complete_schedule_slot_at(req, Self::now_epoch_ms())
    }

    pub fn complete_schedule_slot_at(&self, req: &Value, now_ms: i64) -> Result<Value> {
        let (slot_id, run_id, execution_id, lease_epoch) =
            Self::extract_required_lease(req, "complete_schedule_slot")?;
        let status = req["status"].as_str().unwrap_or("COMPLETED");
        let summary = &req["summary"];
        let now = req["updatedAt"].as_str().unwrap_or("2026-12-03T02:05:00Z");

        let _g = self.lock.lock().expect("sc lock");
        let mut conn = Connection::open(&self.db_path)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::verify_active_lease_in_tx(
            &tx,
            slot_id,
            run_id,
            execution_id,
            lease_epoch,
            now_ms,
            "complete_schedule_slot",
        )?;

        let updated = tx.execute(
            "UPDATE sc_scan_runs
             SET status = ?1, summary_json = ?2, updated_at = ?3
             WHERE schedule_slot_id = ?4
               AND status = 'RUNNING'
               AND run_id = ?5
               AND COALESCE(owner_execution_id, '') = ?6
               AND COALESCE(lease_epoch, 1) = ?7",
            params![
                status,
                summary.to_string(),
                now,
                slot_id,
                run_id,
                execution_id,
                lease_epoch
            ],
        )?;
        ensure!(
            updated == 1,
            "LEASE_FENCED_OUT: conditional completion fenced for schedule slot '{slot_id}'"
        );
        tx.commit()?;
        Ok(json!({
            "ok": true,
            "scheduleSlotId": slot_id,
            "runId": run_id,
            "ownerExecutionId": execution_id,
            "leaseEpoch": lease_epoch,
            "status": status
        }))
    }

    /// Lease-fenced publication of a supply-chain report artifact. Validates active, unexpired
    /// schedule lease ownership inside a `BEGIN IMMEDIATE` transaction before writing both the
    /// immutable run-scoped copy (`sc-runs/<runId>/<relPath>`) and the published top-level report.
    pub fn publish_report_artifact(
        &self,
        artifacts: &crate::LocalArtifactStore,
        req: &Value,
    ) -> Result<Value> {
        self.publish_report_artifact_at(artifacts, req, Self::now_epoch_ms())
    }

    pub fn publish_report_artifact_at(
        &self,
        artifacts: &crate::LocalArtifactStore,
        req: &Value,
        now_ms: i64,
    ) -> Result<Value> {
        let (slot_id, run_id, execution_id, lease_epoch) =
            Self::extract_required_lease(req, "publish_report_artifact")?;
        let raw_rel = req["relPath"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .context("relPath required")?;
        let rel_path = Self::normalize_single_segment_rel(raw_rel).ok_or_else(|| {
            anyhow::anyhow!("invalid published supply-chain report relPath '{raw_rel}'")
        })?;
        ensure!(
            PUBLISHED_SUPPLY_CHAIN_REPORT_PATHS.contains(&rel_path.as_str()),
            "unsupported published supply-chain report path '{rel_path}'"
        );
        let safe_run_id = Self::normalize_single_segment_rel(run_id)
            .ok_or_else(|| anyhow::anyhow!("invalid runId '{run_id}' for report publication"))?;
        let run_scoped_rel = format!("sc-runs/{safe_run_id}/{rel_path}");

        let _g = self.lock.lock().expect("sc lock");
        let mut conn = Connection::open(&self.db_path)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::verify_active_lease_in_tx(
            &tx,
            slot_id,
            run_id,
            execution_id,
            lease_epoch,
            now_ms,
            "publish_report_artifact",
        )?;

        let run_res = artifacts.write_json_artifact(&run_scoped_rel, &req["data"])?;
        let pub_res = artifacts.write_json_artifact(&rel_path, &req["data"])?;
        tx.commit()?;
        Ok(json!({
            "ok": true,
            "scheduleSlotId": slot_id,
            "runId": run_id,
            "ownerExecutionId": execution_id,
            "leaseEpoch": lease_epoch,
            "runScopedRelPath": run_scoped_rel,
            "publishedRelPath": rel_path,
            "bytes": pub_res["bytes"],
            "sha256": pub_res["sha256"],
            "runScopedSha256": run_res["sha256"]
        }))
    }

    pub fn list_schedule_runs(&self) -> Result<Vec<Value>> {
        let _g = self.lock.lock().expect("sc lock");
        let conn = Connection::open(&self.db_path)?;
        let mut stmt = conn.prepare(
            "SELECT schedule_slot_id, run_id, COALESCE(owner_execution_id, ''), scheduled_utc, status, missed_previous_slots,
                    summary_json, updated_at, COALESCE(lease_epoch, 1),
                    COALESCE(lease_expires_at_ms, 0), reclaimed_from_run_id
             FROM sc_scan_runs ORDER BY lease_epoch ASC, schedule_slot_id ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                let sum_str: String = r.get(6)?;
                Ok(json!({
                    "scheduleSlotId": r.get::<_, String>(0)?,
                    "runId": r.get::<_, String>(1)?,
                    "ownerExecutionId": r.get::<_, String>(2)?,
                    "scheduledUtc": r.get::<_, String>(3)?,
                    "status": r.get::<_, String>(4)?,
                    "missedPreviousSlots": r.get::<_, i64>(5)?,
                    "summary": serde_json::from_str::<Value>(&sum_str).unwrap_or_else(|_| json!({})),
                    "updatedAt": r.get::<_, String>(7)?,
                    "leaseEpoch": r.get::<_, i64>(8)?,
                    "leaseExpiresAtMs": r.get::<_, i64>(9)?,
                    "reclaimedFromRunId": r.get::<_, Option<String>>(10)?
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_findings(&self) -> Result<Vec<Value>> {
        let _g = self.lock.lock().expect("sc lock");
        let conn = Connection::open(&self.db_path)?;
        let mut stmt = conn.prepare(
            "SELECT finding_id, cve_id, package_name, affected_release, severity, impact_class,
                    lifecycle_state, remediation_state, advisory_fingerprint, investigated_version,
                    evidence_json, history_json, updated_at
             FROM sc_findings ORDER BY finding_id ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                let ev_str: String = r.get(10)?;
                let hist_str: String = r.get(11)?;
                Ok(json!({
                    "findingId": r.get::<_, String>(0)?,
                    "cveId": r.get::<_, String>(1)?,
                    "packageName": r.get::<_, String>(2)?,
                    "affectedRelease": r.get::<_, String>(3)?,
                    "severity": r.get::<_, String>(4)?,
                    "impactClass": r.get::<_, String>(5)?,
                    "lifecycleState": r.get::<_, String>(6)?,
                    "remediationState": r.get::<_, String>(7)?,
                    "advisoryFingerprint": r.get::<_, String>(8)?,
                    "investigatedVersion": r.get::<_, i64>(9)?,
                    "evidence": serde_json::from_str::<Value>(&ev_str).unwrap_or_else(|_| json!({})),
                    "history": serde_json::from_str::<Value>(&hist_str).unwrap_or_else(|_| json!([])),
                    "updatedAt": r.get::<_, String>(12)?
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Durable lifecycle upsert with history preservation and human-only `ACCEPTED_RISK` guard.
    pub fn upsert_finding(&self, req: &Value) -> Result<Value> {
        self.upsert_finding_at(req, Self::now_epoch_ms())
    }

    pub fn upsert_finding_at(&self, req: &Value, now_ms: i64) -> Result<Value> {
        let finding_id = req["findingId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("findingId required")?;
        let lifecycle = req["lifecycleState"].as_str().unwrap_or("NEW");
        ensure!(
            VALID_FINDING_LIFECYCLE_STATES.contains(&lifecycle),
            "invalid finding lifecycleState '{lifecycle}'"
        );
        let impact_class = req["impactClass"].as_str().unwrap_or("IMPACT_UNKNOWN");
        ensure!(
            VALID_IMPACT_CLASSES.contains(&impact_class),
            "invalid impactClass '{impact_class}'"
        );
        if lifecycle == "ACCEPTED_RISK" {
            let human_approver = req["humanApprover"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            ensure!(
                human_approver.is_some(),
                "UNAUTHORIZED_RISK_ACCEPTANCE: only authorized humans may transition a finding to ACCEPTED_RISK"
            );
        }

        let (slot_id, run_id, execution_id, lease_epoch) =
            Self::extract_required_lease(req, "upsert_finding")?;

        let _g = self.lock.lock().expect("sc lock");
        let mut conn = Connection::open(&self.db_path)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::verify_active_lease_in_tx(
            &tx,
            slot_id,
            run_id,
            execution_id,
            lease_epoch,
            now_ms,
            "upsert_finding",
        )?;

        let prior: Option<(String, String, i64)> = tx
            .query_row(
                "SELECT lifecycle_state, history_json, investigated_version FROM sc_findings WHERE finding_id = ?1",
                params![finding_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok();

        let mut history: Vec<Value> = prior
            .as_ref()
            .and_then(|(_, h, _)| serde_json::from_str(h).ok())
            .unwrap_or_default();
        let now = req["updatedAt"].as_str().unwrap_or("2026-12-03T02:02:00Z");
        let prior_state = prior.as_ref().map(|(s, _, _)| s.as_str());
        let next_ver = if req["markInvestigated"].as_bool().unwrap_or(false) {
            prior.as_ref().map(|(_, _, v)| *v + 1).unwrap_or(1)
        } else {
            prior.as_ref().map(|(_, _, v)| *v).unwrap_or(0)
        };

        // Reopen if previously RESOLVED and now recurring as CONFIRMED/NEW
        let effective_state = if prior_state == Some("RESOLVED")
            && matches!(lifecycle, "NEW" | "CONFIRMED" | "INVESTIGATING")
        {
            "REOPENED"
        } else {
            lifecycle
        };

        history.push(json!({
            "at": now,
            "fromState": prior_state,
            "toState": effective_state,
            "impactClass": impact_class,
            "remediationState": req["remediationState"].as_str().unwrap_or("none"),
            "note": req["transitionNote"].as_str().unwrap_or("scan update")
        }));

        tx.execute(
            "INSERT INTO sc_findings (
                finding_id, cve_id, package_name, affected_release, severity, impact_class,
                lifecycle_state, remediation_state, advisory_fingerprint, investigated_version,
                evidence_json, history_json, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(finding_id) DO UPDATE SET
                affected_release = excluded.affected_release,
                severity = excluded.severity,
                impact_class = excluded.impact_class,
                lifecycle_state = excluded.lifecycle_state,
                remediation_state = excluded.remediation_state,
                advisory_fingerprint = excluded.advisory_fingerprint,
                investigated_version = excluded.investigated_version,
                evidence_json = excluded.evidence_json,
                history_json = excluded.history_json,
                updated_at = excluded.updated_at",
            params![
                finding_id,
                req["cveId"].as_str().unwrap_or(""),
                req["packageName"].as_str().unwrap_or(""),
                req["affectedRelease"].as_str().unwrap_or("release/wasm"),
                req["severity"].as_str().unwrap_or("MEDIUM"),
                impact_class,
                effective_state,
                req["remediationState"].as_str().unwrap_or("none"),
                req["advisoryFingerprint"].as_str().unwrap_or(""),
                next_ver,
                req["evidence"].to_string(),
                serde_json::to_string(&history)?,
                now
            ],
        )?;
        tx.commit()?;
        Ok(json!({
            "ok": true,
            "findingId": finding_id,
            "lifecycleState": effective_state,
            "investigatedVersion": next_ver,
            "historyLength": history.len()
        }))
    }

    /// Event-driven local notification delivery with durable deduplication keyed by
    /// `(findingId, affectedRelease, severity, remediationState)` and injectable delivery failure.
    /// Validates active, unexpired schedule lease ownership atomically inside the same transaction so
    /// expired or reclaimed/stale workers cannot record notifications. NEVER sends real external emails.
    pub fn deliver_notification(&self, req: &Value) -> Result<Value> {
        self.deliver_notification_at(req, Self::now_epoch_ms())
    }

    pub fn deliver_notification_at(&self, req: &Value, now_ms: i64) -> Result<Value> {
        let (slot_id, run_id, execution_id, lease_epoch) =
            Self::extract_required_lease(req, "deliver_notification")?;
        let finding_id = req["findingId"].as_str().unwrap_or("SCAN_MONITORING");
        let affected_release = req["affectedRelease"].as_str().unwrap_or("release/wasm");
        let severity = req["severity"].as_str().unwrap_or("HIGH");
        let remediation_state = req["remediationState"].as_str().unwrap_or("none");
        let kind = req["notificationKind"].as_str().unwrap_or("PRODUCTION_ALERT");
        let escalation_override = req["escalationDeadlineReached"].as_bool().unwrap_or(false);
        let dedup_key = if escalation_override {
            format!("{finding_id}|{affected_release}|{severity}|{remediation_state}|escalated")
        } else {
            format!("{finding_id}|{affected_release}|{severity}|{remediation_state}")
        };

        let _g = self.lock.lock().expect("sc lock");
        let mut conn = Connection::open(&self.db_path)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::verify_active_lease_in_tx(
            &tx,
            slot_id,
            run_id,
            execution_id,
            lease_epoch,
            now_ms,
            "deliver_notification",
        )?;

        // Check durable deduplication inside the same fenced transaction so retries/duplicates never spam
        let exists: Option<i64> = tx
            .query_row(
                "SELECT delivery_count FROM sc_notifications WHERE dedup_key = ?1",
                params![dedup_key],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(cnt) = exists {
            tx.commit()?;
            return Ok(json!({
                "ok": true,
                "delivered": false,
                "deduplicatedSuppressed": true,
                "dedupKey": dedup_key,
                "priorDeliveryCount": cnt,
                "mode": "local_mock_delivery"
            }));
        }

        // Fault injection for email delivery failure (e.g. SMTP/SES outage on hit 1 -> retry succeeds)
        if let Some(action) = self
            .faults
            .check(FaultBoundary::DuringOutputCommit, "email_delivery")
        {
            if matches!(
                action,
                FaultAction::WriteFailure | FaultAction::Http503Outage | FaultAction::TimeoutUnknownOutcome
            ) {
                bail!("EMAIL_DELIVERY_FAILED: injected local notification transport outage");
            }
        }

        tx.execute(
            "INSERT INTO sc_notifications (
                dedup_key, finding_id, affected_release, severity, remediation_state,
                notification_kind, subject, body_json, delivery_count, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9)",
            params![
                dedup_key,
                finding_id,
                affected_release,
                severity,
                remediation_state,
                kind,
                req["subject"].as_str().unwrap_or("Rippflow Security Alert"),
                req["body"].to_string(),
                req["createdAt"].as_str().unwrap_or("2026-12-03T02:04:00Z")
            ],
        )?;
        tx.commit()?;
        Ok(json!({
            "ok": true,
            "delivered": true,
            "deduplicatedSuppressed": false,
            "dedupKey": dedup_key,
            "notificationKind": kind,
            "mode": "local_mock_delivery"
        }))
    }

    pub fn list_notifications(&self) -> Result<Vec<Value>> {
        let _g = self.lock.lock().expect("sc lock");
        let conn = Connection::open(&self.db_path)?;
        let mut stmt = conn.prepare(
            "SELECT dedup_key, finding_id, affected_release, severity, remediation_state, notification_kind, subject, delivery_count, created_at
             FROM sc_notifications ORDER BY rowid ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(json!({
                    "dedupKey": r.get::<_, String>(0)?,
                    "findingId": r.get::<_, String>(1)?,
                    "affectedRelease": r.get::<_, String>(2)?,
                    "severity": r.get::<_, String>(3)?,
                    "remediationState": r.get::<_, String>(4)?,
                    "notificationKind": r.get::<_, String>(5)?,
                    "subject": r.get::<_, String>(6)?,
                    "deliveryCount": r.get::<_, i64>(7)?,
                    "createdAt": r.get::<_, String>(8)?
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Strictly read-only repository inspection during security investigations.
    pub fn read_only_repo_inspect(&self, req: &Value) -> Result<Value> {
        let mode = req["mode"].as_str().unwrap_or("read");
        if mode != "read" {
            bail!("READ_ONLY_REPO_VIOLATION: mutating mode '{mode}' is forbidden during security investigation");
        }
        let rel = req["relPath"].as_str().unwrap_or("");
        let p = Path::new(rel);
        ensure!(
            !p.is_absolute()
                && !p
                    .components()
                    .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_))),
            "READ_ONLY_REPO_VIOLATION: path traversal rejected ('{rel}')"
        );
        let full = self.read_only_root.join(p);
        let content = fs::read_to_string(&full)
            .with_context(|| format!("read-only inspect {}", full.display()))?;
        let bounded: String = content.chars().take(16_384).collect();
        Ok(json!({
            "ok": true,
            "readOnly": true,
            "relPath": rel,
            "bytesReturned": bounded.len(),
            "excerpt": bounded
        }))
    }

    pub fn authorize_remediation(&self, req: &Value) -> Result<Value> {
        let finding_id = req["findingId"].as_str().context("findingId required")?;
        let authorized_by = req["authorizedBy"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .context("authorizedBy human identity required")?;
        let allow_pr = req["allowPrCreation"].as_bool().unwrap_or(false);
        let token = req["authorizationToken"]
            .as_str()
            .unwrap_or("human-auth-token");
        let _g = self.lock.lock().expect("sc lock");
        let conn = Connection::open(&self.db_path)?;
        conn.execute(
            "INSERT OR REPLACE INTO sc_remediation_auth (finding_id, authorized_by, allow_pr_creation, authorization_token, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                finding_id,
                authorized_by,
                if allow_pr { 1i64 } else { 0i64 },
                token,
                req["createdAt"].as_str().unwrap_or("2026-12-03T02:10:00Z")
            ],
        )?;
        Ok(json!({
            "ok": true,
            "findingId": finding_id,
            "authorizedBy": authorized_by,
            "allowPrCreation": allow_pr
        }))
    }

    /// Gate for optional remediation workflow — fails closed with UNAUTHORIZED_REMEDIATION
    /// unless explicit human authorization exists, and NEVER permits automatic merge or deploy.
    pub fn check_remediation_authorization(&self, req: &Value) -> Result<Value> {
        let finding_id = req["findingId"].as_str().unwrap_or("");
        let action = req["action"].as_str().unwrap_or("prepare_patch");
        let supplied_token = req["authorizationToken"].as_str().unwrap_or("");
        if matches!(
            action,
            "auto_merge" | "merge_main" | "production_deploy" | "release_promotion" | "infra_modify"
        ) {
            bail!("UNAUTHORIZED_REMEDIATION: forbidden autonomous action '{action}' (human review and approval required)");
        }
        let _g = self.lock.lock().expect("sc lock");
        let conn = Connection::open(&self.db_path)?;
        let auth: Option<(String, i64, String)> = conn
            .query_row(
                "SELECT authorized_by, allow_pr_creation, authorization_token FROM sc_remediation_auth WHERE finding_id = ?1",
                params![finding_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok();
        let Some((by, allow_pr, expected_tok)) = auth else {
            bail!("UNAUTHORIZED_REMEDIATION: no explicit human authorization recorded for finding '{finding_id}'");
        };
        if supplied_token != expected_tok {
            bail!("UNAUTHORIZED_REMEDIATION: invalid authorization token for finding '{finding_id}'");
        }
        if action == "create_pr" && allow_pr == 0 {
            bail!("UNAUTHORIZED_REMEDIATION: PR creation not explicitly authorized for finding '{finding_id}'");
        }
        Ok(json!({
            "authorized": true,
            "findingId": finding_id,
            "action": action,
            "authorizedBy": by,
            "autoMergePermitted": false,
            "productionDeployPermitted": false
        }))
    }

    pub fn stats(&self) -> Result<Value> {
        let _g = self.lock.lock().expect("sc lock");
        let conn = Connection::open(&self.db_path)?;
        let findings: i64 =
            conn.query_row("SELECT COUNT(*) FROM sc_findings", [], |r| r.get(0))?;
        let scans: i64 =
            conn.query_row("SELECT COUNT(*) FROM sc_scan_runs", [], |r| r.get(0))?;
        let notifications: i64 =
            conn.query_row("SELECT COUNT(*) FROM sc_notifications", [], |r| r.get(0))?;
        Ok(json!({
            "findingsCount": findings,
            "scanRunsCount": scans,
            "notificationsDeliveredCount": notifications
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn enforces_schedule_dedup_human_risk_acceptance_and_notification_dedup() {
        let dir = tempdir().unwrap();
        let reg = SupplyChainRegistryAdapter::open(
            dir.path().join("sc.db"),
            dir.path().to_path_buf(),
            FaultInjector::new(),
        )
        .unwrap();

        // Schedule lock + duplicate rejection (missing executionId rejected fail-closed)
        assert!(reg
            .acquire_schedule_slot(&json!({"scheduleSlotId": "2026-12-03T02:00Z", "runId": "r1"}))
            .is_err());
        let s1 = reg
            .acquire_schedule_slot(&json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "r1",
                "executionId": "exec-r1"
            }))
            .unwrap();
        assert_eq!(s1["admitted"], true);
        assert_eq!(s1["ownerExecutionId"], "exec-r1");
        let epoch1 = s1["leaseEpoch"].as_i64().unwrap();
        let s_overlap = reg
            .acquire_schedule_slot(&json!({
                "scheduleSlotId": "2026-12-03T03:00Z",
                "runId": "r2",
                "executionId": "exec-r2"
            }))
            .unwrap();
        assert_eq!(s_overlap["admitted"], false);
        assert_eq!(s_overlap["reason"], "OVERLAPPING_SCAN_IN_PROGRESS");

        // Active-scan duplicate with SAME scheduleSlotId & SAME runId but DIFFERENT executionId MUST NOT share the lease!
        let s_same_run_dup = reg
            .acquire_schedule_slot(&json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "r1",
                "executionId": "exec-r1-duplicate"
            }))
            .unwrap();
        assert_eq!(s_same_run_dup["admitted"], false);
        assert_eq!(s_same_run_dup["duplicateScheduleEvent"], true);
        assert_eq!(s_same_run_dup["reason"], "DUPLICATE_SCHEDULE_SLOT_RUNNING");
        assert_eq!(s_same_run_dup["activeOwnerExecutionId"], "exec-r1");

        // ACCEPTED_RISK rejected without humanApprover (even before lease check)
        let risk_err = reg
            .upsert_finding(&json!({
                "findingId": "FND-1",
                "cveId": "CVE-2026-1",
                "packageName": "wasmtime",
                "impactClass": "PRODUCTION_HOST_IMPACT",
                "lifecycleState": "ACCEPTED_RISK"
            }))
            .unwrap_err();
        assert!(risk_err.to_string().contains("UNAUTHORIZED_RISK_ACCEPTANCE"));

        // Notification deduplication while lease is active
        let n1 = reg
            .deliver_notification(&json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "r1",
                "executionId": "exec-r1",
                "leaseEpoch": epoch1,
                "findingId": "FND-1",
                "affectedRelease": "release/wasm",
                "severity": "CRITICAL",
                "remediationState": "patch_available",
                "notificationKind": "CRITICAL_ESCALATION"
            }))
            .unwrap();
        assert_eq!(n1["delivered"], true);
        let n2 = reg
            .deliver_notification(&json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "r1",
                "executionId": "exec-r1",
                "leaseEpoch": epoch1,
                "findingId": "FND-1",
                "affectedRelease": "release/wasm",
                "severity": "CRITICAL",
                "remediationState": "patch_available",
                "notificationKind": "CRITICAL_ESCALATION"
            }))
            .unwrap();
        assert_eq!(n2["delivered"], false);
        assert_eq!(n2["deduplicatedSuppressed"], true);

        reg.complete_schedule_slot(&json!({
            "scheduleSlotId": "2026-12-03T02:00Z",
            "runId": "r1",
            "executionId": "exec-r1",
            "leaseEpoch": epoch1,
            "status": "COMPLETED",
            "summary": {}
        }))
        .unwrap();
        let s_dup = reg
            .acquire_schedule_slot(&json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "r3",
                "executionId": "exec-r3"
            }))
            .unwrap();
        assert_eq!(s_dup["admitted"], false);
        assert_eq!(s_dup["duplicateScheduleEvent"], true);

        // Unauthorized remediation rejected fail-closed
        assert!(reg
            .check_remediation_authorization(&json!({"findingId": "FND-1", "action": "prepare_patch"}))
            .is_err());
    }

    #[test]
    fn reclaims_abandoned_expired_schedule_slot_and_fences_stale_writer() {
        let dir = tempdir().unwrap();
        let artifacts = crate::LocalArtifactStore::new(
            dir.path().join("dataset"),
            dir.path().join("output"),
            FaultInjector::new(),
        )
        .unwrap();
        let reg = SupplyChainRegistryAdapter::open(
            dir.path().join("sc-lease.db"),
            dir.path().to_path_buf(),
            FaultInjector::new(),
        )
        .unwrap();

        assert!(SupplyChainRegistryAdapter::is_published_supply_chain_report_path("supply-chain-report.json"));
        assert!(SupplyChainRegistryAdapter::is_published_supply_chain_report_path("./notification-email.json"));
        assert!(!SupplyChainRegistryAdapter::is_published_supply_chain_report_path("sc-runs/r1/supply-chain-report.json"));
        assert!(SupplyChainRegistryAdapter::is_protected_supply_chain_report_path("supply-chain-report.json"));
        assert!(SupplyChainRegistryAdapter::is_protected_supply_chain_report_path("sc-runs/r1/supply-chain-report.json"));
        assert!(SupplyChainRegistryAdapter::is_protected_supply_chain_report_path("./sc-runs/r1/notification-email.json"));
        assert!(!SupplyChainRegistryAdapter::is_protected_supply_chain_report_path("sc-skips/r1/exec-1/supply-chain-report.json"));

        // 1. Nightly slot 1 starts at t = 1_000_000 with TTL = 60_000 ms (expires at 1_060_000)
        let s1 = reg
            .acquire_schedule_slot_at(
                &json!({
                    "scheduleSlotId": "2026-12-03T02:00Z",
                    "runId": "run-crashed-1",
                    "executionId": "exec-crashed-1",
                    "scheduledUtc": "2026-12-03T02:00:00Z",
                    "leaseTtlMs": 60_000
                }),
                1_000_000,
            )
            .unwrap();
        assert_eq!(s1["admitted"], true);
        let epoch1 = s1["leaseEpoch"].as_i64().unwrap();
        assert_eq!(epoch1, 1);

        // 1b. Missing runId, executionId, or leaseEpoch fails closed across ALL 4 lease-owned mutations
        for missing_req in [
            json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "executionId": "exec-crashed-1",
                "leaseEpoch": epoch1,
                "status": "COMPLETED",
                "summary": {}
            }),
            json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "run-crashed-1",
                "leaseEpoch": epoch1,
                "status": "COMPLETED",
                "summary": {}
            }),
            json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "run-crashed-1",
                "executionId": "exec-crashed-1",
                "status": "COMPLETED",
                "summary": {}
            }),
        ] {
            let err = reg.complete_schedule_slot_at(&missing_req, 1_010_000).unwrap_err();
            assert!(err.to_string().contains("LEASE_FENCED_OUT"), "{err}");
        }
        for missing_req in [
            json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "executionId": "exec-crashed-1",
                "leaseEpoch": epoch1,
                "findingId": "FND-MISSING-RUN",
                "cveId": "CVE-2026-9991",
                "packageName": "wasmtime",
                "impactClass": "PRODUCTION_HOST_IMPACT",
                "lifecycleState": "CONFIRMED",
                "evidence": {}
            }),
            json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "run-crashed-1",
                "leaseEpoch": epoch1,
                "findingId": "FND-MISSING-EXEC",
                "cveId": "CVE-2026-9991",
                "packageName": "wasmtime",
                "impactClass": "PRODUCTION_HOST_IMPACT",
                "lifecycleState": "CONFIRMED",
                "evidence": {}
            }),
            json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "run-crashed-1",
                "executionId": "exec-crashed-1",
                "findingId": "FND-MISSING-EPOCH",
                "cveId": "CVE-2026-9991",
                "packageName": "wasmtime",
                "impactClass": "PRODUCTION_HOST_IMPACT",
                "lifecycleState": "CONFIRMED",
                "evidence": {}
            }),
        ] {
            let err = reg.upsert_finding_at(&missing_req, 1_010_000).unwrap_err();
            assert!(err.to_string().contains("LEASE_FENCED_OUT"), "{err}");
        }
        for missing_req in [
            json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "executionId": "exec-crashed-1",
                "leaseEpoch": epoch1,
                "findingId": "FND-MISSING-RUN",
                "affectedRelease": "release/wasm",
                "severity": "CRITICAL",
                "remediationState": "patch_available",
                "notificationKind": "CRITICAL_ESCALATION"
            }),
            json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "run-crashed-1",
                "leaseEpoch": epoch1,
                "findingId": "FND-MISSING-EXEC",
                "affectedRelease": "release/wasm",
                "severity": "CRITICAL",
                "remediationState": "patch_available",
                "notificationKind": "CRITICAL_ESCALATION"
            }),
            json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "run-crashed-1",
                "executionId": "exec-crashed-1",
                "findingId": "FND-MISSING-EPOCH",
                "affectedRelease": "release/wasm",
                "severity": "CRITICAL",
                "remediationState": "patch_available",
                "notificationKind": "CRITICAL_ESCALATION"
            }),
        ] {
            let err = reg.deliver_notification_at(&missing_req, 1_010_000).unwrap_err();
            assert!(err.to_string().contains("LEASE_FENCED_OUT"), "{err}");
        }
        for missing_req in [
            json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "executionId": "exec-crashed-1",
                "leaseEpoch": epoch1,
                "relPath": "supply-chain-report.json",
                "data": {"runId": "missing"}
            }),
            json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "run-crashed-1",
                "leaseEpoch": epoch1,
                "relPath": "supply-chain-report.json",
                "data": {"runId": "missing-exec"}
            }),
            json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "run-crashed-1",
                "executionId": "exec-crashed-1",
                "relPath": "supply-chain-report.json",
                "data": {"runId": "missing"}
            }),
        ] {
            let err = reg
                .publish_report_artifact_at(&artifacts, &missing_req, 1_010_000)
                .unwrap_err();
            assert!(err.to_string().contains("LEASE_FENCED_OUT"), "{err}");
        }

        // Active owner slot 1 writes one legitimate finding & published report at t = 1_020_000 (< 1_060_000)
        reg.upsert_finding_at(
            &json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "run-crashed-1",
                "executionId": "exec-crashed-1",
                "leaseEpoch": epoch1,
                "findingId": "FND-BASE-1",
                "cveId": "CVE-2026-9001",
                "packageName": "wasmtime",
                "impactClass": "PRODUCTION_HOST_IMPACT",
                "lifecycleState": "CONFIRMED",
                "remediationState": "none",
                "evidence": {"writer": "run-crashed-1-before-crash"}
            }),
            1_020_000,
        )
        .unwrap();
        let pub1 = reg
            .publish_report_artifact_at(
                &artifacts,
                &json!({
                    "scheduleSlotId": "2026-12-03T02:00Z",
                    "runId": "run-crashed-1",
                    "executionId": "exec-crashed-1",
                    "leaseEpoch": epoch1,
                    "relPath": "supply-chain-report.json",
                    "data": {"runId": "run-crashed-1", "overallStatus": "CRITICAL_ESCALATION"}
                }),
                1_020_000,
            )
            .unwrap();
        assert_eq!(pub1["runScopedRelPath"], "sc-runs/run-crashed-1/supply-chain-report.json");
        assert_eq!(pub1["publishedRelPath"], "supply-chain-report.json");

        // 2. While lease is still active (t = 1_030_000 < 1_060_000), another slot is rejected
        let s_active_overlap = reg
            .acquire_schedule_slot_at(
                &json!({
                    "scheduleSlotId": "2026-12-04T02:00Z",
                    "runId": "run-early-overlap",
                    "executionId": "exec-early-overlap",
                    "scheduledUtc": "2026-12-04T02:00:00Z",
                    "leaseTtlMs": 60_000
                }),
                1_030_000,
            )
            .unwrap();
        assert_eq!(s_active_overlap["admitted"], false);
        assert_eq!(s_active_overlap["reason"], "OVERLAPPING_SCAN_IN_PROGRESS");

        // 2b. INTERVAL BETWEEN EXPIRY AND RECLAIM (t = 1_060_000 & 1_065_000 >= 1_060_000, BEFORE any reclaim!):
        //     Slot 1 is STILL RUNNING in sc_scan_runs, yet ALL 4 lease-owned mutations MUST fail closed!
        let findings_before_expiry = reg.list_findings().unwrap();
        let notifs_before_expiry = reg.list_notifications().unwrap();
        let runs_before_expiry = reg.list_schedule_runs().unwrap();
        let report_before_expiry =
            fs::read(artifacts.output_root().join("supply-chain-report.json")).unwrap();

        for expired_t in [1_060_000, 1_065_000] {
            let exp_upsert = reg.upsert_finding_at(
                &json!({
                    "scheduleSlotId": "2026-12-03T02:00Z",
                    "runId": "run-crashed-1",
                    "executionId": "exec-crashed-1",
                    "leaseEpoch": epoch1,
                    "findingId": "FND-BASE-1",
                    "cveId": "CVE-2026-9001",
                    "packageName": "wasmtime",
                    "impactClass": "NOT_AFFECTED",
                    "lifecycleState": "NOT_AFFECTED",
                    "evidence": {"writer": "expired-before-reclaim"}
                }),
                expired_t,
            );
            let e_u = exp_upsert.unwrap_err().to_string();
            assert!(e_u.contains("LEASE_FENCED_OUT") && e_u.contains("lease expired"), "{e_u}");

            let exp_notify = reg.deliver_notification_at(
                &json!({
                    "scheduleSlotId": "2026-12-03T02:00Z",
                    "runId": "run-crashed-1",
                    "executionId": "exec-crashed-1",
                    "leaseEpoch": epoch1,
                    "findingId": "FND-BASE-1",
                    "affectedRelease": "release/wasm",
                    "severity": "CRITICAL",
                    "remediationState": "expired_alert",
                    "notificationKind": "CRITICAL_ESCALATION"
                }),
                expired_t,
            );
            let e_n = exp_notify.unwrap_err().to_string();
            assert!(e_n.contains("LEASE_FENCED_OUT") && e_n.contains("lease expired"), "{e_n}");

            let exp_publish = reg.publish_report_artifact_at(
                &artifacts,
                &json!({
                    "scheduleSlotId": "2026-12-03T02:00Z",
                    "runId": "run-crashed-1",
                    "executionId": "exec-crashed-1",
                    "leaseEpoch": epoch1,
                    "relPath": "supply-chain-report.json",
                    "data": {"runId": "run-crashed-1", "overallStatus": "EXPIRED_OVERWRITE"}
                }),
                expired_t,
            );
            let e_p = exp_publish.unwrap_err().to_string();
            assert!(e_p.contains("LEASE_FENCED_OUT") && e_p.contains("lease expired"), "{e_p}");

            let exp_complete = reg.complete_schedule_slot_at(
                &json!({
                    "scheduleSlotId": "2026-12-03T02:00Z",
                    "runId": "run-crashed-1",
                    "executionId": "exec-crashed-1",
                    "leaseEpoch": epoch1,
                    "status": "COMPLETED",
                    "summary": {}
                }),
                expired_t,
            );
            let e_c = exp_complete.unwrap_err().to_string();
            assert!(e_c.contains("LEASE_FENCED_OUT") && e_c.contains("lease expired"), "{e_c}");
        }
        assert_eq!(reg.list_findings().unwrap(), findings_before_expiry);
        assert_eq!(reg.list_notifications().unwrap(), notifs_before_expiry);
        assert_eq!(reg.list_schedule_runs().unwrap(), runs_before_expiry);
        assert_eq!(
            fs::read(artifacts.output_root().join("supply-chain-report.json")).unwrap(),
            report_before_expiry
        );

        // 3. Once lease expires (t = 1_070_000 >= 1_060_000),
        //    later nightly slot reclaims the abandoned slot and is admitted with epoch 2.
        let s2 = reg
            .acquire_schedule_slot_at(
                &json!({
                    "scheduleSlotId": "2026-12-04T02:00Z",
                    "runId": "run-next-nightly-2",
                    "executionId": "exec-next-nightly-2",
                    "scheduledUtc": "2026-12-04T02:00:00Z",
                    "leaseTtlMs": 60_000
                }),
                1_070_000,
            )
            .unwrap();
        assert_eq!(s2["admitted"], true);
        assert_eq!(s2["reclaimedAbandonedSlot"], true);
        let epoch2 = s2["leaseEpoch"].as_i64().unwrap();
        assert_eq!(epoch2, 2);

        // Snapshot findings, notifications, runs, and published report right after reclaim
        let findings_before_stale = reg.list_findings().unwrap();
        let notifs_before_stale = reg.list_notifications().unwrap();
        let runs_before_stale = reg.list_schedule_runs().unwrap();
        let report_before_stale =
            fs::read(artifacts.output_root().join("supply-chain-report.json")).unwrap();

        // 4. Stale zombie writer from run-crashed-1 is fenced out on finding upsert, notification, report publish, AND completion
        let stale_upsert = reg.upsert_finding_at(
            &json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "run-crashed-1",
                "executionId": "exec-crashed-1",
                "leaseEpoch": epoch1,
                "findingId": "FND-BASE-1",
                "cveId": "CVE-2026-9001",
                "packageName": "wasmtime",
                "impactClass": "NOT_AFFECTED",
                "lifecycleState": "NOT_AFFECTED",
                "remediationState": "stale_overwrite",
                "evidence": {"writer": "stale-zombie"}
            }),
            1_071_000,
        );
        assert!(
            stale_upsert.is_err()
                && stale_upsert.unwrap_err().to_string().contains("LEASE_FENCED_OUT")
        );

        let stale_notify = reg.deliver_notification_at(
            &json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "run-crashed-1",
                "executionId": "exec-crashed-1",
                "leaseEpoch": epoch1,
                "findingId": "FND-BASE-1",
                "affectedRelease": "release/wasm",
                "severity": "CRITICAL",
                "remediationState": "stale_alert",
                "notificationKind": "CRITICAL_ESCALATION"
            }),
            1_071_000,
        );
        assert!(
            stale_notify.is_err()
                && stale_notify.unwrap_err().to_string().contains("LEASE_FENCED_OUT")
        );

        let stale_publish = reg.publish_report_artifact_at(
            &artifacts,
            &json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "run-crashed-1",
                "executionId": "exec-crashed-1",
                "leaseEpoch": epoch1,
                "relPath": "supply-chain-report.json",
                "data": {"runId": "run-crashed-1", "overallStatus": "STALE_ZOMBIE"}
            }),
            1_071_000,
        );
        assert!(
            stale_publish.is_err()
                && stale_publish.unwrap_err().to_string().contains("LEASE_FENCED_OUT")
        );

        let stale_complete = reg.complete_schedule_slot_at(
            &json!({
                "scheduleSlotId": "2026-12-03T02:00Z",
                "runId": "run-crashed-1",
                "executionId": "exec-crashed-1",
                "leaseEpoch": epoch1,
                "status": "COMPLETED",
                "summary": {}
            }),
            1_071_000,
        );
        assert!(
            stale_complete.is_err()
                && stale_complete.unwrap_err().to_string().contains("LEASE_FENCED_OUT")
        );

        // Verify stale writer left findings, notifications, published report, and schedule runs 100% unchanged
        assert_eq!(reg.list_findings().unwrap(), findings_before_stale);
        assert_eq!(reg.list_notifications().unwrap(), notifs_before_stale);
        assert_eq!(reg.list_schedule_runs().unwrap(), runs_before_stale);
        assert_eq!(
            fs::read(artifacts.output_root().join("supply-chain-report.json")).unwrap(),
            report_before_stale
        );

        // 5. Wrong leaseEpoch on active slot 2 is also fenced out across all four mutations
        let wrong_epoch_upsert = reg.upsert_finding_at(
            &json!({
                "scheduleSlotId": "2026-12-04T02:00Z",
                "runId": "run-next-nightly-2",
                "executionId": "exec-next-nightly-2",
                "leaseEpoch": epoch1,
                "findingId": "FND-BASE-1",
                "cveId": "CVE-2026-9001",
                "packageName": "wasmtime",
                "impactClass": "PRODUCTION_HOST_IMPACT",
                "lifecycleState": "PATCH_AVAILABLE",
                "evidence": {}
            }),
            1_072_000,
        );
        assert!(
            wrong_epoch_upsert.is_err()
                && wrong_epoch_upsert.unwrap_err().to_string().contains("LEASE_FENCED_OUT")
        );
        let wrong_epoch_notify = reg.deliver_notification_at(
            &json!({
                "scheduleSlotId": "2026-12-04T02:00Z",
                "runId": "run-next-nightly-2",
                "executionId": "exec-next-nightly-2",
                "leaseEpoch": epoch1,
                "findingId": "FND-BASE-1",
                "affectedRelease": "release/wasm",
                "severity": "CRITICAL",
                "remediationState": "patch_available",
                "notificationKind": "CRITICAL_ESCALATION"
            }),
            1_072_000,
        );
        assert!(
            wrong_epoch_notify.is_err()
                && wrong_epoch_notify.unwrap_err().to_string().contains("LEASE_FENCED_OUT")
        );
        let wrong_epoch_publish = reg.publish_report_artifact_at(
            &artifacts,
            &json!({
                "scheduleSlotId": "2026-12-04T02:00Z",
                "runId": "run-next-nightly-2",
                "executionId": "exec-next-nightly-2",
                "leaseEpoch": epoch1,
                "relPath": "supply-chain-report.json",
                "data": {"wrongEpoch": true}
            }),
            1_072_000,
        );
        assert!(
            wrong_epoch_publish.is_err()
                && wrong_epoch_publish.unwrap_err().to_string().contains("LEASE_FENCED_OUT")
        );
        let wrong_epoch = reg.complete_schedule_slot_at(
            &json!({
                "scheduleSlotId": "2026-12-04T02:00Z",
                "runId": "run-next-nightly-2",
                "executionId": "exec-next-nightly-2",
                "leaseEpoch": epoch1,
                "status": "COMPLETED",
                "summary": {}
            }),
            1_072_000,
        );
        assert!(
            wrong_epoch.is_err()
                && wrong_epoch.unwrap_err().to_string().contains("LEASE_FENCED_OUT")
        );
        assert_eq!(reg.list_findings().unwrap(), findings_before_stale);
        assert_eq!(reg.list_notifications().unwrap(), notifs_before_stale);
        assert_eq!(
            fs::read(artifacts.output_root().join("supply-chain-report.json")).unwrap(),
            report_before_stale
        );

        // 6. Active owner updates finding, delivers notification, publishes report, and completes slot 2 cleanly with epoch 2
        let ok_upsert = reg
            .upsert_finding_at(
                &json!({
                    "scheduleSlotId": "2026-12-04T02:00Z",
                    "runId": "run-next-nightly-2",
                    "executionId": "exec-next-nightly-2",
                    "leaseEpoch": epoch2,
                    "findingId": "FND-BASE-1",
                    "cveId": "CVE-2026-9001",
                    "packageName": "wasmtime",
                    "impactClass": "PRODUCTION_HOST_IMPACT",
                    "lifecycleState": "PATCH_AVAILABLE",
                    "remediationState": "patch_available",
                    "evidence": {"writer": "run-next-nightly-2"}
                }),
                1_075_000,
            )
            .unwrap();
        assert_eq!(ok_upsert["ok"], true);
        let ok_notify = reg
            .deliver_notification_at(
                &json!({
                    "scheduleSlotId": "2026-12-04T02:00Z",
                    "runId": "run-next-nightly-2",
                    "executionId": "exec-next-nightly-2",
                    "leaseEpoch": epoch2,
                    "findingId": "FND-BASE-1",
                    "affectedRelease": "release/wasm",
                    "severity": "CRITICAL",
                    "remediationState": "patch_available",
                    "notificationKind": "CRITICAL_ESCALATION"
                }),
                1_075_000,
            )
            .unwrap();
        assert_eq!(ok_notify["delivered"], true);
        let ok_publish = reg
            .publish_report_artifact_at(
                &artifacts,
                &json!({
                    "scheduleSlotId": "2026-12-04T02:00Z",
                    "runId": "run-next-nightly-2",
                    "executionId": "exec-next-nightly-2",
                    "leaseEpoch": epoch2,
                    "relPath": "supply-chain-report.json",
                    "data": {"runId": "run-next-nightly-2", "overallStatus": "NO_NOTIFICATION_REQUIRED"}
                }),
                1_075_000,
            )
            .unwrap();
        assert_eq!(ok_publish["ok"], true);
        assert!(artifacts
            .output_root()
            .join("sc-runs/run-next-nightly-2/supply-chain-report.json")
            .is_file());
        let pub_json: Value = serde_json::from_str(
            &fs::read_to_string(artifacts.output_root().join("supply-chain-report.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(pub_json["runId"], "run-next-nightly-2");

        let ok2 = reg
            .complete_schedule_slot_at(
                &json!({
                    "scheduleSlotId": "2026-12-04T02:00Z",
                    "runId": "run-next-nightly-2",
                    "executionId": "exec-next-nightly-2",
                    "leaseEpoch": epoch2,
                    "status": "COMPLETED",
                    "summary": {"recoveredAfterAbandonment": true}
                }),
                1_076_000,
            )
            .unwrap();
        assert_eq!(ok2["ok"], true);
        assert_eq!(ok2["leaseEpoch"], epoch2);

        // 7. Same-slot expired lease can also be reclaimed by a brand-new runId (not deadlocked on old runId)
        let s3a = reg
            .acquire_schedule_slot_at(
                &json!({
                    "scheduleSlotId": "2026-12-05T02:00Z",
                    "runId": "run-slot3-crashed",
                    "executionId": "exec-slot3-crashed",
                    "scheduledUtc": "2026-12-05T02:00:00Z",
                    "leaseTtlMs": 10_000
                }),
                2_000_000,
            )
            .unwrap();
        assert_eq!(s3a["admitted"], true);
        let s3b = reg
            .acquire_schedule_slot_at(
                &json!({
                    "scheduleSlotId": "2026-12-05T02:00Z",
                    "runId": "run-slot3-replacement",
                    "executionId": "exec-slot3-replacement",
                    "scheduledUtc": "2026-12-05T02:00:00Z",
                    "leaseTtlMs": 10_000
                }),
                2_020_000,
            )
            .unwrap();
        assert_eq!(s3b["admitted"], true);
        assert_eq!(s3b["reclaimedAbandonedSlot"], true);
        assert_eq!(s3b["reclaimedFromRunId"], "run-slot3-crashed");
        assert!(s3b["leaseEpoch"].as_i64().unwrap() > s3a["leaseEpoch"].as_i64().unwrap());
        let epoch3b = s3b["leaseEpoch"].as_i64().unwrap();
        reg.complete_schedule_slot_at(
            &json!({
                "scheduleSlotId": "2026-12-05T02:00Z",
                "runId": "run-slot3-replacement",
                "executionId": "exec-slot3-replacement",
                "leaseEpoch": epoch3b,
                "status": "COMPLETED",
                "summary": {}
            }),
            2_021_000,
        )
        .unwrap();

        // 8. Owning execution unexpired heartbeat preserves epoch; a SECOND execution arriving during an
        //    active scan with the EXACT SAME slot & runId MUST be rejected (cannot share lease or mutate);
        //    and expired same-runId reacquisition MUST issue a brand-new epoch so prior epoch stays fenced!
        let s4a = reg
            .acquire_schedule_slot_at(
                &json!({
                    "scheduleSlotId": "2026-12-06T02:00Z",
                    "runId": "run-same-id",
                    "executionId": "exec-4a",
                    "scheduledUtc": "2026-12-06T02:00:00Z",
                    "leaseTtlMs": 10_000
                }),
                3_000_000,
            )
            .unwrap();
        assert_eq!(s4a["admitted"], true);
        assert_eq!(s4a["ownerExecutionId"], "exec-4a");
        let epoch4a = s4a["leaseEpoch"].as_i64().unwrap();

        // Second execution arriving with SAME slot AND SAME runId while exec-4a holds the active lease -> REJECTED!
        let s4_active_dup = reg
            .acquire_schedule_slot_at(
                &json!({
                    "scheduleSlotId": "2026-12-06T02:00Z",
                    "runId": "run-same-id",
                    "executionId": "exec-4-duplicate",
                    "scheduledUtc": "2026-12-06T02:00:00Z",
                    "leaseTtlMs": 10_000
                }),
                3_002_000,
            )
            .unwrap();
        assert_eq!(s4_active_dup["admitted"], false);
        assert_eq!(s4_active_dup["duplicateScheduleEvent"], true);
        assert_eq!(s4_active_dup["reason"], "DUPLICATE_SCHEDULE_SLOT_RUNNING");
        assert_eq!(s4_active_dup["activeOwnerExecutionId"], "exec-4a");

        // Spoofed mutations from exec-4-duplicate even with active epoch4a MUST fail closed across all 4 mutations!
        let findings_before_dup = reg.list_findings().unwrap();
        let notifs_before_dup = reg.list_notifications().unwrap();
        let report_before_dup =
            fs::read(artifacts.output_root().join("supply-chain-report.json")).unwrap();
        for err in [
            reg.upsert_finding_at(
                &json!({
                    "scheduleSlotId": "2026-12-06T02:00Z",
                    "runId": "run-same-id",
                    "executionId": "exec-4-duplicate",
                    "leaseEpoch": epoch4a,
                    "findingId": "FND-BASE-1",
                    "cveId": "CVE-2026-9001",
                    "packageName": "wasmtime",
                    "impactClass": "NOT_AFFECTED",
                    "lifecycleState": "NOT_AFFECTED",
                    "evidence": {"writer": "active-dup-spoof"}
                }),
                3_003_000,
            )
            .unwrap_err(),
            reg.deliver_notification_at(
                &json!({
                    "scheduleSlotId": "2026-12-06T02:00Z",
                    "runId": "run-same-id",
                    "executionId": "exec-4-duplicate",
                    "leaseEpoch": epoch4a,
                    "findingId": "FND-BASE-1",
                    "affectedRelease": "release/wasm",
                    "severity": "CRITICAL",
                    "remediationState": "active_dup_spoof",
                    "notificationKind": "CRITICAL_ESCALATION"
                }),
                3_003_000,
            )
            .unwrap_err(),
            reg.publish_report_artifact_at(
                &artifacts,
                &json!({
                    "scheduleSlotId": "2026-12-06T02:00Z",
                    "runId": "run-same-id",
                    "executionId": "exec-4-duplicate",
                    "leaseEpoch": epoch4a,
                    "relPath": "supply-chain-report.json",
                    "data": {"writer": "active-dup-spoof"}
                }),
                3_003_000,
            )
            .unwrap_err(),
            reg.complete_schedule_slot_at(
                &json!({
                    "scheduleSlotId": "2026-12-06T02:00Z",
                    "runId": "run-same-id",
                    "executionId": "exec-4-duplicate",
                    "leaseEpoch": epoch4a,
                    "status": "COMPLETED",
                    "summary": {}
                }),
                3_003_000,
            )
            .unwrap_err(),
        ] {
            let msg = err.to_string();
            assert!(
                msg.contains("LEASE_FENCED_OUT") && msg.contains("unauthorized execution"),
                "{msg}"
            );
        }
        assert_eq!(reg.list_findings().unwrap(), findings_before_dup);
        assert_eq!(reg.list_notifications().unwrap(), notifs_before_dup);
        assert_eq!(
            fs::read(artifacts.output_root().join("supply-chain-report.json")).unwrap(),
            report_before_dup
        );

        // Unexpired heartbeat from the EXACT owning execution (exec-4a) preserves epoch4a and extends expiry to 3_015_000
        let s4_hb = reg
            .acquire_schedule_slot_at(
                &json!({
                    "scheduleSlotId": "2026-12-06T02:00Z",
                    "runId": "run-same-id",
                    "executionId": "exec-4a",
                    "scheduledUtc": "2026-12-06T02:00:00Z",
                    "leaseTtlMs": 10_000
                }),
                3_005_000,
            )
            .unwrap();
        assert_eq!(s4_hb["admitted"], true);
        assert_eq!(s4_hb["heartbeatRenewed"], true);
        assert_eq!(s4_hb["reclaimedAbandonedSlot"], false);
        assert_eq!(s4_hb["ownerExecutionId"], "exec-4a");
        assert_eq!(s4_hb["leaseEpoch"].as_i64().unwrap(), epoch4a);
        assert_eq!(s4_hb["leaseExpiresAtMs"].as_i64().unwrap(), 3_015_000);

        // After expiry (t = 3_020_000 >= 3_015_000), reacquiring with the EXACT SAME runId & executionId MUST issue a new epoch!
        let s4_reacq = reg
            .acquire_schedule_slot_at(
                &json!({
                    "scheduleSlotId": "2026-12-06T02:00Z",
                    "runId": "run-same-id",
                    "executionId": "exec-4a",
                    "scheduledUtc": "2026-12-06T02:00:00Z",
                    "leaseTtlMs": 10_000
                }),
                3_020_000,
            )
            .unwrap();
        assert_eq!(s4_reacq["admitted"], true);
        assert_eq!(s4_reacq["reclaimedAbandonedSlot"], true);
        assert_eq!(s4_reacq["reclaimedFromRunId"], "run-same-id");
        let epoch4b = s4_reacq["leaseEpoch"].as_i64().unwrap();
        assert!(epoch4b > epoch4a, "expired same-runId reacquire must advance epoch");

        let findings_before_old_ep = reg.list_findings().unwrap();
        let notifs_before_old_ep = reg.list_notifications().unwrap();
        let report_before_old_ep =
            fs::read(artifacts.output_root().join("supply-chain-report.json")).unwrap();

        // Stale worker holding (slot4, run-same-id, exec-4a, epoch4a) stays fenced out across all 4 mutations!
        for err in [
            reg.upsert_finding_at(
                &json!({
                    "scheduleSlotId": "2026-12-06T02:00Z",
                    "runId": "run-same-id",
                    "executionId": "exec-4a",
                    "leaseEpoch": epoch4a,
                    "findingId": "FND-BASE-1",
                    "cveId": "CVE-2026-9001",
                    "packageName": "wasmtime",
                    "impactClass": "NOT_AFFECTED",
                    "lifecycleState": "NOT_AFFECTED",
                    "evidence": {"writer": "stale-old-epoch"}
                }),
                3_021_000,
            )
            .unwrap_err(),
            reg.deliver_notification_at(
                &json!({
                    "scheduleSlotId": "2026-12-06T02:00Z",
                    "runId": "run-same-id",
                    "executionId": "exec-4a",
                    "leaseEpoch": epoch4a,
                    "findingId": "FND-BASE-1",
                    "affectedRelease": "release/wasm",
                    "severity": "CRITICAL",
                    "remediationState": "stale_old_epoch",
                    "notificationKind": "CRITICAL_ESCALATION"
                }),
                3_021_000,
            )
            .unwrap_err(),
            reg.publish_report_artifact_at(
                &artifacts,
                &json!({
                    "scheduleSlotId": "2026-12-06T02:00Z",
                    "runId": "run-same-id",
                    "executionId": "exec-4a",
                    "leaseEpoch": epoch4a,
                    "relPath": "supply-chain-report.json",
                    "data": {"writer": "stale-old-epoch"}
                }),
                3_021_000,
            )
            .unwrap_err(),
            reg.complete_schedule_slot_at(
                &json!({
                    "scheduleSlotId": "2026-12-06T02:00Z",
                    "runId": "run-same-id",
                    "executionId": "exec-4a",
                    "leaseEpoch": epoch4a,
                    "status": "COMPLETED",
                    "summary": {}
                }),
                3_021_000,
            )
            .unwrap_err(),
        ] {
            assert!(err.to_string().contains("LEASE_FENCED_OUT"), "{err}");
        }
        assert_eq!(reg.list_findings().unwrap(), findings_before_old_ep);
        assert_eq!(reg.list_notifications().unwrap(), notifs_before_old_ep);
        assert_eq!(
            fs::read(artifacts.output_root().join("supply-chain-report.json")).unwrap(),
            report_before_old_ep
        );

        // New epoch4b owner completes cleanly
        reg.complete_schedule_slot_at(
            &json!({
                "scheduleSlotId": "2026-12-06T02:00Z",
                "runId": "run-same-id",
                "executionId": "exec-4a",
                "leaseEpoch": epoch4b,
                "status": "COMPLETED",
                "summary": {"reacquiredSameRunId": true}
            }),
            3_022_000,
        )
        .unwrap();

        // Verify persisted statuses
        let runs = reg.list_schedule_runs().unwrap();
        let slot1 = runs.iter().find(|r| r["scheduleSlotId"] == "2026-12-03T02:00Z").unwrap();
        let slot2 = runs.iter().find(|r| r["scheduleSlotId"] == "2026-12-04T02:00Z").unwrap();
        let slot4 = runs.iter().find(|r| r["scheduleSlotId"] == "2026-12-06T02:00Z").unwrap();
        assert_eq!(slot1["status"], "ABANDONED_RECLAIMED");
        assert_eq!(slot2["status"], "COMPLETED");
        assert_eq!(slot4["status"], "COMPLETED");
        assert_eq!(slot4["leaseEpoch"], epoch4b);
        assert_eq!(slot4["ownerExecutionId"], "exec-4a");
    }
}
