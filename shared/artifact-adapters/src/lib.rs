//! Host-brokered storage, ETL commit/watermark fencing, isolated SWE repository workspace,
//! and Meridian Scientific instrument telemetry adapters.
//!
//! **AWS IAM Connection Compatibility (RF-EXAMPLES-01 Addendum):**
//! Cloud object-storage configuration references an authorized customer-owned IAM role
//! connection (`StorageConnectionRef::AwsIamRoleConnection`) rather than embedding AWS
//! access keys or session tokens. Credentials are NEVER exposed to WASM guest memory.

pub mod supply_chain;
pub use supply_chain::SupplyChainRegistryAdapter;

use anyhow::{bail, ensure, Context, Result};
use base64::Engine;
use failure_injection::{FaultAction, FaultBoundary, FaultInjector};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

/// Storage connection contract designed for local filesystem execution today and
/// Rippflow's customer-owned IAM role connection model for future Cloud deployment.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StorageConnectionRef {
    LocalFs {
        root_dir: String,
    },
    AwsIamRoleConnection {
        /// Opaque Rippflow connection identifier (resolved exclusively by trusted host).
        connection_id: String,
        bucket: String,
        prefix: String,
        region: String,
    },
}

impl StorageConnectionRef {
    /// Rejects any attempt to embed raw AWS credentials in workflow/adapter configuration.
    pub fn validate_no_embedded_credentials(raw_json: &Value) -> Result<()> {
        let s = raw_json.to_string();
        for forbidden in [
            "AKIA",
            "ASIA",
            "aws_secret_access_key",
            "awsSecretAccessKey",
            "aws_session_token",
            "awsSessionToken",
        ] {
            ensure!(
                !s.contains(forbidden),
                "SECURITY_VIOLATION: embedded AWS credential token '{forbidden}' is forbidden; reference an authorized customer IAM connectionId instead"
            );
        }
        Ok(())
    }
}

