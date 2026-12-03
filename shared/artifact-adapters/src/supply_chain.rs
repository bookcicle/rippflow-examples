//! Durable SQLite Findings Registry, Non-Overlapping Nightly Schedule Lease Manager,
//! Event-Driven Notification Deduplicator, Read-Only Repo Inspector, and Explicit
//! Remediation Authorization Gate for RF-EXAMPLES-07 (`ai/software-supply-chain-security`).

use anyhow::{bail, ensure, Context, Result};
use failure_injection::{FaultAction, FaultBoundary, FaultInjector};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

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
                scheduled_utc TEXT NOT NULL,
                status TEXT NOT NULL,
                missed_previous_slots INTEGER NOT NULL DEFAULT 0,
                summary_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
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
        Ok(Self {
            db_path,
            read_only_root,
            lock: Arc::new(Mutex::new(())),
            faults,
        })
    }

    /// Non-overlapping nightly schedule lease + duplicate schedule event deduplication + missed-run detection.
    pub fn acquire_schedule_slot(&self, req: &Value) -> Result<Value> {
        let slot_id = req["scheduleSlotId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("scheduleSlotId required")?;
        let run_id = req["runId"].as_str().unwrap_or("manual-run");
        let scheduled_utc = req["scheduledUtc"].as_str().unwrap_or("2026-12-03T02:00:00Z");
        let missed_slots = req["missedPreviousSlots"].as_i64().unwrap_or(0);

        let _g = self.lock.lock().expect("sc lock");
        let mut conn = Connection::open(&self.db_path)?;
        let tx = conn.transaction()?;

        // Check for active overlapping scan run on another slot
        let active_other: Option<(String, String)> = tx
            .query_row(
                "SELECT schedule_slot_id, run_id FROM sc_scan_runs WHERE status = 'RUNNING' AND schedule_slot_id != ?1 LIMIT 1",
                params![slot_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        if let Some((other_slot, other_run)) = active_other {
            tx.commit()?;
            return Ok(json!({
                "admitted": false,
                "reason": "OVERLAPPING_SCAN_IN_PROGRESS",
                "activeScheduleSlotId": other_slot,
                "activeRunId": other_run
            }));
        }

        // Check duplicate scheduled execution for the same schedule slot
        let existing: Option<(String, String)> = tx
            .query_row(
                "SELECT run_id, status FROM sc_scan_runs WHERE schedule_slot_id = ?1",
                params![slot_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        if let Some((prev_run, prev_status)) = existing {
            if prev_status == "COMPLETED" || prev_status == "NO_NOTIFICATION_REQUIRED" {
                tx.commit()?;
                return Ok(json!({
                    "admitted": false,
                    "duplicateScheduleEvent": true,
                    "reason": "DUPLICATE_SCHEDULE_SLOT_ALREADY_COMPLETED",
                    "previousRunId": prev_run,
                    "previousStatus": prev_status
                }));
            }
            if prev_status == "RUNNING" && prev_run != run_id {
                tx.commit()?;
                return Ok(json!({
                    "admitted": false,
                    "duplicateScheduleEvent": true,
                    "reason": "DUPLICATE_SCHEDULE_SLOT_RUNNING",
                    "previousRunId": prev_run
                }));
            }
            // Allow same-slot resume / retry if previously FAILED or same run_id
            tx.execute(
                "UPDATE sc_scan_runs SET run_id = ?1, status = 'RUNNING', updated_at = ?2 WHERE schedule_slot_id = ?3",
                params![run_id, scheduled_utc, slot_id],
            )?;
            tx.commit()?;
            return Ok(json!({
                "admitted": true,
                "resumedSlot": true,
                "scheduleSlotId": slot_id,
                "runId": run_id,
                "missedRunDetected": missed_slots > 0,
                "missedPreviousSlots": missed_slots
            }));
        }

        tx.execute(
            "INSERT INTO sc_scan_runs (schedule_slot_id, run_id, scheduled_utc, status, missed_previous_slots, summary_json, updated_at)
             VALUES (?1, ?2, ?3, 'RUNNING', ?4, '{}', ?5)",
            params![slot_id, run_id, scheduled_utc, missed_slots, scheduled_utc],
        )?;
        tx.commit()?;
        Ok(json!({
            "admitted": true,
            "duplicateScheduleEvent": false,
            "scheduleSlotId": slot_id,
            "runId": run_id,
            "missedRunDetected": missed_slots > 0,
            "missedPreviousSlots": missed_slots
        }))
    }

    pub fn complete_schedule_slot(&self, req: &Value) -> Result<Value> {
        let slot_id = req["scheduleSlotId"].as_str().unwrap_or("default-slot");
        let status = req["status"].as_str().unwrap_or("COMPLETED");
        let summary = &req["summary"];
        let now = req["updatedAt"].as_str().unwrap_or("2026-12-03T02:05:00Z");
        let _g = self.lock.lock().expect("sc lock");
        let conn = Connection::open(&self.db_path)?;
        conn.execute(
            "UPDATE sc_scan_runs SET status = ?1, summary_json = ?2, updated_at = ?3 WHERE schedule_slot_id = ?4",
            params![status, summary.to_string(), now, slot_id],
        )?;
        Ok(json!({"ok": true, "scheduleSlotId": slot_id, "status": status}))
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

        let _g = self.lock.lock().expect("sc lock");
        let mut conn = Connection::open(&self.db_path)?;
        let tx = conn.transaction()?;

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
    /// NEVER sends real external emails.
    pub fn deliver_notification(&self, req: &Value) -> Result<Value> {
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

        // Check durable deduplication BEFORE attempting delivery so retries/duplicates never spam
        {
            let _g = self.lock.lock().expect("sc lock");
            let conn = Connection::open(&self.db_path)?;
            let exists: Option<i64> = conn
                .query_row(
                    "SELECT delivery_count FROM sc_notifications WHERE dedup_key = ?1",
                    params![dedup_key],
                    |r| r.get(0),
                )
                .ok();
            if let Some(cnt) = exists {
                return Ok(json!({
                    "ok": true,
                    "delivered": false,
                    "deduplicatedSuppressed": true,
                    "dedupKey": dedup_key,
                    "priorDeliveryCount": cnt,
                    "mode": "local_mock_delivery"
                }));
            }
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

        let _g = self.lock.lock().expect("sc lock");
        let conn = Connection::open(&self.db_path)?;
        conn.execute(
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

        // Schedule lock + duplicate rejection
        let s1 = reg
            .acquire_schedule_slot(&json!({"scheduleSlotId": "2026-12-03T02:00Z", "runId": "r1"}))
            .unwrap();
        assert_eq!(s1["admitted"], true);
        let s_overlap = reg
            .acquire_schedule_slot(&json!({"scheduleSlotId": "2026-12-03T03:00Z", "runId": "r2"}))
            .unwrap();
        assert_eq!(s_overlap["admitted"], false);
        assert_eq!(s_overlap["reason"], "OVERLAPPING_SCAN_IN_PROGRESS");

        reg.complete_schedule_slot(&json!({"scheduleSlotId": "2026-12-03T02:00Z", "status": "COMPLETED", "summary": {}}))
            .unwrap();
        let s_dup = reg
            .acquire_schedule_slot(&json!({"scheduleSlotId": "2026-12-03T02:00Z", "runId": "r3"}))
            .unwrap();
        assert_eq!(s_dup["admitted"], false);
        assert_eq!(s_dup["duplicateScheduleEvent"], true);

        // ACCEPTED_RISK rejected without humanApprover
        assert!(reg
            .upsert_finding(&json!({
                "findingId": "FND-1",
                "cveId": "CVE-2026-1",
                "packageName": "wasmtime",
                "impactClass": "PRODUCTION_HOST_IMPACT",
                "lifecycleState": "ACCEPTED_RISK"
            }))
            .is_err());

        // Notification deduplication
        let n1 = reg
            .deliver_notification(&json!({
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
                "findingId": "FND-1",
                "affectedRelease": "release/wasm",
                "severity": "CRITICAL",
                "remediationState": "patch_available",
                "notificationKind": "CRITICAL_ESCALATION"
            }))
            .unwrap();
        assert_eq!(n2["delivered"], false);
        assert_eq!(n2["deduplicatedSuppressed"], true);

        // Unauthorized remediation rejected fail-closed
        assert!(reg
            .check_remediation_authorization(&json!({"findingId": "FND-1", "action": "prepare_patch"}))
            .is_err());
    }
}
