//! Local HTTP/1.1 host-capability broker for Rippflow WASM reference applications.
//!
//! Sandboxed `wasm-micro` guests have zero direct filesystem, env, or raw socket access.
//! Instead, authorized phases invoke this loopback broker strictly via
//! `rippflow:handler/host@1.0.0::http-invoke` under explicit `allowedHosts: ["127.0.0.1"]`
//! capability grants.

use anyhow::{Context, Result};
use artifact_adapters::{
    EtlDestinationAdapter, IsolatedSweWorkspaceAdapter, LocalArtifactStore,
    MeridianInstrumentSimulator, SupplyChainRegistryAdapter,
};
use budget_accounting::{AtomicBudgetLedger, ReconcileRequest, ReleaseRequest, ReserveRequest};
use failure_injection::{FaultInjector, FaultRule};
use llm_providers::{DeterministicLlmBroker, LiveLlmConfig, LlmRequest};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone)]
pub struct BrokerContext {
    pub artifacts: LocalArtifactStore,
    pub etl: EtlDestinationAdapter,
    pub budget: AtomicBudgetLedger,
    pub llm: DeterministicLlmBroker,
    pub faults: FaultInjector,
    pub swe: Option<IsolatedSweWorkspaceAdapter>,
    pub devices: Option<MeridianInstrumentSimulator>,
    pub supply_chain: SupplyChainRegistryAdapter,
    pub approvals: Arc<Mutex<BTreeMap<String, ApprovalRecord>>>,
    pub callback_duplicates_rejected: Arc<Mutex<u64>>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRecord {
    pub gate_id: String,
    pub decision: String,
    pub actor: String,
    pub callback_id: String,
    pub payload: Value,
    pub delivery_count: u32,
}

pub struct BrokerConfig {
    pub bind_addr: String,
    pub dataset_root: PathBuf,
    pub output_root: PathBuf,
    pub etl_db_path: PathBuf,
    pub swe_isolated_workspace: Option<PathBuf>,
    pub budget_max_micro_usd: u64,
    pub budget_max_tokens: u64,
    pub llm_live: LiveLlmConfig,
}

impl BrokerContext {
    pub fn initialize(cfg: &BrokerConfig) -> Result<Self> {
        let faults = FaultInjector::new();
        let artifacts = LocalArtifactStore::new(
            cfg.dataset_root.clone(),
            cfg.output_root.clone(),
            faults.clone(),
        )?;
        let etl = EtlDestinationAdapter::open(cfg.etl_db_path.clone(), faults.clone())?;
        let budget = AtomicBudgetLedger::new(
            "meridian-shared-budget",
            cfg.budget_max_micro_usd,
            cfg.budget_max_tokens,
        );
        let llm = DeterministicLlmBroker::new_with_live(
            Some(budget.clone()),
            faults.clone(),
            &cfg.llm_live,
        )?;

        let swe = if let Some(ref dest) = cfg.swe_isolated_workspace {
            let src_repo = cfg.dataset_root.join("repos/meridian-calibrator");
            if src_repo.is_dir() {
                let adapter = IsolatedSweWorkspaceAdapter::from_synthetic_repo(
                    &src_repo,
                    dest.clone(),
                )?;
                if llm.is_live_enabled() {
                    let mut swe_files = BTreeMap::new();
                    for rel in ["task.json", "src/calibrator.py", "tests/test_calibrator.py"] {
                        let full = dest.join(rel);
                        if let Ok(text) = std::fs::read_to_string(&full) {
                            swe_files.insert(rel.to_string(), text);
                        }
                    }
                    llm.set_swe_fixture_files(swe_files);
                }
                Some(adapter)
            } else {
                None
            }
        } else {
            None
        };

        let devices = if cfg.dataset_root.join("devices/devices.json").is_file() {
            Some(MeridianInstrumentSimulator::load_from_dataset(
                &cfg.dataset_root,
            )?)
        } else {
            None
        };

        let supply_chain_db = cfg
            .etl_db_path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join("supply-chain-registry.db");
        let supply_chain = SupplyChainRegistryAdapter::open(
            supply_chain_db,
            cfg.dataset_root.clone(),
            faults.clone(),
        )?;

        Ok(Self {
            artifacts,
            etl,
            budget,
            llm,
            faults,
            swe,
            devices,
            supply_chain,
            approvals: Arc::new(Mutex::new(BTreeMap::new())),
            callback_duplicates_rejected: Arc::new(Mutex::new(0)),
        })
    }
}

pub async fn start_broker(cfg: BrokerConfig) -> Result<(SocketAddr, BrokerContext, tokio::task::JoinHandle<()>)> {
    let ctx = BrokerContext::initialize(&cfg)?;
    let listener = TcpListener::bind(&cfg.bind_addr)
        .await
        .with_context(|| format!("bind capability broker on {}", cfg.bind_addr))?;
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

async fn handle_connection(mut stream: TcpStream, ctx: BrokerContext) -> Result<()> {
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
        if buf.len() > 2 * 1024 * 1024 {
            write_http(&mut stream, 413, &json!({"error": "request headers too large"})).await?;
            return Ok(());
        }
    }

    let header_str = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = header_str.lines();
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let target = parts.next().unwrap_or("/").to_string();

    let mut content_length: usize = 0;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_length);

    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let (status, payload) = route_request(&ctx, &method, path, query, &body).await;
    write_http(&mut stream, status, &payload).await?;
    Ok(())
}

