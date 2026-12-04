//! Dedicated external `async_tool` (`llm_inference`) worker server for Rippflow WASM reference apps.
//!
//! Architectural separation of concerns:
//! - Rippflow workflows declare `type: async_tool`, `tool: llm_inference`, `service: llm_inference`.
//! - A slim stateless launcher submits the `AsyncToolRequest` envelope to `POST /v1/jobs/submit`,
//!   receives immediate HTTP 202 acknowledgement, prints `{"outcome":"dispatched"}`, and exits so
//!   Rippflow releases worker capacity (`workerCapacityReleased: true`).
//! - This external worker owns provider mode (`mock` default vs explicit `live`), provider/model
//!   routing (`bedrock`, `gemini`, `openai`), credentials (in host memory only), long upstream
//!   timeouts (decoupled from `wasm-micro`'s 3,000 ms outbound HTTP cap), per-attempt budget
//!   reservations, hard request/token ceilings, strict pre-acceptance-only retries + 5xx halt latch,
//!   durable SQLite job deduplication across restarts, cancellation, and authenticated
//!   `scoped_token_hmac` callback delivery back to `callbackUrl`.
//! - `callbackToken` and provider credentials are NEVER persisted in SQLite, NEVER returned in
//!   stats/results, and NEVER logged.

use anyhow::{Context, Result};
use budget_accounting::AtomicBudgetLedger;
use failure_injection::FaultInjector;
use llm_providers::{
    DeterministicLlmBroker, LiveLlmConfig, LlmExecutionMode, LlmRequest, ResolvedLlmSummary,
};
use reqwest::Client;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

#[derive(Debug, Clone)]
pub struct WorkerConfig {
    pub bind_addr: String,
    pub jobs_db_path: PathBuf,
    pub swe_workspace: Option<PathBuf>,
    pub budget_max_micro_usd: u64,
    pub budget_max_tokens: u64,
    pub llm_live: LiveLlmConfig,
}

#[derive(Clone)]
pub struct WorkerContext {
    pub llm: DeterministicLlmBroker,
    pub jobs_db: Arc<Mutex<Connection>>,
    pub callback_client: Client,
    pub inflight_tasks: Arc<Mutex<HashMap<String, JoinHandle<()>>>>,
    pub counters: Arc<Mutex<WorkerCounters>>,
    pub is_live: bool,
}

#[derive(Debug, Default, Clone)]
pub struct WorkerCounters {
    pub total_submits: u64,
    pub provider_submissions: u64,
    pub deduplicated_jobs: u64,
    pub callback_deliveries: u64,
    pub failed_jobs: u64,
    pub cancelled_jobs: u64,
    pub timed_out_jobs: u64,
}

#[derive(Debug, Clone)]
struct CallbackBinding {
    tenant_id: String,
    workflow_id: String,
    phase_id: String,
    iteration_id: String,
    operation_id: String,
    dispatch_generation: u64,
    expected_ownership_epoch: u64,
    expected_cell_id: String,
    callback_url: String,
    /// Strictly transient in-memory credential; NEVER persisted in SQLite or emitted in logs/stats!
    callback_token: String,
    callback_expires_at_epoch_ms: u64,
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn open_jobs_db(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path)
        .with_context(|| format!("open worker jobs SQLite DB {}", path.display()))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS worker_jobs (
            job_key TEXT PRIMARY KEY,
            operation_id TEXT NOT NULL,
            role TEXT NOT NULL,
            task_domain TEXT NOT NULL,
            status TEXT NOT NULL,
            provider TEXT,
            model TEXT,
            mode TEXT,
            attempts_used INTEGER NOT NULL DEFAULT 0,
            inference_latency_ms INTEGER NOT NULL DEFAULT 0,
            prompt_tokens INTEGER NOT NULL DEFAULT 0,
            completion_tokens INTEGER NOT NULL DEFAULT 0,
            total_tokens INTEGER NOT NULL DEFAULT 0,
            usage_source TEXT,
            cost_measurement TEXT,
            result_json TEXT,
            error_code TEXT,
            error_message TEXT,
            unknown_billing_outcome INTEGER NOT NULL DEFAULT 0,
            callback_telemetry_json TEXT NOT NULL DEFAULT '{}',
            created_at_ms INTEGER NOT NULL,
            updated_at_ms INTEGER NOT NULL
        );",
    )?;
    Ok(conn)
}

fn load_swe_fixture_files(workspace: &Path) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    for rel in ["task.json", "src/calibrator.py", "tests/test_calibrator.py"] {
        let p = workspace.join(rel);
        if let Ok(content) = std::fs::read_to_string(&p) {
            files.insert(rel.to_string(), content);
        }
    }
    files
}

impl WorkerContext {
    pub fn initialize(cfg: &WorkerConfig) -> Result<Self> {
        let budget = AtomicBudgetLedger::new(
            "rf-llm-worker-ledger",
            cfg.budget_max_micro_usd,
            cfg.budget_max_tokens,
        );
        let faults = FaultInjector::default();
        let llm = DeterministicLlmBroker::new_with_live(Some(budget), faults, &cfg.llm_live)?;

        if let Some(ref swe_ws) = cfg.swe_workspace {
            let files = load_swe_fixture_files(swe_ws);
            if !files.is_empty() {
                llm.set_swe_fixture_files(files);
            }
        }

        let conn = open_jobs_db(&cfg.jobs_db_path)?;
        let callback_client = Client::builder()
            .timeout(Duration::from_secs(10))
            .connect_timeout(Duration::from_secs(3))
            .build()
            .context("build callback HTTP client")?;

        Ok(Self {
            llm,
            jobs_db: Arc::new(Mutex::new(conn)),
            callback_client,
            inflight_tasks: Arc::new(Mutex::new(HashMap::new())),
            counters: Arc::new(Mutex::new(WorkerCounters::default())),
            is_live: cfg.llm_live.mode == LlmExecutionMode::Live,
        })
    }

    pub fn config_summary(&self) -> ResolvedLlmSummary {
        self.llm.config_summary()
    }
}

pub async fn start_worker(
    cfg: WorkerConfig,
) -> Result<(SocketAddr, WorkerContext, JoinHandle<()>)> {
    let ctx = WorkerContext::initialize(&cfg)?;
    let listener = TcpListener::bind(&cfg.bind_addr)
        .await
        .with_context(|| format!("bind rf-llm-worker on {}", cfg.bind_addr))?;
    let addr = listener.local_addr()?;
    let serve_ctx = ctx.clone();
    let handle = tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let c = serve_ctx.clone();
                    tokio::spawn(async move {
                        let _ = handle_connection(stream, c).await;
                    });
                }
                Err(_) => break,
            }
        }
    });
    Ok((addr, ctx, handle))
}

