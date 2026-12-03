//! Rippflow WASM-first Reference Application 04 — Enterprise Data ETL (`rippflow:handler@1.0.0`).
//!
//! 3-stage deterministic DAG compiled to a single portable WASI 0.2 Component Model artifact:
//!   1. `establish-snapshot` (`scope: root`)
//!   2. `transform-partition` (`scope: per_shard`)
//!   3. `reconcile-and-commit` (`scope: fan_in_all`, `terminal: true`)
//!
//! Security & sandbox invariants:
//!   - Zero filesystem preopens, zero environment variables, zero raw sockets.
//!   - All external I/O mediated strictly through `rippflow:handler/host@1.0.0::http-invoke`
//!     under explicit `allowedHosts: ["127.0.0.1"]` least-privilege grants.
//!   - Respects strict `wasm-micro` budgets (32 MiB RAM, 50M fuel, 4 HTTP calls/invocation,
//!     64 KiB HTTP request cap, 256 KiB HTTP response cap).

pub mod etl;

#[cfg(target_arch = "wasm32")]
mod component {
    wit_bindgen::generate!({
        path: "wit/rippflow-handler-1.0.0.wit",
        world: "rippflow-handler",
    });

    use crate::etl::{
        build_compact_commit_payload, parse_customers_csv, parse_products_csv, parse_shard_index,
        reconcile_partitions, transform_partition_orders, validate_snapshot_json,
        MAX_SAFE_HTTP_REQUEST_BYTES,
    };
    use exports::rippflow::handler::guest::Guest;
    use rippflow::handler::host;
    use rippflow::handler::types::{
        ErrorKind, HandlerError, HandlerOutcome, HttpHeader, HttpRequest, InvocationContext,
        LogLevel,
    };
    use serde_json::{json, Value};
    use wasm_guest_common::{extract_config_str, extract_config_u64};

    struct EnterpriseEtlHandler;

    fn err(kind: ErrorKind, code: &str, message: impl Into<String>) -> HandlerError {
        HandlerError {
            kind,
            code: code.to_string(),
            message: message.into(),
            retry_after_ms: if matches!(kind, ErrorKind::Retryable) {
                Some(100)
            } else {
                None
            },
            details_json: None,
        }
    }

    fn err_with_details(
        kind: ErrorKind,
        code: &str,
        message: impl Into<String>,
        details: Value,
    ) -> HandlerError {
        HandlerError {
            kind,
            code: code.to_string(),
            message: message.into(),
            retry_after_ms: if matches!(kind, ErrorKind::Retryable) {
                Some(100)
            } else {
                None
            },
            details_json: Some(details.to_string()),
        }
    }

    fn broker_post_bytes(
        url: &str,
        body: Vec<u8>,
        idempotency_key: Option<String>,
    ) -> Result<Value, HandlerError> {
        if body.len() > 65_536 {
            return Err(err_with_details(
                ErrorKind::ResourceExceeded,
                "HTTP_REQUEST_BODY_TOO_LARGE",
                format!(
                    "HTTP POST to '{url}' body {} bytes exceeds wasm-micro 65536-byte limit",
                    body.len()
                ),
                json!({ "url": url, "bytes": body.len(), "limitBytes": 65536 }),
            ));
        }

        let resp = host::http_invoke(&HttpRequest {
            method: "POST".to_string(),
            url: url.to_string(),
            headers: vec![HttpHeader {
                name: "content-type".to_string(),
                value: "application/json".to_string(),
            }],
            body,
            timeout_ms: Some(2500),
            idempotency_key,
            sign_rippflow_auth: false,
        })?;

        let text = String::from_utf8_lossy(&resp.body).into_owned();
        if resp.status >= 200 && resp.status < 300 {
            serde_json::from_str::<Value>(&text).map_err(|e| {
                err(
                    ErrorKind::Permanent,
                    "BROKER_INVALID_JSON",
                    format!("broker '{url}' returned invalid JSON: {e}"),
                )
            })
        } else if resp.status == 429 || resp.status >= 500 {
            Err(err_with_details(
                ErrorKind::Retryable,
                &format!("BROKER_HTTP_{}", resp.status),
                format!("transient broker error HTTP {} from '{url}': {text}", resp.status),
                json!({ "url": url, "status": resp.status, "body": text }),
            ))
        } else if resp.status == 403 {
            Err(err_with_details(
                ErrorKind::CapabilityDenied,
                "BROKER_HTTP_403",
                format!("broker denied access to '{url}': {text}"),
                json!({ "url": url, "status": resp.status }),
            ))
        } else {
            Err(err_with_details(
                ErrorKind::Permanent,
                &format!("BROKER_HTTP_{}", resp.status),
                format!("permanent broker error HTTP {} from '{url}': {text}", resp.status),
                json!({ "url": url, "status": resp.status, "body": text }),
            ))
        }
    }