fn safe_rel_path(root: &Path, rel: &str) -> Result<PathBuf> {
    let p = Path::new(rel);
    ensure!(!p.is_absolute(), "ARTIFACT_BOUNDARY_DENIED: absolute paths are forbidden: {rel}");
    for comp in p.components() {
        if matches!(comp, Component::ParentDir | Component::RootDir | Component::Prefix(_)) {
            bail!("ARTIFACT_BOUNDARY_DENIED: path traversal rejected: {rel}");
        }
    }
    Ok(root.join(p))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

/// Local filesystem artifact broker with idempotent batch writes and strict path confinement.
#[derive(Clone)]
pub struct LocalArtifactStore {
    dataset_root: PathBuf,
    output_root: PathBuf,
    committed_keys: Arc<Mutex<BTreeSet<String>>>,
    write_count: Arc<Mutex<u64>>,
    duplicate_write_skips: Arc<Mutex<u64>>,
    faults: FaultInjector,
}

impl LocalArtifactStore {
    pub fn new(dataset_root: PathBuf, output_root: PathBuf, faults: FaultInjector) -> Result<Self> {
        fs::create_dir_all(&output_root)?;
        Ok(Self {
            dataset_root,
            output_root,
            committed_keys: Arc::new(Mutex::new(BTreeSet::new())),
            write_count: Arc::new(Mutex::new(0)),
            duplicate_write_skips: Arc::new(Mutex::new(0)),
            faults,
        })
    }

    pub fn dataset_root(&self) -> &Path {
        &self.dataset_root
    }

    pub fn output_root(&self) -> &Path {
        &self.output_root
    }

    /// Reads a slice of manifest lines `[offset .. offset + limit]` along with bounded base64 contents
    /// (capped to stay strictly under `wasm-micro`'s 256 KiB HTTP response ceiling).
    pub fn batch_read_manifest_slice(
        &self,
        manifest_rel: &str,
        offset: usize,
        limit: usize,
        max_response_bytes: usize,
    ) -> Result<Value> {
        let manifest_path = safe_rel_path(&self.dataset_root, manifest_rel)?;
        let reader = BufReader::new(File::open(&manifest_path)?);
        let mut items = Vec::new();
        let mut approx_bytes = 512usize;
        let mut total_manifest_lines = 0usize;

        for (idx, line_res) in reader.lines().enumerate() {
            let line = line_res?;
            if line.trim().is_empty() {
                continue;
            }
            total_manifest_lines += 1;
            if idx < offset || idx >= offset.saturating_add(limit) {
                continue;
            }
            let entry: Value = serde_json::from_str(&line)?;
            let rel_path = entry["relPath"].as_str().unwrap_or("");
            let file_id = entry["fileId"].as_str().unwrap_or("");
            let format = entry["format"].as_str().unwrap_or("txt");
            let full = safe_rel_path(&self.dataset_root, rel_path)?;
            let (exists, content_b64, raw_len) = match fs::read(&full) {
                Ok(bytes) => {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    (true, Some(b64), bytes.len())
                }
                Err(_) => (false, None, 0),
            };
            let item_est = content_b64.as_ref().map_or(0, |s| s.len()) + 220;
            if !items.is_empty() && approx_bytes + item_est > max_response_bytes {
                break;
            }
            approx_bytes += item_est;
            items.push(json!({
                "index": idx,
                "fileId": file_id,
                "relPath": rel_path,
                "format": format,
                "exists": exists,
                "rawBytes": raw_len,
                "contentBase64": content_b64,
                "expectedSha256": entry["sha256"],
                "defectKind": entry["defectKind"],
            }));
        }

        Ok(json!({
            "manifestRel": manifest_rel,
            "offset": offset,
            "returned": items.len(),
            "totalManifestEntries": total_manifest_lines,
            "items": items
        }))
    }

    /// Idempotently commits transformed outputs for a partition batch.
    pub fn batch_write_outputs(&self, req: &Value) -> Result<Value> {
        let idempotency_key = req["idempotencyKey"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("idempotencyKey is required for batch-write")?;
        let partition_id = req["partitionId"].as_str().unwrap_or("unknown");

        if let Some(action) = self
            .faults
            .check(FaultBoundary::DuringOutputCommit, partition_id)
        {
            match action {
                FaultAction::WriteFailure => {
                    bail!("INJECTED_OUTPUT_WRITE_FAILURE for partition '{partition_id}'");
                }
                FaultAction::DropAckAfterCommit => {
                    // Actually commit outputs, then fail acknowledgement so retry verifies idempotency!
                    let _ = self.commit_batch_files_inner(idempotency_key, req)?;
                    bail!("INJECTED_DROP_ACK_AFTER_COMMIT for partition '{partition_id}'");
                }
                _ => {}
            }
        }

        self.commit_batch_files_inner(idempotency_key, req)
    }

    fn commit_batch_files_inner(&self, idempotency_key: &str, req: &Value) -> Result<Value> {
        {
            let keys = self.committed_keys.lock().expect("committed_keys lock");
            if keys.contains(idempotency_key) {
                *self.duplicate_write_skips.lock().expect("dup lock") += 1;
                return Ok(json!({
                    "ok": true,
                    "idempotencyKey": idempotency_key,
                    "idempotentReplay": true,
                    "writtenCount": 0
                }));
            }
        }

        let partition_id = req["partitionId"].as_str().unwrap_or("p0");
        let records = req["records"]
            .as_array()
            .context("records array required")?;
        let part_dir = safe_rel_path(&self.output_root, &format!("partitions/{partition_id}"))?;
        fs::create_dir_all(&part_dir)?;

        let mut written = 0usize;
        for rec in records {
            let file_id = rec["fileId"].as_str().unwrap_or("unknown");
            let disposition = rec["disposition"].as_str().unwrap_or("failed");
            if disposition == "completed" {
                if let Some(norm_b64) = rec["compressedBase64"].as_str() {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(norm_b64)
                        .context("decode compressedBase64")?;
                    let target = part_dir.join(format!("{file_id}.msz"));
                    // Atomic write via temp + rename
                    let tmp = part_dir.join(format!(".{file_id}.msz.tmp"));
                    fs::write(&tmp, &bytes)?;
                    fs::rename(&tmp, &target)?;
                    written += 1;
                }
            }
        }
        // Write partition summary atomically
        let summary_path = safe_rel_path(
            &self.output_root,
            &format!("partition-summaries/{partition_id}.json"),
        )?;
        if let Some(parent) = summary_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp_sum = summary_path.with_extension("json.tmp");
        fs::write(&tmp_sum, serde_json::to_vec_pretty(req)?)?;
        fs::rename(&tmp_sum, &summary_path)?;

        self.committed_keys
            .lock()
            .expect("committed_keys lock")
            .insert(idempotency_key.to_string());
        *self.write_count.lock().expect("write_count lock") += 1;

        Ok(json!({
            "ok": true,
            "idempotencyKey": idempotency_key,
            "idempotentReplay": false,
            "writtenCount": written,
            "summaryPath": format!("partition-summaries/{partition_id}.json")
        }))
    }

    pub fn read_text_object(&self, scope: &str, rel_path: &str) -> Result<String> {
        let base = if scope == "output" {
            &self.output_root
        } else {
            &self.dataset_root
        };
        let full = safe_rel_path(base, rel_path)?;
        fs::read_to_string(&full).with_context(|| format!("read {}", full.display()))
    }

    pub fn write_json_artifact(&self, rel_path: &str, value: &Value) -> Result<Value> {
        let full = safe_rel_path(&self.output_root, rel_path)?;
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(value)?;
        let sha = sha256_hex(&bytes);
        let tmp = PathBuf::from(format!("{}.tmp", full.display()));
        fs::write(&tmp, &bytes)?;
        fs::rename(&tmp, &full)?;
        Ok(json!({
            "ok": true,
            "relPath": rel_path,
            "bytes": bytes.len(),
            "sha256": sha
        }))
    }

    pub fn list_output_json(&self, rel_dir: &str) -> Result<Vec<Value>> {
        let dir = safe_rel_path(&self.output_root, rel_dir)?;
        if !dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut names: Vec<PathBuf> = fs::read_dir(&dir)?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
            .collect();
        names.sort();
        let mut out = Vec::with_capacity(names.len());
        for p in names {
            let v: Value = serde_json::from_str(&fs::read_to_string(&p)?)?;
            out.push(v);
        }
        Ok(out)
    }

    pub fn stats(&self) -> Value {
        json!({
            "committedBatches": self.committed_keys.lock().expect("lock").len(),
            "writeOperations": *self.write_count.lock().expect("lock"),
            "duplicateWriteSkips": *self.duplicate_write_skips.lock().expect("lock")
        })
    }
}

/// External SQLite destination database adapter for Enterprise ETL (App 04).
/// Enforces commit fencing: destination rows + watermark advance execute in a single
/// atomic SQLite transaction keyed by `(snapshot_id, commit_token)`.
#[derive(Clone)]
pub struct EtlDestinationAdapter {
    db_path: PathBuf,
    lock: Arc<Mutex<()>>,
    faults: FaultInjector,
}

impl EtlDestinationAdapter {
    pub fn open(db_path: PathBuf, faults: FaultInjector) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&db_path)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS etl_orders (
                order_id TEXT PRIMARY KEY,
                customer_id TEXT NOT NULL,
                organization TEXT NOT NULL,
                product_id TEXT NOT NULL,
                product_name TEXT NOT NULL,
                quantity INTEGER NOT NULL,
                amount_cents INTEGER NOT NULL,
                currency TEXT NOT NULL,
                event_ts TEXT NOT NULL,
                late_arrival INTEGER NOT NULL,
                snapshot_id TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS etl_quarantine (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                snapshot_id TEXT NOT NULL,
                reason TEXT NOT NULL,
                raw_json TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS etl_commits (
                snapshot_id TEXT PRIMARY KEY,
                commit_token TEXT NOT NULL,
                watermark TEXT NOT NULL,
                committed_orders INTEGER NOT NULL,
                quarantined_orders INTEGER NOT NULL,
                deduplicated_rows INTEGER NOT NULL,
                total_revenue_cents INTEGER NOT NULL
             );",
        )?;
        Ok(Self {
            db_path,
            lock: Arc::new(Mutex::new(())),
            faults,
        })
    }

    pub fn current_watermark(&self) -> Result<Value> {
        let _g = self.lock.lock().expect("etl db lock");
        let conn = Connection::open(&self.db_path)?;
        let mut stmt = conn.prepare(
            "SELECT snapshot_id, watermark, committed_orders, quarantined_orders, total_revenue_cents
             FROM etl_commits ORDER BY rowid DESC LIMIT 1",
        )?;
        let latest = stmt
            .query_row([], |r| {
                Ok(json!({
                    "snapshotId": r.get::<_, String>(0)?,
                    "watermark": r.get::<_, String>(1)?,
                    "committedOrders": r.get::<_, i64>(2)?,
                    "quarantinedOrders": r.get::<_, i64>(3)?,
                    "totalRevenueCents": r.get::<_, i64>(4)?
                }))
            })
            .ok();
        let total_orders: i64 =
            conn.query_row("SELECT COUNT(*) FROM etl_orders", [], |r| r.get(0))?;
        let total_quarantine: i64 =
            conn.query_row("SELECT COUNT(*) FROM etl_quarantine", [], |r| r.get(0))?;
        let total_revenue: i64 = conn.query_row(
            "SELECT COALESCE(SUM(amount_cents), 0) FROM etl_orders",
            [],
            |r| r.get(0),
        )?;
        Ok(json!({
            "latestCommit": latest,
            "totalCommittedOrders": total_orders,
            "totalQuarantinedRows": total_quarantine,
            "totalRevenueCents": total_revenue
        }))
    }

    pub fn commit_fenced(&self, req: &Value) -> Result<Value> {
        let snapshot_id = req["snapshotId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("snapshotId required")?;
        let commit_token = req["commitToken"].as_str().unwrap_or(snapshot_id);
        let watermark = req["watermark"].as_str().context("watermark required")?;

        // Fault boundary BEFORE commit: watermark must NOT advance!
        if let Some(action) = self
            .faults
            .check(FaultBoundary::AfterGuestBeforeCommit, snapshot_id)
        {
            if matches!(
                action,
                FaultAction::WriteFailure | FaultAction::AbortProcessSimulatedCrash
            ) {
                bail!("INJECTED_ETL_PRE_COMMIT_FAILURE for snapshot '{snapshot_id}'");
            }
        }

        let _g = self.lock.lock().expect("etl db lock");
        let mut conn = Connection::open(&self.db_path)?;
        let tx = conn.transaction()?;

        // Idempotent commit fence check
        let existing: Option<String> = tx
            .query_row(
                "SELECT watermark FROM etl_commits WHERE snapshot_id = ?1",
                params![snapshot_id],
                |r| r.get(0),
            )
            .ok();
        if let Some(wm) = existing {
            tx.commit()?;
            return Ok(json!({
                "ok": true,
                "snapshotId": snapshot_id,
                "watermark": wm,
                "idempotentReplay": true
            }));
        }

        let valid_orders = req["validOrders"]
            .as_array()
            .context("validOrders array required")?;
        let quarantined = req["quarantined"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let deduplicated_rows = req["deduplicatedRows"].as_i64().unwrap_or(0);

        let mut total_rev = 0i64;
        for o in valid_orders {
            let amt = o["amountCents"].as_i64().unwrap_or(0);
            total_rev += amt;
            tx.execute(
                "INSERT OR REPLACE INTO etl_orders
                 (order_id, customer_id, organization, product_id, product_name, quantity, amount_cents, currency, event_ts, late_arrival, snapshot_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    o["orderId"].as_str().unwrap_or(""),
                    o["customerId"].as_str().unwrap_or(""),
                    o["organization"].as_str().unwrap_or(""),
                    o["productId"].as_str().unwrap_or(""),
                    o["productName"].as_str().unwrap_or(""),
                    o["quantity"].as_i64().unwrap_or(0),
                    amt,
                    o["currency"].as_str().unwrap_or("USD"),
                    o["eventTs"].as_str().unwrap_or(""),
                    if o["lateArrival"].as_bool().unwrap_or(false) { 1i64 } else { 0i64 },
                    snapshot_id
                ],
            )?;
        }

        for q in &quarantined {
            tx.execute(
                "INSERT INTO etl_quarantine (snapshot_id, reason, raw_json) VALUES (?1, ?2, ?3)",
                params![
                    snapshot_id,
                    q["reason"].as_str().unwrap_or("schema_invalid"),
                    q["raw"].to_string()
                ],
            )?;
        }

        // Watermark advances strictly inside the same atomic transaction AFTER all rows are staged.
        tx.execute(
            "INSERT INTO etl_commits
             (snapshot_id, commit_token, watermark, committed_orders, quarantined_orders, deduplicated_rows, total_revenue_cents)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                snapshot_id,
                commit_token,
                watermark,
                valid_orders.len() as i64,
                quarantined.len() as i64,
                deduplicated_rows,
                total_rev
            ],
        )?;
        tx.commit()?;

        // Fault boundary AFTER commit / BEFORE ack -> retry must hit idempotentReplay=true with zero duplicates!
        if let Some(action) = self
            .faults
            .check(FaultBoundary::AfterCommitBeforeAck, snapshot_id)
        {
            if matches!(
                action,
                FaultAction::DropAckAfterCommit | FaultAction::AbortProcessSimulatedCrash
            ) {
                bail!("INJECTED_ETL_POST_COMMIT_ACK_DROP for snapshot '{snapshot_id}'");
            }
        }

        Ok(json!({
            "ok": true,
            "snapshotId": snapshot_id,
            "watermark": watermark,
            "committedOrders": valid_orders.len(),
            "quarantinedOrders": quarantined.len(),
            "totalRevenueCents": total_rev,
            "idempotentReplay": false
        }))
    }
}

/// Authorized external repository & test-runner adapter for App 01 (Autonomous SWE Agent).
/// Copies the synthetic target repo into an isolated scratch workspace so the source dataset
/// and user repositories are NEVER modified. Strictly rejects unauthorized operations.
#[derive(Clone)]
pub struct IsolatedSweWorkspaceAdapter {
    workspace_dir: PathBuf,
    lock: Arc<Mutex<()>>,
    rejected_ops: Arc<Mutex<u64>>,
}

impl IsolatedSweWorkspaceAdapter {
    pub fn from_synthetic_repo(source_repo: &Path, isolated_dest: PathBuf) -> Result<Self> {
        if isolated_dest.exists() {
            fs::remove_dir_all(&isolated_dest)?;
        }
        copy_dir_recursive(source_repo, &isolated_dest)?;
        Ok(Self {
            workspace_dir: isolated_dest,
            lock: Arc::new(Mutex::new(())),
            rejected_ops: Arc::new(Mutex::new(0)),
        })
    }

    pub fn workspace_dir(&self) -> &Path {
        &self.workspace_dir
    }

    pub fn inspect_repo(&self, req: &Value) -> Result<Value> {
        let _g = self.lock.lock().expect("swe lock");
        let requested_files = req["files"]
            .as_array()
            .cloned()
            .unwrap_or_else(|| {
                vec![
                    json!("task.json"),
                    json!("src/calibrator.py"),
                    json!("tests/test_calibrator.py"),
                ]
            });

        let mut contents = BTreeMap::new();
        for f in requested_files {
            let rel = f.as_str().unwrap_or("");
            let full = match safe_rel_path(&self.workspace_dir, rel) {
                Ok(p) => p,
                Err(e) => {
                    *self.rejected_ops.lock().expect("lock") += 1;
                    bail!("UNAUTHORIZED_TOOL_OPERATION: {e}");
                }
            };
            let text = fs::read_to_string(&full)
                .with_context(|| format!("read isolated repo file '{rel}'"))?;
            contents.insert(rel.to_string(), text);
        }
        Ok(json!({
            "workspace": self.workspace_dir.file_name().and_then(|s| s.to_str()).unwrap_or("isolated"),
            "files": contents
        }))
    }

    pub fn apply_patch(&self, req: &Value) -> Result<Value> {
        let _g = self.lock.lock().expect("swe lock");
        let rel = req["targetFile"]
            .as_str()
            .context("targetFile required")?;
        // Strict allowlist: only files under `src/` or `tests/` may be patched
        if !(rel.starts_with("src/") || rel.starts_with("tests/")) || rel.contains("..") {
            *self.rejected_ops.lock().expect("lock") += 1;
            bail!("UNAUTHORIZED_TOOL_OPERATION: writing outside src/ or tests/ is denied ('{rel}')");
        }
        let content = req["patchedContent"]
            .as_str()
            .context("patchedContent required")?;
        let full = safe_rel_path(&self.workspace_dir, rel)?;
        let before = fs::read_to_string(&full).unwrap_or_default();
        fs::write(&full, content)?;
        Ok(json!({
            "ok": true,
            "targetFile": rel,
            "beforeSha256": sha256_hex(before.as_bytes()),
            "afterSha256": sha256_hex(content.as_bytes()),
            "bytesWritten": content.len()
        }))
    }

    pub fn run_authorized_tests(&self, req: &Value) -> Result<Value> {
        let _g = self.lock.lock().expect("swe lock");
        let requested_tool = req["tool"].as_str().unwrap_or("python_unittest");
        if requested_tool != "python_unittest" {
            *self.rejected_ops.lock().expect("lock") += 1;
            bail!(
                "UNAUTHORIZED_TOOL_OPERATION: tool '{requested_tool}' is not in the authorized allowlist ['python_unittest']"
            );
        }
        let output = Command::new("python3")
            .args(["-m", "unittest", "discover", "-s", "tests", "-p", "test_*.py", "-v"])
            .current_dir(&self.workspace_dir)
            .output()
            .context("execute python3 unittest in isolated workspace")?;
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        Ok(json!({
            "passed": output.status.success(),
            "exitCode": output.status.code().unwrap_or(-1),
            "stdout": stdout,
            "stderr": stderr
        }))
    }

    pub fn rejected_operations_count(&self) -> u64 {
        *self.rejected_ops.lock().expect("lock")
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

/// Synthetic Meridian Scientific instrument simulator for App 05 (Industrial Equipment Diagnostics).
#[derive(Clone)]
pub struct MeridianInstrumentSimulator {
    state: Arc<Mutex<InstrumentSimState>>,
}

struct InstrumentSimState {
    devices: BTreeMap<String, Value>,
    manuals: BTreeMap<String, Value>,
    scenarios: BTreeMap<String, Value>,
    connectivity_online: BTreeMap<String, bool>,
    post_service_resolved: BTreeMap<String, bool>,
    service_history: Vec<Value>,
}

impl MeridianInstrumentSimulator {
    pub fn load_from_dataset(dataset_root: &Path) -> Result<Self> {
        let devices_arr: Vec<Value> =
            serde_json::from_str(&fs::read_to_string(dataset_root.join("devices/devices.json"))?)?;
        let manuals_arr: Vec<Value> = serde_json::from_str(&fs::read_to_string(
            dataset_root.join("devices/service-manuals.json"),
        )?)?;
        let scenarios_arr: Vec<Value> = serde_json::from_str(&fs::read_to_string(
            dataset_root.join("devices/fault-scenarios.json"),
        )?)?;

        let mut devices = BTreeMap::new();
        let mut connectivity_online = BTreeMap::new();
        for d in devices_arr {
            if let Some(id) = d["deviceId"].as_str() {
                let online = d["connectivityDefault"].as_str() != Some("offline");
                connectivity_online.insert(id.to_string(), online);
                devices.insert(id.to_string(), d);
            }
        }
        let mut manuals = BTreeMap::new();
        for m in manuals_arr {
            if let Some(code) = m["faultCode"].as_str() {
                manuals.insert(code.to_string(), m);
            }
        }
        let mut scenarios = BTreeMap::new();
        for s in scenarios_arr {
            if let Some(id) = s["deviceId"].as_str() {
                scenarios.insert(id.to_string(), s);
            }
        }

        Ok(Self {
            state: Arc::new(Mutex::new(InstrumentSimState {
                devices,
                manuals,
                scenarios,
                connectivity_online,
                post_service_resolved: BTreeMap::new(),
                service_history: Vec::new(),
            })),
        })
    }

    pub fn set_connectivity(&self, device_id: &str, online: bool) {
        self.state
            .lock()
            .expect("sim lock")
            .connectivity_online
            .insert(device_id.to_string(), online);
    }

    pub fn set_post_service_resolved(&self, device_id: &str, resolved: bool) {
        self.state
            .lock()
            .expect("sim lock")
            .post_service_resolved
            .insert(device_id.to_string(), resolved);
    }

    pub fn get_telemetry(&self, device_id: &str, post_service: bool) -> Result<Value> {
        let g = self.state.lock().expect("sim lock");
        let dev = g
            .devices
            .get(device_id)
            .with_context(|| format!("unknown synthetic device '{device_id}'"))?;
        let scen = g.scenarios.get(device_id);
        let online = *g.connectivity_online.get(device_id).unwrap_or(&true);
        let resolved = *g.post_service_resolved.get(device_id).unwrap_or(&true);

        if post_service && resolved {
            return Ok(json!({
                "deviceId": device_id,
                "phase": "post_service",
                "online": online,
                "faultCode": Value::Null,
                "calibrationStatus": "valid",
                "telemetry": {
                    "temperatureK": 293.8,
                    "pressurePa": 0.004,
                    "calibrationOffsetNm": 0.05,
                    "componentHealth": {
                        "cryoHead": 0.98,
                        "turboPump": 0.97,
                        "rfAmplifier": 0.98,
                        "opticsBench": 0.99
                    }
                },
                "device": dev
            }));
        }

        Ok(json!({
            "deviceId": device_id,
            "phase": if post_service { "post_service" } else { "initial_fault" },
            "online": online,
            "faultCode": scen.and_then(|s| s["faultCode"].as_str()),
            "faultDescription": scen.and_then(|s| s["faultDescription"].as_str()),
            "calibrationStatus": dev["calibrationStatus"],
            "telemetry": scen.map(|s| s["telemetry"].clone()).unwrap_or_else(|| json!({})),
            "manual": scen
                .and_then(|s| s["faultCode"].as_str())
                .and_then(|c| g.manuals.get(c))
                .cloned(),
            "device": dev
        }))
    }

    pub fn publish_service_history(&self, record: Value) -> Value {
        let mut g = self.state.lock().expect("sim lock");
        g.service_history.push(record.clone());
        json!({
            "ok": true,
            "serviceHistoryCount": g.service_history.len(),
            "record": record
        })
    }

    pub fn service_history(&self) -> Vec<Value> {
        self.state.lock().expect("sim lock").service_history.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn rejects_embedded_aws_credentials() {
        let bad = json!({"kind": "aws_iam_role_connection", "aws_secret_access_key": "secret"});
        assert!(StorageConnectionRef::validate_no_embedded_credentials(&bad).is_err());
        let good = json!({"kind": "aws_iam_role_connection", "connection_id": "conn-meridian-prod", "bucket": "meridian-artifacts", "prefix": "prod/", "region": "us-east-1"});
        assert!(StorageConnectionRef::validate_no_embedded_credentials(&good).is_ok());
    }

    #[test]
    fn etl_commit_fencing_blocks_watermark_advance_on_pre_commit_fault() {
        let dir = tempdir().unwrap();
        let faults = FaultInjector::new();
        faults.add_rule(failure_injection::FaultRule {
            rule_id: "pre-commit".into(),
            boundary: FaultBoundary::AfterGuestBeforeCommit,
            target_pattern: "snap-1".into(),
            trigger_hits: vec![1],
            action: FaultAction::WriteFailure,
        });
        let db = EtlDestinationAdapter::open(dir.path().join("etl.db"), faults).unwrap();
        let payload = json!({
            "snapshotId": "snap-1",
            "watermark": "2026-11-01T23:59:59Z",
            "validOrders": [{"orderId": "ORD-1", "customerId": "C1", "organization": "Lab", "productId": "P1", "productName": "MS", "quantity": 1, "amountCents": 1000, "currency": "USD", "eventTs": "2026-11-01T00:00:00Z", "lateArrival": false}],
            "quarantined": []
        });
        // First attempt fails before commit -> watermark MUST still be null
        assert!(db.commit_fenced(&payload).is_err());
        let wm0 = db.current_watermark().unwrap();
        assert!(wm0["latestCommit"].is_null());
        assert_eq!(wm0["totalCommittedOrders"], 0);

        // Retry succeeds atomically
        let c1 = db.commit_fenced(&payload).unwrap();
        assert_eq!(c1["idempotentReplay"], false);
        let wm1 = db.current_watermark().unwrap();
        assert_eq!(wm1["latestCommit"]["watermark"], "2026-11-01T23:59:59Z");
        assert_eq!(wm1["totalCommittedOrders"], 1);

        // Duplicate commit is idempotent
        let c2 = db.commit_fenced(&payload).unwrap();
        assert_eq!(c2["idempotentReplay"], true);
    }
}