async fn handle_connection(mut stream: TcpStream, ctx: WorkerContext) -> Result<()> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > 262_144 {
            write_http(&mut stream, 413, &json!({"error": "headers too large"})).await?;
            return Ok(());
        }
    }

    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let raw_target = parts.next().unwrap_or("/").to_string();
    let mut content_len = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
    }
    if content_len > 4 * 1024 * 1024 {
        write_http(&mut stream, 413, &json!({"error": "body too large"})).await?;
        return Ok(());
    }
    while buf.len() < header_end + content_len {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body_bytes = &buf[header_end..(header_end + content_len).min(buf.len())];
    let path = raw_target.split('?').next().unwrap_or(&raw_target);

    let (status, resp) = route_request(&ctx, &method, path, body_bytes).await;
    write_http(&mut stream, status, &resp).await?;
    Ok(())
}

async fn write_http(stream: &mut TcpStream, status: u16, body: &Value) -> Result<()> {
    let payload = serde_json::to_vec(body)?;
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        402 => "Payment Required",
        404 => "Not Found",
        409 => "Conflict",
        500 => "Internal Server Error",
        _ => "Error",
    };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(&payload).await?;
    stream.flush().await?;
    Ok(())
}

async fn route_request(ctx: &WorkerContext, method: &str, path: &str, body: &[u8]) -> (u16, Value) {
    match (method, path) {
        ("GET", "/health") => {
            let summary = ctx.config_summary();
            (
                200,
                json!({
                    "ok": true,
                    "service": "rf-llm-worker",
                    "mode": summary.mode,
                    "liveEnabled": summary.live_enabled,
                    "provider": summary.provider,
                    "model": summary.model,
                    "reviewerProvider": summary.reviewer_provider,
                    "reviewerModel": summary.reviewer_model,
                    "haltedReason": ctx.llm.halted_reason(),
                }),
            )
        }
        ("GET", "/v1/worker/config") => {
            let summary = ctx.config_summary();
            (200, serde_json::to_value(summary).unwrap_or_else(|_| json!({})))
        }
        ("GET", "/v1/worker/stats") => (200, build_stats_json(ctx)),
        ("POST", "/v1/jobs/submit") => {
            let req: Value = match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(e) => {
                    return (
                        400,
                        json!({"ok": false, "code": "INVALID_JSON", "message": format!("invalid job payload: {e}")}),
                    )
                }
            };
            handle_job_submit(ctx, req).await
        }
        ("GET", p) if p.starts_with("/v1/worker/jobs/") => {
            let job_key = p.trim_start_matches("/v1/worker/jobs/");
            let decoded = urlencoding::decode(job_key)
                .map(|c| c.into_owned())
                .unwrap_or_else(|_| job_key.to_string());
            match load_job_record(ctx, &decoded) {
                Some(rec) => (200, rec),
                None => (404, json!({"ok": false, "code": "JOB_NOT_FOUND", "jobKey": decoded})),
            }
        }
        ("POST", p) if p.starts_with("/v1/jobs/") && p.ends_with("/cancel") => {
            let raw_key = p
                .trim_start_matches("/v1/jobs/")
                .trim_end_matches("/cancel");
            let decoded = urlencoding::decode(raw_key)
                .map(|c| c.into_owned())
                .unwrap_or_else(|_| raw_key.to_string());
            handle_job_cancel(ctx, &decoded)
        }
        _ => (404, json!({"ok": false, "error": format!("unknown route {method} {path}")})),
    }
}

fn parse_callback_binding(req: &Value) -> std::result::Result<CallbackBinding, String> {
    let req_str = |field: &str| -> std::result::Result<String, String> {
        req.get(field)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .ok_or_else(|| format!("missing required field '{field}'"))
    };
    Ok(CallbackBinding {
        tenant_id: req_str("tenantId")?,
        workflow_id: req_str("workflowId")?,
        phase_id: req_str("phaseId")?,
        iteration_id: req_str("iterationId")?,
        operation_id: req_str("operationId")?,
        dispatch_generation: req
            .get("dispatchGeneration")
            .and_then(Value::as_u64)
            .unwrap_or(1),
        expected_ownership_epoch: req
            .get("issuedOwnershipEpoch")
            .and_then(Value::as_u64)
            .unwrap_or(1),
        expected_cell_id: req
            .get("issuedCellId")
            .and_then(Value::as_str)
            .unwrap_or("cell-a")
            .to_string(),
        callback_url: req_str("callbackUrl")?,
        callback_token: req_str("callbackToken")?,
        callback_expires_at_epoch_ms: req
            .get("callbackExpiresAtEpochMs")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    })
}

