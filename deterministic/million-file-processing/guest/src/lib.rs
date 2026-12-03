//! Rippflow WASI 0.2 Component Model (`wasm32-wasip2`) guest handler for
//! Reference Application 02 — Million-File Processing Pipeline.
//!
//! Targets the frozen `rippflow:handler@1.0.0` (`world rippflow-handler`) contract inside the
//! strict `wasm-micro` sandbox (32 MiB linear memory, 50M fuel, 5 s timeout, <= 4 HTTP calls,
//! 64 KiB max HTTP request body, 256 KiB max HTTP response body, 0 preopens, 0 env vars).

pub mod pipeline;

#[cfg(target_arch = "wasm32")]
mod wasm_guest {
    use crate::pipeline::{
        build_batch_write_request_bytes, build_compact_summary, compute_partition_slice,
        process_manifest_items, reconcile_partition_summaries, DEFAULT_BATCH_SIZE,
    };
    use serde_json::{json, Value};
    use wasm_guest_common::{extract_config_str, extract_config_u64};

    wit_bindgen::generate!({
        path: "wit/rippflow-handler-1.0.0.wit",
        world: "rippflow-handler",
    });

    use exports::rippflow::handler::guest::Guest;
    use rippflow::handler::host;
    use rippflow::handler::types::{
        ErrorKind, HandlerError, HandlerOutcome, HttpHeader, HttpRequest, InvocationContext,
        LogLevel,
    };

    const BROKER_HTTP_TIMEOUT_MS: u32 = 2_500;
    const MAX_BATCH_READ_RESPONSE_BYTES: u64 = 180_000;

    fn make_error(kind: ErrorKind, code: &str, message: String) -> HandlerError {
        HandlerError {
            kind,
            code: code.to_string(),
            message,
            retry_after_ms: if matches!(kind, ErrorKind::Retryable) {
                Some(50)
            } else {
                None
            },
            details_json: None,
        }
    }

    fn broker_post_json(
        url: &str,
        body_bytes: Vec<u8>,
        idempotency_key: Option<String>,
    ) -> Result<Value, HandlerError> {
        let req = HttpRequest {
            method: "POST".to_string(),
            url: url.to_string(),
            headers: vec![HttpHeader {
                name: "content-type".to_string(),
                value: "application/json".to_string(),
            }],
            body: body_bytes,
            timeout_ms: Some(BROKER_HTTP_TIMEOUT_MS),
            idempotency_key,
            sign_rippflow_auth: false,
        };

        let resp = host::http_invoke(&req).map_err(|err| {
            if err.code == "WASM_GOVERNOR_HTTP_CONCURRENCY_EXCEEDED"
                || err.code == "WASM_GOVERNOR_ADMISSION_BACKPRESSURE"
            {
                HandlerError {
                    kind: ErrorKind::Retryable,
                    code: err.code,
                    message: err.message,
                    retry_after_ms: Some(25),
                    details_json: err.details_json,
                }
            } else {
                err
            }
        })?;
        if resp.status == 200 {
            serde_json::from_slice(&resp.body).map_err(|e| {
                make_error(
                    ErrorKind::Permanent,
                    "BROKER_INVALID_JSON_RESPONSE",
                    format!("failed to parse JSON response from '{url}': {e}"),
                )
            })
        } else {
            let preview = String::from_utf8_lossy(&resp.body);
            let snippet: String = preview.chars().take(240).collect();
            let kind = if resp.status == 429 || resp.status >= 500 {
                ErrorKind::Retryable
            } else {
                ErrorKind::Permanent
            };
            let code = if matches!(kind, ErrorKind::Retryable) {
                "BROKER_HTTP_RETRYABLE"
            } else {
                "BROKER_HTTP_ERROR"
            };
            Err(make_error(
                kind,
                code,
                format!("broker POST '{url}' returned HTTP {}: {snippet}", resp.status),
            ))
        }
    }