    fn broker_post_json(
        url: &str,
        payload: &Value,
        idempotency_key: Option<String>,
    ) -> Result<Value, HandlerError> {
        let body = serde_json::to_vec(payload).map_err(|e| {
            err(
                ErrorKind::Permanent,
                "REQUEST_SERIALIZE_ERROR",
                format!("failed to serialize request body: {e}"),
            )
        })?;
        broker_post_bytes(url, body, idempotency_key)
    }

    fn read_dataset_text(broker_url: &str, rel_path: &str) -> Result<String, HandlerError> {
        let resp = broker_post_json(
            &format!("{broker_url}/v1/artifacts/read-text"),
            &json!({ "scope": "dataset", "relPath": rel_path }),
            None,
        )?;
        resp.get("content")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| {
                err(
                    ErrorKind::Permanent,
                    "ARTIFACT_CONTENT_MISSING",
                    format!("broker response for '{rel_path}' missing 'content' field"),
                )
            })
    }

    fn resolve_broker_url(payload: &Value, options: &Value) -> Result<String, HandlerError> {
        let raw = extract_config_str(payload, options, "brokerUrl")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                err(
                    ErrorKind::InvalidInput,
                    "MISSING_BROKER_URL",
                    "required configuration field 'brokerUrl' not found in payload or options",
                )
            })?;
        Ok(raw.trim_end_matches('/').to_string())
    }

    fn handle_establish_snapshot(
        ctx: &InvocationContext,
        payload: &Value,
        options: &Value,
    ) -> Result<HandlerOutcome, HandlerError> {
        let broker_url = resolve_broker_url(payload, options)?;
        let etl_dir = extract_config_str(payload, options, "etlDir")
            .unwrap_or("etl")
            .trim_matches('/')
            .to_string();
        let partition_count = extract_config_u64(payload, options, "partitionCount").unwrap_or(4);
        if partition_count == 0 || partition_count > 64 {
            return Err(err(
                ErrorKind::InvalidInput,
                "INVALID_PARTITION_COUNT",
                format!("partitionCount must be in 1..=64, got {partition_count}"),
            ));
        }
        let run_id = extract_config_str(payload, options, "runId")
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(ctx.metadata.execution_id.as_str())
            .to_string();
        let fail_partition_once = extract_config_str(payload, options, "failPartitionOnce")
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string);

        // HTTP Call 1 of 4: fetch immutable snapshot manifest
        let snapshot_rel = format!("{etl_dir}/snapshot.json");
        let snapshot_text = read_dataset_text(&broker_url, &snapshot_rel)?;
        let snap = validate_snapshot_json(&snapshot_text)
            .map_err(|msg| err(ErrorKind::InvalidInput, "INVALID_SNAPSHOT_MANIFEST", msg))?;

        let _ = host::emit_log(
            LogLevel::Info,
            "established immutable ETL snapshot",
            Some(
                &json!({
                    "stage": "establish-snapshot",
                    "snapshotId": snap.snapshot_id,
                    "batch": snap.batch,
                    "watermark": snap.watermark,
                    "ordersRaw": snap.orders_raw,
                    "ordersSha256": snap.orders_sha256,
                    "etlDir": etl_dir,
                    "partitionCount": partition_count,
                    "runId": run_id,
                })
                .to_string(),
            ),
        );

        let mut out = json!({
            "completedStage": "establish-snapshot",
            "brokerUrl": broker_url,
            "etlDir": etl_dir,
            "snapshotId": snap.snapshot_id,
            "batch": snap.batch,
            "watermark": snap.watermark,
            "ordersSha256": snap.orders_sha256,
            "ordersRaw": snap.orders_raw,
            "customersCount": snap.customers_count,
            "productsCount": snap.products_count,
            "customersTable": snap.customers_table,
            "productsTable": snap.products_table,
            "ordersTable": snap.orders_table,
            "partitionCount": partition_count,
            "runId": run_id,
        });
        if let Some(ref fpo) = fail_partition_once {
            out["failPartitionOnce"] = Value::String(fpo.clone());
        }

        Ok(HandlerOutcome {
            outcome: "completed".to_string(),
            output_pointer: Some(snapshot_rel),
            payload_json: Some(out.to_string()),
            context_mutations_json: None,
            async_continuation: None,
        })
    }

    fn handle_transform_partition(
        ctx: &InvocationContext,
        payload: &Value,
        options: &Value,
    ) -> Result<HandlerOutcome, HandlerError> {
        let broker_url = resolve_broker_url(payload, options)?;
        let etl_dir = extract_config_str(payload, options, "etlDir")
            .unwrap_or("etl")
            .trim_matches('/')
            .to_string();
        let snapshot_id = extract_config_str(payload, options, "snapshotId")
            .ok_or_else(|| err(ErrorKind::InvalidInput, "MISSING_SNAPSHOT_ID", "missing snapshotId"))?
            .to_string();
        let watermark = extract_config_str(payload, options, "watermark")
            .ok_or_else(|| err(ErrorKind::InvalidInput, "MISSING_WATERMARK", "missing watermark"))?
            .to_string();
        let orders_sha256 = extract_config_str(payload, options, "ordersSha256")
            .map(str::to_string);
        let orders_raw = extract_config_u64(payload, options, "ordersRaw")
            .ok_or_else(|| err(ErrorKind::InvalidInput, "MISSING_ORDERS_RAW", "missing ordersRaw"))?;
        let partition_count = extract_config_u64(payload, options, "partitionCount").unwrap_or(4) as usize;
        let run_id = extract_config_str(payload, options, "runId")
            .unwrap_or(ctx.metadata.execution_id.as_str())
            .to_string();
        let customers_table = extract_config_str(payload, options, "customersTable")
            .unwrap_or("customers.csv")
            .to_string();
        let products_table = extract_config_str(payload, options, "productsTable")
            .unwrap_or("products.csv")
            .to_string();
        let orders_table = extract_config_str(payload, options, "ordersTable")
            .unwrap_or("orders.jsonl")
            .to_string();

        let shard_name = ctx.metadata.shard.as_deref().unwrap_or("part-0");
        let shard_index = parse_shard_index(shard_name, partition_count)
            .map_err(|msg| err(ErrorKind::InvalidInput, "INVALID_SHARD_INDEX", msg))?;

        // Deterministic single-attempt fault injection hook for Scenario 5 (failed partition retry)
        if let Some(fail_target) = extract_config_str(payload, options, "failPartitionOnce") {
            if fail_target == shard_name && ctx.metadata.attempt == 1 {
                let _ = host::emit_log(
                    LogLevel::Warn,
                    "injected transient partition transformation failure on attempt 1",
                    Some(
                        &json!({
                            "stage": "transform-partition",
                            "snapshotId": snapshot_id,
                            "shard": shard_name,
                            "attempt": ctx.metadata.attempt,
                        })
                        .to_string(),
                    ),
                );
                return Err(err_with_details(
                    ErrorKind::Retryable,
                    "PARTITION_TRANSFORM_TRANSIENT_FAILURE",
                    format!(
                        "injected transient transformation failure on shard '{shard_name}' attempt 1"
                    ),
                    json!({ "shard": shard_name, "attempt": ctx.metadata.attempt }),
                ));
            }
        }

        // HTTP Calls 1, 2, 3 of 4: load dimension tables + orders snapshot
        let customers_csv = read_dataset_text(&broker_url, &format!("{etl_dir}/{customers_table}"))?;
        let products_csv = read_dataset_text(&broker_url, &format!("{etl_dir}/{products_table}"))?;
        let orders_jsonl = read_dataset_text(&broker_url, &format!("{etl_dir}/{orders_table}"))?;

        let customers = parse_customers_csv(&customers_csv)
            .map_err(|msg| err(ErrorKind::InvalidInput, "CUSTOMERS_CSV_INVALID", msg))?;
        let products = parse_products_csv(&products_csv)
            .map_err(|msg| err(ErrorKind::InvalidInput, "PRODUCTS_CSV_INVALID", msg))?;

        let part_out = transform_partition_orders(
            &snapshot_id,
            shard_name,
            shard_index,
            partition_count,
            orders_sha256.as_deref(),
            &customers,
            &products,
            &orders_jsonl,
        )
        .map_err(|msg| err(ErrorKind::Permanent, "PARTITION_TRANSFORM_ERROR", msg))?;

        let rel_path = format!("etl-partitions/{snapshot_id}/{shard_name}.json");
        let write_body = serde_json::to_vec(&json!({
            "relPath": rel_path,
            "data": part_out,
        }))
        .map_err(|e| err(ErrorKind::Permanent, "SERIALIZE_PARTITION_ERROR", e.to_string()))?;
        let partition_bytes = write_body.len();

        // HTTP Call 4 of 4: persist partitioned staging output
        let _ = broker_post_bytes(
            &format!("{broker_url}/v1/artifacts/write-json"),
            write_body,
            Some(format!("{run_id}:{snapshot_id}:{shard_name}")),
        )?;

        let valid_count = part_out.valid_rows.len() as u64;
        let quarantined_count = part_out.quarantined.len() as u64;

        let _ = host::emit_log(
            LogLevel::Info,
            "transformed and staged ETL partition",
            Some(
                &json!({
                    "stage": "transform-partition",
                    "snapshotId": snapshot_id,
                    "shard": shard_name,
                    "shardIndex": shard_index,
                    "attempt": ctx.metadata.attempt,
                    "rawRowsProcessed": part_out.raw_rows_processed,
                    "validCount": valid_count,
                    "quarantinedCount": quarantined_count,
                    "lateArrivalCount": part_out.late_arrival_count,
                    "schemaV1Count": part_out.schema_v1_count,
                    "schemaV2Count": part_out.schema_v2_count,
                    "partitionPayloadBytes": partition_bytes,
                })
                .to_string(),
            ),
        );

        let out = json!({
            "completedStage": "transform-partition",
            "brokerUrl": broker_url,
            "etlDir": etl_dir,
            "snapshotId": snapshot_id,
            "watermark": watermark,
            "ordersSha256": orders_sha256,
            "ordersRaw": orders_raw,
            "partitionCount": partition_count,
            "runId": run_id,
            "shard": shard_name,
            "shardIndex": shard_index,
            "rawRowsProcessed": part_out.raw_rows_processed,
            "validCount": valid_count,
            "quarantinedCount": quarantined_count,
            "lateArrivalCount": part_out.late_arrival_count,
            "schemaV1Count": part_out.schema_v1_count,
            "schemaV2Count": part_out.schema_v2_count,
            "partitionRelPath": rel_path,
        });

        Ok(HandlerOutcome {
            outcome: "completed".to_string(),
            output_pointer: Some(rel_path),
            payload_json: Some(out.to_string()),
            context_mutations_json: None,
            async_continuation: None,
        })
    }

    fn handle_reconcile_and_commit(
        ctx: &InvocationContext,
        payload: &Value,
        options: &Value,
    ) -> Result<HandlerOutcome, HandlerError> {
        let broker_url = resolve_broker_url(payload, options)?;
        let snapshot_id = extract_config_str(payload, options, "snapshotId")
            .ok_or_else(|| err(ErrorKind::InvalidInput, "MISSING_SNAPSHOT_ID", "missing snapshotId"))?
            .to_string();
        let watermark = extract_config_str(payload, options, "watermark")
            .ok_or_else(|| err(ErrorKind::InvalidInput, "MISSING_WATERMARK", "missing watermark"))?
            .to_string();
        let orders_raw = extract_config_u64(payload, options, "ordersRaw")
            .ok_or_else(|| err(ErrorKind::InvalidInput, "MISSING_ORDERS_RAW", "missing ordersRaw"))?;
        let partition_count = extract_config_u64(payload, options, "partitionCount").unwrap_or(4) as usize;
        let run_id = extract_config_str(payload, options, "runId")
            .unwrap_or(ctx.metadata.execution_id.as_str())
            .to_string();

        // HTTP Call 1 of 4: load all staged partition artifacts for this snapshot
        let list_resp = broker_post_json(
            &format!("{broker_url}/v1/artifacts/list-json"),
            &json!({ "relDir": format!("etl-partitions/{snapshot_id}") }),
            None,
        )?;
        let items = list_resp
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        // Deterministic merge, deduplication, exact accounting reconciliation & canonical digest
        let batch = reconcile_partitions(
            &snapshot_id,
            &watermark,
            partition_count,
            orders_raw,
            items,
        )
        .map_err(|msg| {
            let _ = host::emit_log(
                LogLevel::Error,
                "ETL reconciliation failed closed prior to destination commit",
                Some(&json!({ "snapshotId": snapshot_id, "error": msg }).to_string()),
            );
            err(ErrorKind::Permanent, "RECONCILIATION_FAILED", msg)
        })?;

        let commit_token = format!("{run_id}:{snapshot_id}");
        let built_commit =
            build_compact_commit_payload(&batch, &commit_token, MAX_SAFE_HTTP_REQUEST_BYTES)
                .map_err(|msg| err(ErrorKind::ResourceExceeded, "COMMIT_PAYLOAD_LIMIT", msg))?;
        let commit_payload_bytes = built_commit.body_bytes.len();
        let compaction_tier = built_commit.compaction_tier;

        // HTTP Call 2 of 4: fenced atomic commit & watermark advance in SQLite destination
        let commit_resp = broker_post_bytes(
            &format!("{broker_url}/v1/etl/commit"),
            built_commit.body_bytes,
            Some(commit_token.clone()),
        )?;
        let idempotent_replay = commit_resp
            .get("idempotentReplay")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let report_rel = format!("etl-reconciled/{snapshot_id}-report.json");
        let report_data = json!({
            "schemaVersion": 1,
            "snapshotId": batch.snapshot_id,
            "watermark": batch.watermark,
            "commitToken": commit_token,
            "runId": run_id,
            "partitionCount": batch.partition_count,
            "accounting": {
                "rawOrderRows": batch.raw_total,
                "uniqueValidOrders": batch.unique_orders.len(),
                "deduplicatedRows": batch.deduplicated_rows,
                "quarantinedOrders": batch.quarantined.len(),
                "exactBalanceVerified": true,
            },
            "metrics": {
                "totalRevenueCents": batch.total_revenue_cents,
                "lateArrivalCount": batch.late_arrival_count,
                "schemaV1Count": batch.schema_v1_count,
                "schemaV2Count": batch.schema_v2_count,
                "uniqueOrganizationsCount": batch.unique_organizations_count,
                "uniqueProductsCount": batch.product_rollups.len(),
            },
            "determinism": {
                "outputSha256": batch.output_sha256,
                "canonicalFormat": "MERIDIAN_ETL_CANONICAL_V1",
            },
            "commit": {
                "idempotentReplay": idempotent_replay,
                "commitPayloadBytes": commit_payload_bytes,
                "wireCompactionTier": compaction_tier,
                "wasmMicroRequestLimitBytes": 65536,
            },
            "productRollups": batch.product_rollups,
            "topOrganizationRollups": batch.top_organization_rollups,
            "quarantinedSummary": batch.quarantined.iter().map(|q| json!({
                "lineIndex": q.line_index,
                "reason": q.reason,
            })).collect::<Vec<_>>(),
        });

        // HTTP Call 3 of 4: write reconciled report artifact
        let _ = broker_post_json(
            &format!("{broker_url}/v1/artifacts/write-json"),
            &json!({
                "relPath": report_rel,
                "data": report_data,
            }),
            Some(format!("{run_id}:{snapshot_id}:report")),
        )?;

        let _ = host::emit_log(
            LogLevel::Info,
            "reconciled and committed ETL snapshot",
            Some(
                &json!({
                    "stage": "reconcile-and-commit",
                    "snapshotId": batch.snapshot_id,
                    "watermark": batch.watermark,
                    "uniqueValidOrders": batch.unique_orders.len(),
                    "deduplicatedRows": batch.deduplicated_rows,
                    "quarantinedOrders": batch.quarantined.len(),
                    "lateArrivalCount": batch.late_arrival_count,
                    "totalRevenueCents": batch.total_revenue_cents,
                    "outputSha256": batch.output_sha256,
                    "idempotentReplay": idempotent_replay,
                    "commitPayloadBytes": commit_payload_bytes,
                    "wireCompactionTier": compaction_tier,
                })
                .to_string(),
            ),
        );

        let out = json!({
            "completedStage": "reconcile-and-commit",
            "snapshotId": batch.snapshot_id,
            "watermark": batch.watermark,
            "runId": run_id,
            "partitionCount": batch.partition_count,
            "rawOrderRows": batch.raw_total,
            "uniqueValidOrders": batch.unique_orders.len(),
            "deduplicatedRows": batch.deduplicated_rows,
            "quarantinedOrders": batch.quarantined.len(),
            "lateArrivalCount": batch.late_arrival_count,
            "totalRevenueCents": batch.total_revenue_cents,
            "outputSha256": batch.output_sha256,
            "idempotentReplay": idempotent_replay,
            "commitPayloadBytes": commit_payload_bytes,
            "wireCompactionTier": compaction_tier,
            "reportPath": report_rel,
        });

        Ok(HandlerOutcome {
            outcome: "completed".to_string(),
            output_pointer: Some(report_rel),
            payload_json: Some(out.to_string()),
            context_mutations_json: None,
            async_continuation: None,
        })
    }

    impl Guest for EnterpriseEtlHandler {
        fn handle(ctx: InvocationContext) -> Result<HandlerOutcome, HandlerError> {
            let options: Value =
                serde_json::from_str(&ctx.options_json).unwrap_or_else(|_| json!({}));
            let payload: Value = ctx
                .payload_json
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_else(|| json!({}));

            // Prefer authoritative host phase name when it matches a known ETL stage,
            // falling back to explicit `options.stage` for direct `wasm test` harnesses.
            let stage = match ctx.metadata.phase.as_str() {
                "establish-snapshot" | "transform-partition" | "reconcile-and-commit" => {
                    ctx.metadata.phase.as_str()
                }
                _ => options
                    .get("stage")
                    .and_then(Value::as_str)
                    .unwrap_or(ctx.metadata.phase.as_str()),
            };

            match stage {
                "establish-snapshot" => handle_establish_snapshot(&ctx, &payload, &options),
                "transform-partition" => handle_transform_partition(&ctx, &payload, &options),
                "reconcile-and-commit" => handle_reconcile_and_commit(&ctx, &payload, &options),
                other => Err(err(
                    ErrorKind::InvalidInput,
                    "UNKNOWN_ETL_STAGE",
                    format!("unsupported ETL stage '{other}'"),
                )),
            }
        }
    }

    export!(EnterpriseEtlHandler);
}