fn extract_llm_job_request(req: &Value, binding: &CallbackBinding) -> Value {
    let inputs = req.get("inputs").cloned().unwrap_or_else(|| json!({}));
    let upstream = inputs.get("input").cloned().unwrap_or_else(|| json!({}));
    let options = inputs.get("options").cloned().unwrap_or_else(|| json!({}));

    let mut job = upstream
        .get("llmJobRequest")
        .cloned()
        .or_else(|| options.get("llmJobRequest").cloned())
        .unwrap_or_else(|| json!({}));
    if !job.is_object() {
        job = json!({});
    }

    // Allow phase options (e.g. `inputs: { role: "reviewer" }`) to set role cleanly
    if job.get("role").and_then(Value::as_str).is_none() {
        if let Some(opt_role) = options.get("role").and_then(Value::as_str) {
            job["role"] = json!(opt_role);
        }
    }
    if job.get("jobKey").and_then(Value::as_str).is_none() {
        job["jobKey"] = json!(binding.operation_id);
    }
    if job.get("passthrough").is_none() {
        // Preserve non-secret upstream context automatically so downstream WASM phases keep full state
        let mut pt = upstream.as_object().cloned().unwrap_or_default();
        pt.remove("llmJobRequest");
        pt.remove("callbackToken");
        pt.remove("mockFault");
        job["passthrough"] = Value::Object(pt);
    }
    if job.get("mockFault").is_none() {
        if let Some(mf) = upstream.get("mockFault").or_else(|| options.get("mockFault")) {
            job["mockFault"] = mf.clone();
        }
    }
    job
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum JobAdmission {
    /// This caller won the atomic `INSERT OR IGNORE` (`rows_changed == 1`) and is the sole owner allowed to start inference.
    AdmittedNew,
    /// A row already existed (or a concurrent request won the insert first); caller must NOT start inference.
    Existing {
        status: String,
        result_json: Option<String>,
        error_code: Option<String>,
        error_message: Option<String>,
    },
    /// Callback deadline was already expired prior to admitting a new provider job.
    ExpiredBeforeAdmit,
}

fn admit_job_atomically(
    conn: &mut Connection,
    job_key: &str,
    operation_id: &str,
    role: &str,
    task_domain: &str,
    callback_expires_at_epoch_ms: u64,
    now: u64,
) -> rusqlite::Result<JobAdmission> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some((status, result_json, error_code, error_message)) = tx
        .query_row(
            "SELECT status, result_json, error_code, error_message FROM worker_jobs WHERE job_key = ?1",
            params![job_key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?
    {
        tx.commit()?;
        return Ok(JobAdmission::Existing {
            status,
            result_json,
            error_code,
            error_message,
        });
    }

    if callback_expires_at_epoch_ms > 0 && now >= callback_expires_at_epoch_ms {
        tx.commit()?;
        return Ok(JobAdmission::ExpiredBeforeAdmit);
    }

    let inserted = tx.execute(
        "INSERT OR IGNORE INTO worker_jobs
            (job_key, operation_id, role, task_domain, status, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, 'RUNNING', ?5, ?5)",
        params![job_key, operation_id, role, task_domain, now as i64],
    )?;

    if inserted == 1 {
        tx.commit()?;
        return Ok(JobAdmission::AdmittedNew);
    }

    // Concurrent insert won (`inserted == 0`); never start a second provider call.
    let (status, result_json, error_code, error_message) = tx.query_row(
        "SELECT status, result_json, error_code, error_message FROM worker_jobs WHERE job_key = ?1",
        params![job_key],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    tx.commit()?;
    Ok(JobAdmission::Existing {
        status,
        result_json,
        error_code,
        error_message,
    })
}

async fn handle_job_submit(ctx: &WorkerContext, req: Value) -> (u16, Value) {
    let binding = match parse_callback_binding(&req) {
        Ok(b) => b,
        Err(msg) => {
            return (
                400,
                json!({"ok": false, "code": "INVALID_ASYNC_TOOL_REQUEST", "message": msg}),
            )
        }
    };

    let job_spec = extract_llm_job_request(&req, &binding);
    let job_key = job_spec
        .get("jobKey")
        .and_then(Value::as_str)
        .unwrap_or(&binding.operation_id)
        .to_string();
    let role = job_spec
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("primary")
        .to_string();
    let task_domain = job_spec
        .get("taskDomain")
        .and_then(Value::as_str)
        .unwrap_or("model_eval")
        .to_string();
    let passthrough = job_spec
        .get("passthrough")
        .cloned()
        .unwrap_or_else(|| json!({}));

    // Mock fault injection hooks are STRICTLY ignored in live mode!
    let mock_fault = if !ctx.is_live {
        job_spec.get("mockFault").cloned()
    } else {
        None
    };

    {
        let mut c = ctx.counters.lock().expect("counters lock");
        c.total_submits += 1;
    }

    // Atomically check existing state, validate deadline, and insert `RUNNING` inside a single
    // `BEGIN IMMEDIATE` transaction. Starting background inference is strictly conditioned on
    // winning `INSERT OR IGNORE` (`rows_changed == 1`, i.e., `JobAdmission::AdmittedNew`).
    let now = now_epoch_ms();
    let admission = {
        let mut conn = ctx.jobs_db.lock().expect("jobs db lock");
        match admit_job_atomically(
            &mut conn,
            &job_key,
            &binding.operation_id,
            &role,
            &task_domain,
            binding.callback_expires_at_epoch_ms,
            now,
        ) {
            Ok(ad) => ad,
            Err(err) => {
                return (
                    500,
                    json!({
                        "ok": false,
                        "code": "WORKER_DB_ERROR",
                        "message": format!("failed to admit job atomically: {err}")
                    }),
                );
            }
        }
    };

    match admission {
        JobAdmission::Existing {
            status,
            result_json,
            error_code,
            error_message,
        } => match status.as_str() {
            "COMPLETED" => {
                // Durable restart recovery / duplicate dispatch: NEVER resubmit to LLM provider!
                {
                    let mut c = ctx.counters.lock().expect("counters lock");
                    c.deduplicated_jobs += 1;
                }
                let persisted_llm_result: Value = result_json
                    .as_deref()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_else(|| json!({}));
                let ctx_clone = ctx.clone();
                let jk = job_key.clone();
                let op_id_ret = binding.operation_id.clone();
                tokio::spawn(async move {
                    let result_payload = assemble_result_payload(
                        &jk,
                        &binding.operation_id,
                        true,
                        persisted_llm_result,
                        passthrough,
                    );
                    deliver_authenticated_callback(
                        &ctx_clone,
                        &jk,
                        &binding,
                        Ok(result_payload),
                        mock_fault.as_ref(),
                    )
                    .await;
                });
                return (
                    202,
                    json!({
                        "ok": true,
                        "accepted": true,
                        "deduplicated": true,
                        "jobKey": job_key,
                        "operationId": op_id_ret,
                        "status": "COMPLETED_REPLAYING_CALLBACK"
                    }),
                );
            }
            "CANCELLED" => {
                {
                    let mut c = ctx.counters.lock().expect("counters lock");
                    c.deduplicated_jobs += 1;
                }
                let ctx_clone = ctx.clone();
                let jk = job_key.clone();
                tokio::spawn(async move {
                    deliver_authenticated_callback(
                        &ctx_clone,
                        &jk,
                        &binding,
                        Err(("JOB_CANCELLED".into(), "async LLM job was cancelled".into())),
                        None,
                    )
                    .await;
                });
                return (
                    202,
                    json!({
                        "ok": true,
                        "accepted": true,
                        "deduplicated": true,
                        "jobKey": job_key,
                        "status": "CANCELLED"
                    }),
                );
            }
            "FAILED" | "TIMED_OUT" => {
                {
                    let mut c = ctx.counters.lock().expect("counters lock");
                    c.deduplicated_jobs += 1;
                }
                let ctx_clone = ctx.clone();
                let jk = job_key.clone();
                let ec = error_code.unwrap_or_else(|| "JOB_FAILED".to_string());
                let em = error_message.unwrap_or_else(|| "prior job failed".to_string());
                tokio::spawn(async move {
                    deliver_authenticated_callback(
                        &ctx_clone,
                        &jk,
                        &binding,
                        Err((ec, em)),
                        None,
                    )
                    .await;
                });
                return (
                    202,
                    json!({
                        "ok": true,
                        "accepted": true,
                        "deduplicated": true,
                        "jobKey": job_key,
                        "status": status
                    }),
                );
            }
            "RUNNING" => {
                {
                    let mut c = ctx.counters.lock().expect("counters lock");
                    c.deduplicated_jobs += 1;
                }
                return (
                    202,
                    json!({
                        "ok": true,
                        "accepted": true,
                        "deduplicated": true,
                        "jobKey": job_key,
                        "operationId": binding.operation_id,
                        "status": "RUNNING"
                    }),
                );
            }
            other => {
                return (
                    500,
                    json!({
                        "ok": false,
                        "code": "WORKER_INVALID_JOB_STATE",
                        "message": format!("unexpected persisted job status '{other}' for '{job_key}'")
                    }),
                );
            }
        },
        JobAdmission::ExpiredBeforeAdmit => {
            {
                let mut c = ctx.counters.lock().expect("counters lock");
                c.timed_out_jobs += 1;
            }
            let ctx_clone = ctx.clone();
            let jk = job_key.clone();
            tokio::spawn(async move {
                deliver_authenticated_callback(
                    &ctx_clone,
                    &jk,
                    &binding,
                    Err((
                        "CALLBACK_DEADLINE_EXPIRED".into(),
                        "callback deadline already expired prior to provider submission".into(),
                    )),
                    None,
                )
                .await;
            });
            return (
                202,
                json!({"ok": true, "accepted": true, "jobKey": job_key, "status": "TIMED_OUT"}),
            );
        }
        JobAdmission::AdmittedNew => {}
    }

    // Spawn asynchronous background execution task strictly after winning durable admission!
    let ctx_bg = ctx.clone();
    let jk_bg = job_key.clone();
    let op_id_bg = binding.operation_id.clone();
    let handle = tokio::spawn(async move {
        execute_job_background(
            ctx_bg,
            jk_bg,
            role,
            task_domain,
            job_spec,
            passthrough,
            binding,
            mock_fault,
        )
        .await;
    });

    ctx.inflight_tasks
        .lock()
        .expect("inflight lock")
        .insert(job_key.clone(), handle);

    (
        202,
        json!({
            "ok": true,
            "accepted": true,
            "deduplicated": false,
            "jobKey": job_key,
            "operationId": op_id_bg,
            "status": "DISPATCHED"
        }),
    )
}

#[allow(clippy::too_many_arguments)]
async fn execute_job_background(
    ctx: WorkerContext,
    job_key: String,
    role: String,
    task_domain: String,
    job_spec: Value,
    passthrough: Value,
    binding: CallbackBinding,
    mock_fault: Option<Value>,
) {
    // Optional mock delay (for testing suspension, callbackWaitTimeMs, or timeout!)
    if let Some(delay_ms) = mock_fault
        .as_ref()
        .and_then(|f| f.get("delayMs"))
        .and_then(Value::as_u64)
    {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
    }

    // Check cancellation after optional delay
    if is_job_cancelled(&ctx, &job_key) {
        cleanup_inflight(&ctx, &job_key);
        return;
    }

    // Optional mock 5xx unknown-billing-outcome fault injection (tests reservation retention + halt!)
    if !ctx.is_live
        && mock_fault
            .as_ref()
            .and_then(|f| f.get("injectUpstream5xx"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        let err_msg = "simulated upstream HTTP 503 with unknown billing outcome; retaining reservation and halting worker".to_string();
        ctx.llm.halt(format!("LIVE_UPSTREAM_5XX_UNKNOWN_OUTCOME: {err_msg}"));
        update_job_error(
            &ctx,
            &job_key,
            "FAILED",
            "LIVE_UPSTREAM_5XX_UNKNOWN_OUTCOME",
            &err_msg,
            true,
        );
        {
            let mut c = ctx.counters.lock().expect("counters lock");
            c.provider_submissions += 1;
            c.failed_jobs += 1;
        }
        deliver_authenticated_callback(
            &ctx,
            &job_key,
            &binding,
            Err(("LIVE_UPSTREAM_5XX_UNKNOWN_OUTCOME".into(), err_msg)),
            mock_fault.as_ref(),
        )
        .await;
        cleanup_inflight(&ctx, &job_key);
        return;
    }

    // Resolve provider & model strictly from worker configuration in live mode (agnostic of workflow/guest!).
    // In mock mode only, allow multi-model mock evaluation matrices (e.g., mock-alpha / mock-beta / mock-gamma)
    // to pass an explicit `mock-*` provider hint so benchmark comparisons exercise distinct deterministic mock models.
    let (provider, model) = if !ctx.is_live {
        if let (Some(mp), Some(mm)) = (
            job_spec
                .get("mockProvider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|p| p.starts_with("mock-")),
            job_spec
                .get("mockModel")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|m| !m.is_empty()),
        ) {
            (mp.to_string(), mm.to_string())
        } else {
            match ctx.llm.resolve_role_target(&role) {
                Ok(pair) => pair,
                Err(err) => {
                    update_job_error(&ctx, &job_key, "FAILED", &err.code, &err.message, false);
                    {
                        let mut c = ctx.counters.lock().expect("counters lock");
                        c.failed_jobs += 1;
                    }
                    deliver_authenticated_callback(
                        &ctx,
                        &job_key,
                        &binding,
                        Err((err.code, err.message)),
                        mock_fault.as_ref(),
                    )
                    .await;
                    cleanup_inflight(&ctx, &job_key);
                    return;
                }
            }
        }
    } else {
        match ctx.llm.resolve_role_target(&role) {
            Ok(pair) => pair,
            Err(err) => {
                update_job_error(&ctx, &job_key, "FAILED", &err.code, &err.message, false);
                {
                    let mut c = ctx.counters.lock().expect("counters lock");
                    c.failed_jobs += 1;
                }
                deliver_authenticated_callback(
                    &ctx,
                    &job_key,
                    &binding,
                    Err((err.code, err.message)),
                    mock_fault.as_ref(),
                )
                .await;
                cleanup_inflight(&ctx, &job_key);
                return;
            }
        }
    };

    // Dynamically update SWE fixture files if provided in job context (read-only synthetic code)
    if let Some(swe_files_obj) = job_spec
        .get("context")
        .and_then(|c| c.get("sweFixtureFiles"))
        .and_then(Value::as_object)
    {
        let mut map = BTreeMap::new();
        for (k, v) in swe_files_obj {
            if let Some(s) = v.as_str() {
                map.insert(k.clone(), s.to_string());
            }
        }
        if !map.is_empty() {
            ctx.llm.set_swe_fixture_files(map);
        }
    }

    let llm_req = LlmRequest {
        provider: provider.clone(),
        model: model.clone(),
        task_domain: task_domain.clone(),
        prompt: job_spec
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        system_prompt: job_spec
            .get("systemPrompt")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        iteration: job_spec
            .get("iteration")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        idempotency_key: Some(job_key.clone()),
        correlation_id: Some(binding.operation_id.clone()),
        max_output_tokens: job_spec.get("maxOutputTokens").and_then(Value::as_u64),
        context: job_spec.get("context").cloned().unwrap_or_else(|| json!({})),
    };

    let live_before = ctx.llm.stats()["liveAttemptsUsed"].as_u64().unwrap_or(0);
    let t0 = Instant::now();
    let res = ctx.llm.invoke_async(&llm_req).await;
    let inference_ms = t0.elapsed().as_millis().min(u64::MAX as u128) as u64;
    let live_after = ctx.llm.stats()["liveAttemptsUsed"].as_u64().unwrap_or(0);
    let attempts_used: u64 = if ctx.is_live {
        live_after.saturating_sub(live_before).max(1)
    } else {
        1
    };

    {
        let mut c = ctx.counters.lock().expect("counters lock");
        c.provider_submissions += 1;
    }

    match res {
        Ok(resp) => {
            let cost_measurement = resp
                .usage
                .cost_measurement
                .clone()
                .unwrap_or_else(|| {
                    if ctx.is_live {
                        "unknown".to_string()
                    } else {
                        "simulated_mock_rate_card".to_string()
                    }
                });
            let usage_source = resp.usage.usage_source.clone().unwrap_or_else(|| {
                if ctx.is_live {
                    "provider_reported".to_string()
                } else {
                    "simulated_mock".to_string()
                }
            });
            let malformed = resp
                .structured_output
                .get("malformedOutput")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let llm_result = json!({
                "provider": resp.provider,
                "model": resp.model,
                "mode": resp.mode,
                "role": role,
                "responseId": resp.response_id,
                "attemptsUsed": attempts_used,
                "inferenceLatencyMs": inference_ms,
                "providerLatencyMs": resp.latency_ms,
                "structuredOutput": resp.structured_output,
                "text": resp.text,
                "malformedOutput": malformed,
                "usage": {
                    "promptTokens": resp.usage.prompt_tokens,
                    "completionTokens": resp.usage.completion_tokens,
                    "totalTokens": resp.usage.total_tokens,
                    "costMicroUsd": resp.usage.cost_micro_usd,
                    "usageSource": usage_source,
                    "costMeasurement": cost_measurement,
                    "billedCostUsd": Value::Null,
                }
            });

            // Persist durable COMPLETED job result in SQLite BEFORE delivering callback!
            // If the workflow crashes/restarts here, re-submission replays this exact result
            // without resubmitting the provider call!
            {
                let conn = ctx.jobs_db.lock().expect("jobs db lock");
                let _ = conn.execute(
                    "UPDATE worker_jobs SET
                        status = 'COMPLETED',
                        provider = ?2,
                        model = ?3,
                        mode = ?4,
                        attempts_used = ?5,
                        inference_latency_ms = ?6,
                        prompt_tokens = ?7,
                        completion_tokens = ?8,
                        total_tokens = ?9,
                        usage_source = ?10,
                        cost_measurement = ?11,
                        result_json = ?12,
                        updated_at_ms = ?13
                     WHERE job_key = ?1",
                    params![
                        &job_key,
                        &resp.provider,
                        &resp.model,
                        &resp.mode,
                        attempts_used as i64,
                        inference_ms as i64,
                        resp.usage.prompt_tokens as i64,
                        resp.usage.completion_tokens as i64,
                        resp.usage.total_tokens as i64,
                        &usage_source,
                        &cost_measurement,
                        serde_json::to_string(&llm_result).unwrap_or_default(),
                        now_epoch_ms() as i64,
                    ],
                );
            }

            // Mock-only restart test hook: withhold first callback so test can crash/restart
            // workflow and prove second submission hits SQLite without calling provider again!
            if !ctx.is_live
                && mock_fault
                    .as_ref()
                    .and_then(|f| f.get("simulateRestartWithholdFirstCallback"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            {
                record_callback_telemetry(
                    &ctx,
                    &job_key,
                    json!({"withheldForRestartTest": true, "operationId": binding.operation_id}),
                );
                cleanup_inflight(&ctx, &job_key);
                return;
            }

            if is_job_cancelled(&ctx, &job_key) {
                cleanup_inflight(&ctx, &job_key);
                return;
            }

            let result_payload = assemble_result_payload(
                &job_key,
                &binding.operation_id,
                false,
                llm_result,
                passthrough,
            );
            deliver_authenticated_callback(
                &ctx,
                &job_key,
                &binding,
                Ok(result_payload),
                mock_fault.as_ref(),
            )
            .await;
        }
        Err(err) => {
            update_job_error(
                &ctx,
                &job_key,
                "FAILED",
                &err.code,
                &err.message,
                err.unknown_billing_outcome,
            );
            {
                let mut c = ctx.counters.lock().expect("counters lock");
                c.failed_jobs += 1;
            }
            deliver_authenticated_callback(
                &ctx,
                &job_key,
                &binding,
                Err((err.code, err.message)),
                mock_fault.as_ref(),
            )
            .await;
        }
    }

    cleanup_inflight(&ctx, &job_key);
}

fn assemble_result_payload(
    job_key: &str,
    operation_id: &str,
    deduplicated: bool,
    llm_result: Value,
    passthrough: Value,
) -> Value {
    let mut map = passthrough.as_object().cloned().unwrap_or_default();
    map.remove("callbackToken");
    map.remove("llmJobRequest");
    map.insert("schemaVersion".into(), json!(1));
    map.insert("jobKey".into(), json!(job_key));
    map.insert("asyncOperationId".into(), json!(operation_id));
    map.insert("deduplicatedFromDurableStore".into(), json!(deduplicated));
    map.insert("llmResult".into(), llm_result);
    Value::Object(map)
}

async fn deliver_authenticated_callback(
    ctx: &WorkerContext,
    job_key: &str,
    binding: &CallbackBinding,
    outcome: std::result::Result<Value, (String, String)>,
    mock_fault: Option<&Value>,
) {
    let mut telemetry = serde_json::Map::new();

    // Optional mock late-callback delay (deliberately exceeds callback timeout!)
    if let Some(late_ms) = mock_fault
        .and_then(|f| f.get("injectLateCallbackAfterMs"))
        .and_then(Value::as_u64)
    {
        tokio::time::sleep(Duration::from_millis(late_ms)).await;
    }

    // Optional mock invalid-token probe BEFORE genuine callback
    if mock_fault
        .and_then(|f| f.get("injectInvalidTokenFirst"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        let mut forged = build_callback_body(binding, &outcome);
        forged["callbackToken"] = json!("rfacb_v1_forged_invalid_signature_00000000");
        let (st, body) = post_callback(&ctx.callback_client, &binding.callback_url, &forged).await;
        telemetry.insert("invalidTokenHttpStatus".into(), json!(st));
        telemetry.insert("invalidTokenResponseCode".into(), body.get("code").cloned().unwrap_or(Value::Null));
        if mock_fault
            .and_then(|f| f.get("onlyInvalidToken"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            record_callback_telemetry(ctx, job_key, Value::Object(telemetry));
            return;
        }
    }

    let genuine = build_callback_body(binding, &outcome);
    let t0 = Instant::now();
    let (status, body) = post_callback(&ctx.callback_client, &binding.callback_url, &genuine).await;
    let cb_ms = t0.elapsed().as_millis().min(u64::MAX as u128) as u64;
    telemetry.insert("primaryCallbackHttpStatus".into(), json!(status));
    telemetry.insert("primaryCallbackLatencyMs".into(), json!(cb_ms));
    telemetry.insert(
        "primaryCallbackDuplicate".into(),
        body.get("duplicate").cloned().unwrap_or(Value::Null),
    );
    telemetry.insert(
        "primaryCallbackCode".into(),
        body.get("code").cloned().unwrap_or(Value::Null),
    );

    if (200..300).contains(&status) {
        let mut c = ctx.counters.lock().expect("counters lock");
        c.callback_deliveries += 1;
    }

    // Optional mock exact-duplicate + mutated-replay probe
    if mock_fault
        .and_then(|f| f.get("injectDuplicateCallback"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        let (dup_st, dup_body) =
            post_callback(&ctx.callback_client, &binding.callback_url, &genuine).await;
        telemetry.insert("duplicateCallbackHttpStatus".into(), json!(dup_st));
        telemetry.insert(
            "duplicateCallbackAcceptedAsDuplicate".into(),
            dup_body.get("duplicate").cloned().unwrap_or(Value::Null),
        );

        if mock_fault
            .and_then(|f| f.get("injectMutatedReplay"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let mut mutated = genuine.clone();
            if let Some(rp) = mutated.get_mut("resultPayload").and_then(Value::as_object_mut) {
                rp.insert("tamperedField".into(), json!("mutated-replay"));
            }
            let (mut_st, mut_body) =
                post_callback(&ctx.callback_client, &binding.callback_url, &mutated).await;
            telemetry.insert("mutatedReplayHttpStatus".into(), json!(mut_st));
            telemetry.insert(
                "mutatedReplayCode".into(),
                mut_body.get("code").cloned().unwrap_or(Value::Null),
            );
        }
    }

    record_callback_telemetry(ctx, job_key, Value::Object(telemetry));
}

fn build_callback_body(
    binding: &CallbackBinding,
    outcome: &std::result::Result<Value, (String, String)>,
) -> Value {
    let mut base = json!({
        "action": "async_callback",
        "tenantId": binding.tenant_id,
        "workflowId": binding.workflow_id,
        "phaseId": binding.phase_id,
        "iterationId": binding.iteration_id,
        "operationId": binding.operation_id,
        "dispatchGeneration": binding.dispatch_generation,
        "expectedIssuedOwnershipEpoch": binding.expected_ownership_epoch,
        "expectedIssuedCellId": binding.expected_cell_id,
        "callbackToken": binding.callback_token,
    });
    match outcome {
        Ok(result_payload) => {
            base["status"] = json!("COMPLETED");
            base["resultPayload"] = result_payload.clone();
        }
        Err((code, msg)) => {
            base["status"] = json!("FAILED");
            base["failureReasonCode"] = json!(code);
            base["failureMessage"] = json!(msg);
        }
    }
    base
}

async fn post_callback(client: &Client, url: &str, body: &Value) -> (u16, Value) {
    match client.post(url).json(body).send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            let parsed = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({"raw": text}));
            (status, parsed)
        }
        Err(err) => (
            0,
            json!({"code": "CALLBACK_TRANSPORT_ERROR", "message": err.to_string()}),
        ),
    }
}

fn handle_job_cancel(ctx: &WorkerContext, job_key: &str) -> (u16, Value) {
    let aborted = ctx
        .inflight_tasks
        .lock()
        .expect("inflight lock")
        .remove(job_key)
        .map(|h| {
            h.abort();
            true
        })
        .unwrap_or(false);

    let now = now_epoch_ms() as i64;
    let updated = {
        let conn = ctx.jobs_db.lock().expect("jobs db lock");
        conn.execute(
            "UPDATE worker_jobs SET status = 'CANCELLED', error_code = 'JOB_CANCELLED', error_message = 'cancelled by operator', updated_at_ms = ?2
             WHERE job_key = ?1 AND status = 'RUNNING'",
            params![job_key, now],
        )
        .unwrap_or(0)
    };
    if updated > 0 || aborted {
        let mut c = ctx.counters.lock().expect("counters lock");
        c.cancelled_jobs += 1;
    }
    (
        200,
        json!({
            "ok": true,
            "jobKey": job_key,
            "cancelled": updated > 0 || aborted,
            "abortedInflightTask": aborted,
        }),
    )
}

fn is_job_cancelled(ctx: &WorkerContext, job_key: &str) -> bool {
    let conn = ctx.jobs_db.lock().expect("jobs db lock");
    conn.query_row(
        "SELECT status FROM worker_jobs WHERE job_key = ?1",
        params![job_key],
        |row| row.get::<_, String>(0),
    )
    .map(|s| s == "CANCELLED")
    .unwrap_or(false)
}

fn update_job_error(
    ctx: &WorkerContext,
    job_key: &str,
    status: &str,
    code: &str,
    message: &str,
    unknown_billing: bool,
) {
    let conn = ctx.jobs_db.lock().expect("jobs db lock");
    let _ = conn.execute(
        "UPDATE worker_jobs SET status = ?2, error_code = ?3, error_message = ?4, unknown_billing_outcome = ?5, updated_at_ms = ?6 WHERE job_key = ?1",
        params![
            job_key,
            status,
            code,
            message,
            if unknown_billing { 1i64 } else { 0i64 },
            now_epoch_ms() as i64,
        ],
    );
}

fn record_callback_telemetry(ctx: &WorkerContext, job_key: &str, telemetry: Value) {
    let conn = ctx.jobs_db.lock().expect("jobs db lock");
    let _ = conn.execute(
        "UPDATE worker_jobs SET callback_telemetry_json = ?2, updated_at_ms = ?3 WHERE job_key = ?1",
        params![
            job_key,
            serde_json::to_string(&telemetry).unwrap_or_else(|_| "{}".to_string()),
            now_epoch_ms() as i64,
        ],
    );
}

fn cleanup_inflight(ctx: &WorkerContext, job_key: &str) {
    ctx.inflight_tasks
        .lock()
        .expect("inflight lock")
        .remove(job_key);
}

fn load_job_record(ctx: &WorkerContext, job_key: &str) -> Option<Value> {
    let conn = ctx.jobs_db.lock().expect("jobs db lock");
    conn.query_row(
        "SELECT job_key, operation_id, role, task_domain, status, provider, model, mode,
                attempts_used, inference_latency_ms, prompt_tokens, completion_tokens, total_tokens,
                usage_source, cost_measurement, error_code, error_message, unknown_billing_outcome,
                callback_telemetry_json, created_at_ms, updated_at_ms
         FROM worker_jobs WHERE job_key = ?1",
        params![job_key],
        |r| {
            let cb_raw: String = r.get(18)?;
            let cb_json: Value = serde_json::from_str(&cb_raw).unwrap_or_else(|_| json!({}));
            Ok(json!({
                "jobKey": r.get::<_, String>(0)?,
                "operationId": r.get::<_, String>(1)?,
                "role": r.get::<_, String>(2)?,
                "taskDomain": r.get::<_, String>(3)?,
                "status": r.get::<_, String>(4)?,
                "provider": r.get::<_, Option<String>>(5)?,
                "model": r.get::<_, Option<String>>(6)?,
                "mode": r.get::<_, Option<String>>(7)?,
                "attemptsUsed": r.get::<_, i64>(8)?,
                "inferenceLatencyMs": r.get::<_, i64>(9)?,
                "promptTokens": r.get::<_, i64>(10)?,
                "completionTokens": r.get::<_, i64>(11)?,
                "totalTokens": r.get::<_, i64>(12)?,
                "usageSource": r.get::<_, Option<String>>(13)?,
                "costMeasurement": r.get::<_, Option<String>>(14)?,
                "billedCostUsd": Value::Null,
                "errorCode": r.get::<_, Option<String>>(15)?,
                "errorMessage": r.get::<_, Option<String>>(16)?,
                "unknownBillingOutcome": r.get::<_, i64>(17)? != 0,
                "callbackTelemetry": cb_json,
                "createdAtMs": r.get::<_, i64>(19)?,
                "updatedAtMs": r.get::<_, i64>(20)?,
            }))
        },
    )
    .ok()
}

fn build_stats_json(ctx: &WorkerContext) -> Value {
    let c = ctx.counters.lock().expect("counters lock").clone();
    let llm_stats = ctx.llm.stats();
    let budget = ctx.llm.budget_snapshot();
    let jobs: Vec<Value> = {
        let conn = ctx.jobs_db.lock().expect("jobs db lock");
        let mut stmt = conn
            .prepare(
                "SELECT job_key, operation_id, role, task_domain, status, provider, model, mode,
                        attempts_used, inference_latency_ms, prompt_tokens, completion_tokens, total_tokens,
                        usage_source, cost_measurement, error_code, unknown_billing_outcome, callback_telemetry_json
                 FROM worker_jobs ORDER BY created_at_ms ASC LIMIT 128",
            )
            .expect("prepare jobs query");
        stmt.query_map([], |r| {
            let cb_raw: String = r.get(17)?;
            let cb_json: Value = serde_json::from_str(&cb_raw).unwrap_or_else(|_| json!({}));
            Ok(json!({
                "jobKey": r.get::<_, String>(0)?,
                "operationId": r.get::<_, String>(1)?,
                "role": r.get::<_, String>(2)?,
                "taskDomain": r.get::<_, String>(3)?,
                "status": r.get::<_, String>(4)?,
                "provider": r.get::<_, Option<String>>(5)?,
                "model": r.get::<_, Option<String>>(6)?,
                "mode": r.get::<_, Option<String>>(7)?,
                "attemptsUsed": r.get::<_, i64>(8)?,
                "inferenceLatencyMs": r.get::<_, i64>(9)?,
                "promptTokens": r.get::<_, i64>(10)?,
                "completionTokens": r.get::<_, i64>(11)?,
                "totalTokens": r.get::<_, i64>(12)?,
                "usageSource": r.get::<_, Option<String>>(13)?,
                "costMeasurement": r.get::<_, Option<String>>(14)?,
                "billedCostUsd": Value::Null,
                "errorCode": r.get::<_, Option<String>>(15)?,
                "unknownBillingOutcome": r.get::<_, i64>(16)? != 0,
                "callbackTelemetry": cb_json,
            }))
        })
        .ok()
        .map(|it| it.filter_map(Result::ok).collect())
        .unwrap_or_default()
    };

    json!({
        "service": "rf-llm-worker",
        "mode": if ctx.is_live { "live" } else { "mock" },
        "totalSubmits": c.total_submits,
        "providerSubmissions": c.provider_submissions,
        "deduplicatedJobs": c.deduplicated_jobs,
        "callbackDeliveries": c.callback_deliveries,
        "failedJobs": c.failed_jobs,
        "cancelledJobs": c.cancelled_jobs,
        "timedOutJobs": c.timed_out_jobs,
        "haltedReason": ctx.llm.halted_reason(),
        "llmStats": llm_stats,
        "budgetSnapshot": budget,
        "jobs": jobs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Barrier as AsyncBarrier;

    static TEST_DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    struct TestTempDir(PathBuf);

    impl TestTempDir {
        fn new(label: &str) -> Self {
            let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!(
                "rf-llm-worker-{label}-{}-{}-{seq}",
                std::process::id(),
                now_epoch_ms()
            ));
            std::fs::create_dir_all(&dir).expect("create test temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    async fn spawn_callback_sink() -> (String, Arc<AtomicUsize>, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind sink");
        let addr = listener.local_addr().expect("sink addr");
        let count = Arc::new(AtomicUsize::new(0));
        let count_bg = count.clone();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let c = count_bg.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let _ = stream.read(&mut buf).await;
                    c.fetch_add(1, Ordering::SeqCst);
                    let body = br#"{"ok":true}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.write_all(body).await;
                    let _ = stream.flush().await;
                });
            }
        });
        (format!("http://{addr}/v1/callbacks"), count, handle)
    }

    fn make_submit_payload(job_key: &str, op_id: &str, callback_url: &str, delay_ms: u64) -> Value {
        json!({
            "tenantId": "t-concurrent",
            "workflowId": "wf-concurrent",
            "phaseId": "llm-evaluate",
            "iterationId": "iter-1",
            "operationId": op_id,
            "dispatchGeneration": 1,
            "issuedOwnershipEpoch": 1,
            "issuedCellId": "cell-a",
            "callbackUrl": callback_url,
            "callbackToken": "rfacb_v1_ephemeral_concurrency_test",
            "inputs": {
                "input": {
                    "llmJobRequest": {
                        "jobKey": job_key,
                        "role": "primary",
                        "taskDomain": "model_eval",
                        "prompt": "Return JSON with category structured_extraction.",
                        "mockFault": { "delayMs": delay_ms }
                    }
                }
            }
        })
    }

    #[test]
    fn admit_job_atomically_allows_strictly_one_insert_across_concurrent_connections() {
        let dir = TestTempDir::new("admit");
        let db_path = dir.path().join("concurrent-admit.sqlite");
        // Initialize schema once
        let init = open_jobs_db(&db_path).expect("init db");
        drop(init);

        let barrier = Arc::new(std::sync::Barrier::new(2));
        let mut threads = Vec::new();
        for _ in 0..2 {
            let p = db_path.clone();
            let b = barrier.clone();
            threads.push(std::thread::spawn(move || {
                let mut conn = open_jobs_db(&p).expect("open conn");
                b.wait();
                admit_job_atomically(
                    &mut conn,
                    "job-race-atomic-1",
                    "op-race-atomic-1",
                    "primary",
                    "model_eval",
                    0,
                    now_epoch_ms(),
                )
                .expect("admit")
            }));
        }

        let outcomes: Vec<JobAdmission> = threads
            .into_iter()
            .map(|h| h.join().expect("thread join"))
            .collect();
        let admitted_count = outcomes
            .iter()
            .filter(|o| matches!(o, JobAdmission::AdmittedNew))
            .count();
        let existing_running_count = outcomes
            .iter()
            .filter(|o| matches!(o, JobAdmission::Existing { status, .. } if status == "RUNNING"))
            .count();
        assert_eq!(admitted_count, 1, "strictly one connection may win admission: {outcomes:?}");
        assert_eq!(existing_running_count, 1, "losing connection must observe Existing(RUNNING): {outcomes:?}");

        // Subsequent call must never re-admit
        let mut conn3 = open_jobs_db(&db_path).expect("open conn3");
        let third = admit_job_atomically(
            &mut conn3,
            "job-race-atomic-1",
            "op-race-atomic-1",
            "primary",
            "model_eval",
            0,
            now_epoch_ms(),
        )
        .expect("third admit");
        assert!(matches!(third, JobAdmission::Existing { ref status, .. } if status == "RUNNING"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn simultaneous_submissions_produce_exactly_one_provider_call() {
        let dir = TestTempDir::new("http-dup");
        let cfg = WorkerConfig {
            bind_addr: "127.0.0.1:0".to_string(),
            jobs_db_path: dir.path().join("worker-jobs.sqlite"),
            swe_workspace: None,
            budget_max_micro_usd: 1_000_000,
            budget_max_tokens: 100_000,
            llm_live: LiveLlmConfig::default(),
        };
        let (addr, _ctx, worker_handle) = start_worker(cfg).await.expect("start worker");
        let (cb_url, cb_count, sink_handle) = spawn_callback_sink().await;
        let client = Client::new();
        let submit_url = format!("http://{addr}/v1/jobs/submit");

        // Round 1: Two simultaneous HTTP submissions with identical jobKey & operationId (delayed inference)
        let barrier2 = Arc::new(AsyncBarrier::new(2));
        let mut tasks2 = Vec::new();
        for _ in 0..2 {
            let cli = client.clone();
            let url = submit_url.clone();
            let b = barrier2.clone();
            let body = make_submit_payload("job-dup-2way", "op-dup-2way", &cb_url, 150);
            tasks2.push(tokio::spawn(async move {
                b.wait().await;
                let resp = cli.post(&url).json(&body).send().await.expect("post submit");
                let status = resp.status().as_u16();
                let json: Value = resp.json().await.expect("json body");
                (status, json)
            }));
        }
        let mut res2 = Vec::new();
        for t in tasks2 {
            res2.push(t.await.expect("join"));
        }
        for (st, body) in &res2 {
            assert_eq!(*st, 202, "expected 202 Accepted: {body}");
            assert_eq!(body["accepted"], Value::Bool(true));
        }
        let dispatched_2 = res2
            .iter()
            .filter(|(_, b)| b["deduplicated"] == Value::Bool(false) && b["status"] == "DISPATCHED")
            .count();
        let deduped_2 = res2
            .iter()
            .filter(|(_, b)| b["deduplicated"] == Value::Bool(true))
            .count();
        assert_eq!(dispatched_2, 1, "strictly 1 of 2 simultaneous submits must dispatch: {res2:?}");
        assert_eq!(deduped_2, 1, "strictly 1 of 2 simultaneous submits must deduplicate: {res2:?}");

        // Wait until the single admitted job finishes and delivers its callback
        let job_url = format!("http://{addr}/v1/worker/jobs/job-dup-2way");
        let mut completed = false;
        for _ in 0..50 {
            let rec: Value = client
                .get(&job_url)
                .send()
                .await
                .expect("get job")
                .json()
                .await
                .expect("job json");
            if rec["status"] == "COMPLETED" && cb_count.load(Ordering::SeqCst) >= 1 {
                completed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(completed, "job-dup-2way did not complete in time");

        let stats_url = format!("http://{addr}/v1/worker/stats");
        let stats: Value = client
            .get(&stats_url)
            .send()
            .await
            .expect("get stats")
            .json()
            .await
            .expect("stats json");
        assert_eq!(stats["totalSubmits"], 2, "stats={stats}");
        assert_eq!(
            stats["providerSubmissions"], 1,
            "two simultaneous submissions MUST produce strictly 1 provider call: {stats}"
        );
        assert_eq!(stats["deduplicatedJobs"], 1, "stats={stats}");
        assert_eq!(
            stats["llmStats"]["totalFreshCalls"], 1,
            "underlying provider broker MUST observe strictly 1 fresh call: {stats}"
        );

        // Round 2: 8-way zero-delay simultaneous burst for a new jobKey
        let barrier8 = Arc::new(AsyncBarrier::new(8));
        let mut tasks8 = Vec::new();
        for _ in 0..8 {
            let cli = client.clone();
            let url = submit_url.clone();
            let b = barrier8.clone();
            let body = make_submit_payload("job-dup-8way", "op-dup-8way", &cb_url, 0);
            tasks8.push(tokio::spawn(async move {
                b.wait().await;
                let resp = cli.post(&url).json(&body).send().await.expect("post submit");
                let status = resp.status().as_u16();
                let json: Value = resp.json().await.expect("json body");
                (status, json)
            }));
        }
        let mut res8 = Vec::new();
        for t in tasks8 {
            res8.push(t.await.expect("join 8"));
        }
        let dispatched_8 = res8
            .iter()
            .filter(|(_, b)| b["deduplicated"] == Value::Bool(false) && b["status"] == "DISPATCHED")
            .count();
        let deduped_8 = res8
            .iter()
            .filter(|(_, b)| b["deduplicated"] == Value::Bool(true))
            .count();
        assert_eq!(dispatched_8, 1, "strictly 1 of 8 simultaneous submits must dispatch: {res8:?}");
        assert_eq!(deduped_8, 7, "strictly 7 of 8 simultaneous submits must deduplicate: {res8:?}");

        let job8_url = format!("http://{addr}/v1/worker/jobs/job-dup-8way");
        let mut completed8 = false;
        for _ in 0..50 {
            let rec: Value = client
                .get(&job8_url)
                .send()
                .await
                .expect("get job8")
                .json()
                .await
                .expect("job8 json");
            if rec["status"] == "COMPLETED" {
                completed8 = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(completed8, "job-dup-8way did not complete in time");

        let stats2: Value = client
            .get(&stats_url)
            .send()
            .await
            .expect("get stats2")
            .json()
            .await
            .expect("stats2 json");
        assert_eq!(stats2["totalSubmits"], 10, "stats2={stats2}");
        assert_eq!(
            stats2["providerSubmissions"], 2,
            "2-way + 8-way simultaneous bursts must produce strictly 2 total provider calls: {stats2}"
        );
        assert_eq!(stats2["deduplicatedJobs"], 8, "stats2={stats2}");
        assert_eq!(
            stats2["llmStats"]["totalFreshCalls"], 2,
            "underlying provider broker must observe strictly 2 total fresh calls: {stats2}"
        );

        worker_handle.abort();
        sink_handle.abort();
    }
}