    fn require_broker_url<'a>(
        payload: &'a Value,
        options: &'a Value,
    ) -> Result<&'a str, HandlerError> {
        extract_config_str(payload, options, "brokerUrl")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                make_error(
                    ErrorKind::InvalidInput,
                    "MISSING_BROKER_URL",
                    "required configuration field 'brokerUrl' was not provided in input or upstream payload".into(),
                )
            })
    }

    fn handle_discover_and_partition(
        ctx: &InvocationContext,
        payload: &Value,
        options: &Value,
    ) -> Result<HandlerOutcome, HandlerError> {
        let broker_url = require_broker_url(payload, options)?.trim_end_matches('/');
        let manifest_rel =
            extract_config_str(payload, options, "manifestRel").unwrap_or("files/manifest.jsonl");
        let batch_size = extract_config_u64(payload, options, "batchSize")
            .unwrap_or(DEFAULT_BATCH_SIZE)
            .max(1);
        let run_id = extract_config_str(payload, options, "runId")
            .filter(|s| !s.is_empty())
            .unwrap_or(ctx.metadata.execution_id.as_str());
        let summary_dir =
            extract_config_str(payload, options, "summaryDir").unwrap_or("partition-summaries");

        // HTTP Call 1/1: probe manifest slice [0..1] to verify manifest readability and total count.
        let probe_body = serde_json::to_vec(&json!({
            "manifestRel": manifest_rel,
            "offset": 0,
            "limit": 1,
            "maxResponseBytes": 32_768
        }))
        .map_err(|e| make_error(ErrorKind::Permanent, "SERIALIZE_ERROR", e.to_string()))?;

        let probe_url = format!("{broker_url}/v1/artifacts/batch-read");
        let probe_resp = broker_post_json(&probe_url, probe_body, None)?;
        let total_manifest_entries = probe_resp
            .get("totalManifestEntries")
            .and_then(Value::as_u64)
            .unwrap_or(0);

        if total_manifest_entries == 0 {
            return Err(make_error(
                ErrorKind::InvalidInput,
                "EMPTY_MANIFEST",
                format!("manifest '{manifest_rel}' contains zero entries"),
            ));
        }

        let planned_partitions = total_manifest_entries.div_ceil(batch_size);

        let _ = host::emit_log(
            LogLevel::Info,
            "discovered manifest and planned deterministic partitions",
            Some(
                &json!({
                    "runId": run_id,
                    "manifestRel": manifest_rel,
                    "totalManifestEntries": total_manifest_entries,
                    "batchSize": batch_size,
                    "plannedPartitions": planned_partitions
                })
                .to_string(),
            ),
        );

        Ok(HandlerOutcome {
            outcome: "completed".to_string(),
            output_pointer: None,
            payload_json: Some(
                json!({
                    "brokerUrl": broker_url,
                    "manifestRel": manifest_rel,
                    "batchSize": batch_size,
                    "totalManifestEntries": total_manifest_entries,
                    "plannedPartitions": planned_partitions,
                    "runId": run_id,
                    "summaryDir": summary_dir
                })
                .to_string(),
            ),
            context_mutations_json: None,
            async_continuation: None,
        })
    }

    fn handle_process_partition(
        ctx: &InvocationContext,
        payload: &Value,
        options: &Value,
    ) -> Result<HandlerOutcome, HandlerError> {
        let broker_url = require_broker_url(payload, options)?.trim_end_matches('/');
        let manifest_rel =
            extract_config_str(payload, options, "manifestRel").unwrap_or("files/manifest.jsonl");
        let batch_size = extract_config_u64(payload, options, "batchSize")
            .unwrap_or(DEFAULT_BATCH_SIZE)
            .max(1);
        let run_id = extract_config_str(payload, options, "runId")
            .filter(|s| !s.is_empty())
            .unwrap_or(ctx.metadata.execution_id.as_str());
        let summary_dir =
            extract_config_str(payload, options, "summaryDir").unwrap_or("partition-summaries");
        let propagated_total =
            extract_config_u64(payload, options, "totalManifestEntries").unwrap_or(0);

        let partition_id = ctx
            .metadata
            .shard
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "__root__")
            .or_else(|| extract_config_str(payload, options, "partitionId"))
            .unwrap_or("p000");

        let (offset, limit) = compute_partition_slice(partition_id, batch_size);

        // HTTP Call 1/3: read bounded manifest slice and file contents from host artifact broker.
        let read_body = serde_json::to_vec(&json!({
            "manifestRel": manifest_rel,
            "offset": offset,
            "limit": limit,
            "maxResponseBytes": MAX_BATCH_READ_RESPONSE_BYTES
        }))
        .map_err(|e| make_error(ErrorKind::Permanent, "SERIALIZE_ERROR", e.to_string()))?;

        let read_url = format!("{broker_url}/v1/artifacts/batch-read");
        let read_resp = broker_post_json(&read_url, read_body, None)?;

        let total_manifest_entries = read_resp
            .get("totalManifestEntries")
            .and_then(Value::as_u64)
            .filter(|&n| n > 0)
            .unwrap_or(propagated_total);

        let items = read_resp
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        // Pure deterministic validation, canonical normalization, SHA-256 checksum & MSR1 RLE
        // compression executed entirely inside WASM linear memory.
        let batch = process_manifest_items(&items);

        let (idempotency_key, write_bytes) =
            build_batch_write_request_bytes(run_id, partition_id, offset, &batch).map_err(|e| {
                make_error(ErrorKind::ResourceExceeded, "BATCH_WRITE_PAYLOAD_LIMIT", e)
            })?;

        // HTTP Call 2/3: idempotent atomic commit of .msz outputs + full partition summary.
        let write_url = format!("{broker_url}/v1/artifacts/batch-write");
        let write_resp = broker_post_json(&write_url, write_bytes, Some(idempotency_key))?;
        let idempotent_replay = write_resp
            .get("idempotentReplay")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        // HTTP Call 3/3: write compact partition summary (without base64 payloads) so 100+ shard
        // fan-in reconciliation stays well inside wasm-micro's 256 KiB single HTTP response cap.
        let compact_summary = build_compact_summary(run_id, partition_id, offset, &batch);
        let compact_body = serde_json::to_vec(&json!({
            "relPath": format!("compact-summaries/{partition_id}.json"),
            "data": compact_summary
        }))
        .map_err(|e| make_error(ErrorKind::Permanent, "SERIALIZE_ERROR", e.to_string()))?;
        let write_json_url = format!("{broker_url}/v1/artifacts/write-json");
        let _ = broker_post_json(&write_json_url, compact_body, None)?;

        let _ = host::emit_log(
            LogLevel::Info,
            "processed and committed partition batch",
            Some(
                &json!({
                    "runId": run_id,
                    "partitionId": partition_id,
                    "offset": offset,
                    "totalInPartition": batch.total_in_partition,
                    "completedCount": batch.completed_count,
                    "failedCount": batch.failed_count,
                    "excludedCount": batch.excluded_count,
                    "idempotentReplay": idempotent_replay,
                    "attempt": ctx.metadata.attempt
                })
                .to_string(),
            ),
        );

        Ok(HandlerOutcome {
            outcome: "completed".to_string(),
            output_pointer: None,
            payload_json: Some(
                json!({
                    "brokerUrl": broker_url,
                    "manifestRel": manifest_rel,
                    "runId": run_id,
                    "totalManifestEntries": total_manifest_entries,
                    "batchSize": batch_size,
                    "summaryDir": summary_dir,
                    "partitionId": partition_id,
                    "completedCount": batch.completed_count,
                    "failedCount": batch.failed_count,
                    "excludedCount": batch.excluded_count,
                    "idempotentReplay": idempotent_replay
                })
                .to_string(),
            ),
            context_mutations_json: None,
            async_continuation: None,
        })
    }

    fn handle_reconcile_manifest(
        ctx: &InvocationContext,
        payload: &Value,
        options: &Value,
    ) -> Result<HandlerOutcome, HandlerError> {
        let broker_url = require_broker_url(payload, options)?.trim_end_matches('/');
        let run_id = extract_config_str(payload, options, "runId")
            .filter(|s| !s.is_empty())
            .unwrap_or(ctx.metadata.execution_id.as_str());
        let expected_total = extract_config_u64(payload, options, "totalManifestEntries")
            .or_else(|| extract_config_u64(payload, options, "expectedTotal"))
            .unwrap_or(0);
        let requested_summary_dir =
            extract_config_str(payload, options, "summaryDir").unwrap_or("partition-summaries");

        let list_url = format!("{broker_url}/v1/artifacts/list-json");
        let list_body = serde_json::to_vec(&json!({ "relDir": requested_summary_dir }))
            .map_err(|e| make_error(ErrorKind::Permanent, "SERIALIZE_ERROR", e.to_string()))?;

        // HTTP Call 1/2 (or 1/3 if 100+ shards exceed 256 KiB full-summary HTTP response limit):
        let (list_resp, effective_source) = match broker_post_json(&list_url, list_body, None) {
            Ok(resp) => (resp, requested_summary_dir.to_string()),
            Err(err)
                if matches!(err.kind, ErrorKind::ResourceExceeded)
                    && requested_summary_dir == "partition-summaries" =>
            {
                let _ = host::emit_log(
                    LogLevel::Info,
                    "partition-summaries exceeded 256 KiB wasm-micro HTTP response cap; switching to compact-summaries",
                    Some(&json!({ "runId": run_id, "fallbackDir": "compact-summaries" }).to_string()),
                );
                let compact_body = serde_json::to_vec(&json!({ "relDir": "compact-summaries" }))
                    .map_err(|e| {
                        make_error(ErrorKind::Permanent, "SERIALIZE_ERROR", e.to_string())
                    })?;
                let resp = broker_post_json(&list_url, compact_body, None)?;
                (resp, "compact-summaries".to_string())
            }
            Err(err) => return Err(err),
        };

        let summaries = list_resp
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let completion_manifest = reconcile_partition_summaries(
            &summaries,
            expected_total,
            run_id,
            &effective_source,
        )
        .map_err(|fail| make_error(ErrorKind::Permanent, fail.code, fail.message))?;

        // HTTP Call 2/2 (or 3/3): atomically write completion-manifest.json via host broker.
        let write_manifest_url = format!("{broker_url}/v1/artifacts/write-json");
        let write_manifest_body = serde_json::to_vec(&json!({
            "relPath": "completion-manifest.json",
            "data": completion_manifest
        }))
        .map_err(|e| make_error(ErrorKind::Permanent, "SERIALIZE_ERROR", e.to_string()))?;
        let write_resp = broker_post_json(&write_manifest_url, write_manifest_body, None)?;

        let _ = host::emit_log(
            LogLevel::Info,
            "reconciled all partitions and published completion-manifest.json",
            Some(
                &json!({
                    "runId": run_id,
                    "totalInputs": completion_manifest["totalInputs"],
                    "completedCount": completion_manifest["completedCount"],
                    "failedCount": completion_manifest["failedCount"],
                    "excludedCount": completion_manifest["excludedCount"],
                    "partitionsProcessed": completion_manifest["partitionsProcessed"],
                    "summarySource": effective_source,
                    "reconciliationDigestSha256": completion_manifest["reconciliationDigestSha256"]
                })
                .to_string(),
            ),
        );

        Ok(HandlerOutcome {
            outcome: "completed".to_string(),
            output_pointer: Some("completion-manifest.json".to_string()),
            payload_json: Some(
                json!({
                    "runId": run_id,
                    "totalInputs": completion_manifest["totalInputs"],
                    "completedCount": completion_manifest["completedCount"],
                    "failedCount": completion_manifest["failedCount"],
                    "excludedCount": completion_manifest["excludedCount"],
                    "partitionsProcessed": completion_manifest["partitionsProcessed"],
                    "summarySource": effective_source,
                    "duplicateFileIds": completion_manifest["duplicateFileIds"],
                    "reconciled": true,
                    "reconciliationDigestSha256": completion_manifest["reconciliationDigestSha256"],
                    "completionManifestSha256": write_resp["sha256"]
                })
                .to_string(),
            ),
            context_mutations_json: None,
            async_continuation: None,
        })
    }

    struct Handler;

    impl Guest for Handler {
        fn handle(ctx: InvocationContext) -> Result<HandlerOutcome, HandlerError> {
            let options: Value =
                serde_json::from_str(&ctx.options_json).unwrap_or_else(|_| json!({}));
            let payload: Value = ctx
                .payload_json
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_else(|| json!({}));

            let stage = options
                .get("stage")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(ctx.metadata.phase.as_str());

            match stage {
                "discover-and-partition" => handle_discover_and_partition(&ctx, &payload, &options),
                "process-partition" => handle_process_partition(&ctx, &payload, &options),
                "reconcile-manifest" => handle_reconcile_manifest(&ctx, &payload, &options),
                other => Err(make_error(
                    ErrorKind::InvalidInput,
                    "UNKNOWN_STAGE",
                    format!("unsupported million-file-processing stage '{other}'"),
                )),
            }
        }
    }

    export!(Handler);
}