async fn write_http(stream: &mut TcpStream, status: u16, body: &Value) -> Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Status",
    };
    let bytes = serde_json::to_vec(body)?;
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(&bytes).await?;
    stream.flush().await?;
    Ok(())
}

fn parse_query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(v.replace("%20", " "));
            }
        }
    }
    None
}

async fn route_request(ctx: &BrokerContext, method: &str, path: &str, query: &str, body: &[u8]) -> (u16, Value) {
    let json_body: Value = if body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(e) => return (400, json!({"error": format!("invalid JSON body: {e}")})),
        }
    };

    match (method, path) {
        ("GET", "/health") => (200, json!({"ok": true, "service": "rf-capability-broker"})),

        // ── Artifacts ────────────────────────────────────────────────────────
        ("POST", "/v1/artifacts/batch-read") => {
            let manifest = json_body["manifestRel"]
                .as_str()
                .unwrap_or("files/manifest.jsonl");
            let offset = json_body["offset"].as_u64().unwrap_or(0) as usize;
            let limit = json_body["limit"].as_u64().unwrap_or(25) as usize;
            let max_bytes = json_body["maxResponseBytes"]
                .as_u64()
                .unwrap_or(200_000)
                .min(220_000) as usize;
            match ctx
                .artifacts
                .batch_read_manifest_slice(manifest, offset, limit, max_bytes)
            {
                Ok(v) => (200, v),
                Err(e) => (400, json!({"error": e.to_string()})),
            }
        }
        ("POST", "/v1/artifacts/batch-write") => match ctx.artifacts.batch_write_outputs(&json_body) {
            Ok(v) => (200, v),
            Err(e) => (500, json!({"error": e.to_string()})),
        },
        ("POST", "/v1/artifacts/read-text") => {
            let scope = json_body["scope"].as_str().unwrap_or("dataset");
            let rel = json_body["relPath"].as_str().unwrap_or("");
            match ctx.artifacts.read_text_object(scope, rel) {
                Ok(text) => (200, json!({"ok": true, "relPath": rel, "content": text})),
                Err(e) => {
                    let code = if e.to_string().contains("ARTIFACT_BOUNDARY_DENIED") {
                        403
                    } else {
                        404
                    };
                    (code, json!({"error": e.to_string()}))
                }
            }
        }
        ("POST", "/v1/artifacts/write-json") => {
            let rel = json_body["relPath"].as_str().unwrap_or("output.json");
            if SupplyChainRegistryAdapter::is_protected_supply_chain_report_path(rel) {
                return (
                    409,
                    json!({
                        "error": format!(
                            "LEASE_FENCED_OUT: direct write to published or archived supply-chain report '{rel}' is forbidden; use lease-fenced POST /v1/supply-chain/reports/publish or write skip records under sc-skips/<runId>/<executionId>/"
                        )
                    }),
                );
            }
            let content = &json_body["data"];
            match ctx.artifacts.write_json_artifact(rel, content) {
                Ok(v) => (200, v),
                Err(e) => (400, json!({"error": e.to_string()})),
            }
        }
        ("POST", "/v1/artifacts/list-json") => {
            let rel = json_body["relDir"].as_str().unwrap_or("partition-summaries");
            match ctx.artifacts.list_output_json(rel) {
                Ok(items) => (200, json!({"ok": true, "count": items.len(), "items": items})),
                Err(e) => (400, json!({"error": e.to_string()})),
            }
        }
        ("GET", "/v1/artifacts/stats") => (200, ctx.artifacts.stats()),

        // ── Enterprise ETL Destination & Watermark ───────────────────────────
        ("POST", "/v1/etl/commit") => match ctx.etl.commit_fenced(&json_body) {
            Ok(v) => (200, v),
            Err(e) => (500, json!({"error": e.to_string()})),
        },
        ("GET", "/v1/etl/watermark") => match ctx.etl.current_watermark() {
            Ok(v) => (200, v),
            Err(e) => (500, json!({"error": e.to_string()})),
        },

        // ── Shared Budget Ledger (Application-level host broker) ─────────────
        ("POST", "/v1/budget/reserve") => match serde_json::from_value::<ReserveRequest>(json_body) {
            Ok(req) => {
                let dec = ctx.budget.reserve(req);
                let code = if dec.admitted { 200 } else { 402 };
                (code, serde_json::to_value(dec).unwrap_or_else(|_| json!({})))
            }
            Err(e) => (400, json!({"error": e.to_string()})),
        },
        ("POST", "/v1/budget/reconcile") => {
            match serde_json::from_value::<ReconcileRequest>(json_body) {
                Ok(req) => match ctx.budget.reconcile(req) {
                    Ok(snap) => (200, serde_json::to_value(snap).unwrap_or_else(|_| json!({}))),
                    Err(e) => (400, json!({"error": e.to_string()})),
                },
                Err(e) => (400, json!({"error": e.to_string()})),
            }
        }
        ("POST", "/v1/budget/release") => match serde_json::from_value::<ReleaseRequest>(json_body) {
            Ok(req) => match ctx.budget.release(req) {
                Ok(snap) => (200, serde_json::to_value(snap).unwrap_or_else(|_| json!({}))),
                Err(e) => (400, json!({"error": e.to_string()})),
            },
            Err(e) => (400, json!({"error": e.to_string()})),
        },
        ("GET", "/v1/budget/snapshot") => (
            200,
            serde_json::to_value(ctx.budget.snapshot()).unwrap_or_else(|_| json!({})),
        ),
        ("GET", "/v1/budget/records") => (
            200,
            json!({"records": ctx.budget.records()}),
        ),

        // ── Shared LLM Provider Broker ───────────────────────────────────────
        ("GET", "/v1/llm/config") => (
            200,
            serde_json::to_value(ctx.llm.config_summary()).unwrap_or_else(|_| json!({})),
        ),
        ("POST", "/v1/llm/invoke") => match serde_json::from_value::<LlmRequest>(json_body) {
            Ok(req) => match ctx.llm.invoke_async(&req).await {
                Ok(resp) => (200, serde_json::to_value(resp).unwrap_or_else(|_| json!({}))),
                Err(err) => (
                    err.status,
                    serde_json::to_value(err).unwrap_or_else(|_| json!({})),
                ),
            },
            Err(e) => (400, json!({"error": e.to_string()})),
        },
        ("GET", "/v1/llm/stats") => (200, ctx.llm.stats()),

        // ── SWE Agent Isolated Repo & Authorized Test Runner ─────────────────
        ("POST", "/v1/swe/inspect") => match &ctx.swe {
            Some(swe) => match swe.inspect_repo(&json_body) {
                Ok(v) => (200, v),
                Err(e) => {
                    let code = if e.to_string().contains("UNAUTHORIZED_TOOL_OPERATION") {
                        403
                    } else {
                        400
                    };
                    (code, json!({"error": e.to_string()}))
                }
            },
            None => (404, json!({"error": "SWE workspace not initialized"})),
        },
        ("POST", "/v1/swe/apply-patch") => match &ctx.swe {
            Some(swe) => match swe.apply_patch(&json_body) {
                Ok(v) => (200, v),
                Err(e) => {
                    let code = if e.to_string().contains("UNAUTHORIZED_TOOL_OPERATION") {
                        403
                    } else {
                        400
                    };
                    (code, json!({"error": e.to_string()}))
                }
            },
            None => (404, json!({"error": "SWE workspace not initialized"})),
        },
        ("POST", "/v1/swe/run-tests") => match &ctx.swe {
            Some(swe) => match swe.run_authorized_tests(&json_body) {
                Ok(v) => (200, v),
                Err(e) => {
                    let code = if e.to_string().contains("UNAUTHORIZED_TOOL_OPERATION") {
                        403
                    } else {
                        500
                    };
                    (code, json!({"error": e.to_string()}))
                }
            },
            None => (404, json!({"error": "SWE workspace not initialized"})),
        },
        ("GET", "/v1/swe/stats") => match &ctx.swe {
            Some(swe) => (
                200,
                json!({"rejectedOperations": swe.rejected_operations_count()}),
            ),
            None => (404, json!({"error": "SWE workspace not initialized"})),
        },

        // ── Meridian Instrument Simulator ────────────────────────────────────
        ("GET", "/v1/devices/telemetry") => match &ctx.devices {
            Some(sim) => {
                let id = parse_query_param(query, "deviceId").unwrap_or_else(|| "MS-DEV-00001".into());
                let post = parse_query_param(query, "postService")
                    .map(|v| v == "true" || v == "1")
                    .unwrap_or(false);
                match sim.get_telemetry(&id, post) {
                    Ok(v) => (200, v),
                    Err(e) => (404, json!({"error": e.to_string()})),
                }
            }
            None => (404, json!({"error": "instrument simulator not initialized"})),
        },
        ("POST", "/v1/devices/connectivity") => match &ctx.devices {
            Some(sim) => {
                let id = json_body["deviceId"].as_str().unwrap_or("MS-DEV-00001");
                let online = json_body["online"].as_bool().unwrap_or(true);
                sim.set_connectivity(id, online);
                (200, json!({"ok": true, "deviceId": id, "online": online}))
            }
            None => (404, json!({"error": "instrument simulator not initialized"})),
        },
        ("POST", "/v1/devices/post-service-state") => match &ctx.devices {
            Some(sim) => {
                let id = json_body["deviceId"].as_str().unwrap_or("MS-DEV-00001");
                let resolved = json_body["resolved"].as_bool().unwrap_or(true);
                sim.set_post_service_resolved(id, resolved);
                (200, json!({"ok": true, "deviceId": id, "resolved": resolved}))
            }
            None => (404, json!({"error": "instrument simulator not initialized"})),
        },
        ("POST", "/v1/devices/service-history") => match &ctx.devices {
            Some(sim) => (200, sim.publish_service_history(json_body)),
            None => (404, json!({"error": "instrument simulator not initialized"})),
        },
        ("GET", "/v1/devices/service-history") => match &ctx.devices {
            Some(sim) => (200, json!({"records": sim.service_history()})),
            None => (404, json!({"error": "instrument simulator not initialized"})),
        },

        // ── Human Approval / External Callback Deduplication Store ───────────
        ("POST", "/v1/approvals/submit") => {
            let gate_id = json_body["gateId"].as_str().unwrap_or("").to_string();
            let decision = json_body["decision"].as_str().unwrap_or("approved").to_string();
            let actor = json_body["actor"].as_str().unwrap_or("adjuster-01").to_string();
            let callback_id = json_body["callbackId"].as_str().unwrap_or("cb-1").to_string();
            let mut g = ctx.approvals.lock().expect("approvals lock");
            if let Some(existing) = g.get_mut(&gate_id) {
                existing.delivery_count += 1;
                *ctx.callback_duplicates_rejected.lock().expect("dup lock") += 1;
                return (
                    200,
                    json!({
                        "ok": true,
                        "duplicateCallback": true,
                        "gateId": gate_id,
                        "committedDecision": existing.decision,
                        "deliveryCount": existing.delivery_count
                    }),
                );
            }
            let rec = ApprovalRecord {
                gate_id: gate_id.clone(),
                decision: decision.clone(),
                actor,
                callback_id,
                payload: json_body["payload"].clone(),
                delivery_count: 1,
            };
            g.insert(gate_id.clone(), rec);
            (
                200,
                json!({
                    "ok": true,
                    "duplicateCallback": false,
                    "gateId": gate_id,
                    "committedDecision": decision,
                    "deliveryCount": 1
                }),
            )
        }
        ("GET", "/v1/approvals/status") => {
            let gate_id = parse_query_param(query, "gateId").unwrap_or_default();
            let g = ctx.approvals.lock().expect("approvals lock");
            match g.get(&gate_id) {
                Some(rec) => (
                    200,
                    json!({"found": true, "record": rec, "duplicatesRejected": *ctx.callback_duplicates_rejected.lock().expect("lock")}),
                ),
                None => (200, json!({"found": false, "gateId": gate_id})),
            }
        }

        // ── Supply Chain Security Registry, Schedule & Notification Routes ───
        ("POST", "/v1/supply-chain/schedule/acquire") => {
            match ctx.supply_chain.acquire_schedule_slot(&json_body) {
                Ok(v) => (200, v),
                Err(e) => (400, json!({"error": e.to_string()})),
            }
        }
        ("POST", "/v1/supply-chain/schedule/complete") => {
            match ctx.supply_chain.complete_schedule_slot(&json_body) {
                Ok(v) => (200, v),
                Err(e) => {
                    let code = if e.to_string().contains("LEASE_FENCED_OUT") { 409 } else { 400 };
                    (code, json!({"error": e.to_string()}))
                }
            }
        }
        ("GET", "/v1/supply-chain/schedule/runs") => match ctx.supply_chain.list_schedule_runs() {
            Ok(runs) => (200, json!({"ok": true, "count": runs.len(), "runs": runs})),
            Err(e) => (500, json!({"error": e.to_string()})),
        },
        ("GET", "/v1/supply-chain/findings") => match ctx.supply_chain.list_findings() {
            Ok(items) => (200, json!({"ok": true, "count": items.len(), "findings": items})),
            Err(e) => (500, json!({"error": e.to_string()})),
        },
        ("POST", "/v1/supply-chain/findings/upsert") => {
            match ctx.supply_chain.upsert_finding(&json_body) {
                Ok(v) => (200, v),
                Err(e) => {
                    let msg = e.to_string();
                    let code = if msg.contains("UNAUTHORIZED_") {
                        403
                    } else if msg.contains("LEASE_FENCED_OUT") {
                        409
                    } else {
                        400
                    };
                    (code, json!({"error": msg}))
                }
            }
        }
        ("POST", "/v1/supply-chain/notify") => {
            match ctx.supply_chain.deliver_notification(&json_body) {
                Ok(v) => (200, v),
                Err(e) => {
                    let msg = e.to_string();
                    let code = if msg.contains("LEASE_FENCED_OUT") {
                        409
                    } else {
                        503
                    };
                    (code, json!({"error": msg}))
                }
            }
        }
        ("POST", "/v1/supply-chain/reports/publish") => {
            match ctx
                .supply_chain
                .publish_report_artifact(&ctx.artifacts, &json_body)
            {
                Ok(v) => (200, v),
                Err(e) => {
                    let msg = e.to_string();
                    let code = if msg.contains("LEASE_FENCED_OUT") {
                        409
                    } else {
                        400
                    };
                    (code, json!({"error": msg}))
                }
            }
        }
        ("GET", "/v1/supply-chain/notifications") => match ctx.supply_chain.list_notifications() {
            Ok(items) => (200, json!({"ok": true, "count": items.len(), "notifications": items})),
            Err(e) => (500, json!({"error": e.to_string()})),
        },
        ("POST", "/v1/supply-chain/repo-inspect") => {
            match ctx.supply_chain.read_only_repo_inspect(&json_body) {
                Ok(v) => (200, v),
                Err(e) => {
                    let code = if e.to_string().contains("READ_ONLY_REPO_VIOLATION") { 403 } else { 404 };
                    (code, json!({"error": e.to_string()}))
                }
            }
        }
        ("POST", "/v1/supply-chain/remediation/authorize") => {
            match ctx.supply_chain.authorize_remediation(&json_body) {
                Ok(v) => (200, v),
                Err(e) => (400, json!({"error": e.to_string()})),
            }
        }
        ("POST", "/v1/supply-chain/remediation/check") => {
            match ctx.supply_chain.check_remediation_authorization(&json_body) {
                Ok(v) => (200, v),
                Err(e) => {
                    let code = if e.to_string().contains("UNAUTHORIZED_REMEDIATION") { 403 } else { 400 };
                    (code, json!({"error": e.to_string()}))
                }
            }
        }
        ("GET", "/v1/supply-chain/stats") => match ctx.supply_chain.stats() {
            Ok(v) => (200, v),
            Err(e) => (500, json!({"error": e.to_string()})),
        },

        // ── Boundary Fault Injection Control ─────────────────────────────────
        ("POST", "/v1/faults/add") => match serde_json::from_value::<FaultRule>(json_body) {
            Ok(rule) => {
                ctx.faults.add_rule(rule);
                (200, json!({"ok": true}))
            }
            Err(e) => (400, json!({"error": e.to_string()})),
        },
        ("POST", "/v1/faults/clear") => {
            ctx.faults.clear();
            (200, json!({"ok": true}))
        }
        ("GET", "/v1/faults/events") => (200, json!({"events": ctx.faults.fired_events()})),

        _ => (404, json!({"error": format!("unknown route {method} {path}")})),
    }
}
