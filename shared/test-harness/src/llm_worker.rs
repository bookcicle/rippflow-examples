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
use rusqlite::{params, Connection};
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

    // Check durable SQLite job state inside BEGIN IMMEDIATE transaction!
    let existing: Option<(String, Option<String>, Option<String>, Option<String>)> = {
        let conn = ctx.jobs_db.lock().expect("jobs db lock");
        conn.query_row(
            "SELECT status, result_json, error_code, error_message FROM worker_jobs WHERE job_key = ?1",
            params![&job_key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .ok()
    };

    if let Some((status, result_json, err_code, err_msg)) = existing {
        match status.as_str() {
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
                let ctx_clone = ctx.clone();
                let jk = job_key.clone();
                let ec = err_code.unwrap_or_else(|| "JOB_FAILED".to_string());
                let em = err_msg.unwrap_or_else(|| "prior job failed".to_string());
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
                        "status": "RUNNING"
                    }),
                );
            }
            _ => {}
        }
    }

    // Check deadline BEFORE creating a new provider job!
    let now = now_epoch_ms();
    if binding.callback_expires_at_epoch_ms > 0 && now >= binding.callback_expires_at_epoch_ms {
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

    // Insert durable RUNNING record BEFORE spawning background inference task!
    {
        let conn = ctx.jobs_db.lock().expect("jobs db lock");
        let _ = conn.execute(
            "INSERT OR IGNORE INTO worker_jobs
                (job_key, operation_id, role, task_domain, status, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, 'RUNNING', ?5, ?5)",
            params![&job_key, &binding.operation_id, &role, &task_domain, now as i64],
        );
    }

    // Spawn asynchronous background execution task and immediately return HTTP 202!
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
