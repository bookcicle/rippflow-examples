//! Pure-Rust deterministic batch processing and reconciliation logic for App 02
//! (Million-File Processing Pipeline).
//!
//! Zero filesystem, environment variable, or raw socket usage — executes identically inside
//! `wasm32-wasip2` (`wasm-micro`) and native host unit tests.

use serde_json::{json, Value};
use std::collections::BTreeSet;
use wasm_guest_common::{base64_decode, base64_encode, normalize_and_compress_deterministic, sha256_hex};

/// Conservative ceiling below `wasm-micro`'s 65,536-byte `max_external_http_request_bytes`.
pub const MAX_BATCH_WRITE_REQUEST_BYTES: usize = 62_000;

/// Default files per partition shard (`10` keeps 100 Smoke files = 10 shards and 1,000 Small
/// files = 100 shards while keeping every `batch-write` body ~8–15 KiB << 64 KiB).
pub const DEFAULT_BATCH_SIZE: u64 = 10;

/// Result of deterministically validating, normalizing, and compressing one manifest slice.
#[derive(Debug, Clone)]
pub struct PartitionBatchResult {
    pub total_in_partition: u64,
    pub completed_count: u64,
    pub failed_count: u64,
    pub excluded_count: u64,
    pub records: Vec<Value>,
    pub file_ids: Vec<String>,
    pub partition_digest_sha256: String,
}

/// Structured fail-closed reconciliation error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileFailure {
    pub code: &'static str,
    pub message: String,
}

/// Parses a zero-based partition index from Rippflow shard identifiers such as:
/// - `"p000"` -> `0`, `"p009"` -> `9`, `"p099"` -> `99`
/// - `"shard-12"` / `"s04"` / `"7"` -> `12` / `4` / `7`
/// - `"a"` -> `0`, `"b"` -> `1` (default `rippflow dev` shards)
/// - `"default"` / `"__root__"` -> `0`
pub fn parse_partition_index(shard: &str) -> u64 {
    let trimmed = shard.trim();
    if trimmed.is_empty() {
        return 0;
    }
    let trailing_digits: String = trimmed
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if !trailing_digits.is_empty() {
        if let Ok(idx) = trailing_digits.parse::<u64>() {
            return idx;
        }
    }
    if trimmed.len() == 1 {
        let b = trimmed.as_bytes()[0].to_ascii_lowercase();
        if b.is_ascii_lowercase() {
            return (b - b'a') as u64;
        }
    }
    0
}

/// Computes `(offset, limit)` into `files/manifest.jsonl` for a partition shard.
pub fn compute_partition_slice(shard: &str, batch_size: u64) -> (u64, u64) {
    let limit = batch_size.max(1);
    let idx = parse_partition_index(shard);
    (idx.saturating_mul(limit), limit)
}

/// Processes every manifest item in a partition slice entirely inside WASM memory.
///
/// Disposition rules (matching Meridian Scientific ground truth):
/// 1. `defectKind == "diagnostic_log_excluded_policy"` -> `"excluded"`
/// 2. `!exists` or missing `contentBase64` -> `"failed"` (`reason: "missing_input"`)
/// 3. Base64 decode + `normalize_and_compress_deterministic(format, &raw_bytes)`:
///    - `Ok(compressed)` -> `"completed"` with raw/compressed SHA-256 and `compressedBase64`
///    - `Err(reason)` -> `"failed"` with explicit `reason`
pub fn process_manifest_items(items: &[Value]) -> PartitionBatchResult {
    let mut completed_count = 0u64;
    let mut failed_count = 0u64;
    let mut excluded_count = 0u64;
    let mut records = Vec::with_capacity(items.len());
    let mut file_ids = Vec::with_capacity(items.len());
    let mut digest_entries: Vec<String> = Vec::with_capacity(items.len());

    for item in items {
        let file_id = item
            .get("fileId")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let format = item
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("txt");
        let exists = item.get("exists").and_then(Value::as_bool).unwrap_or(false);
        let defect_kind = item.get("defectKind").and_then(Value::as_str);
        let content_b64 = item.get("contentBase64").and_then(Value::as_str);

        file_ids.push(file_id.clone());

        if defect_kind == Some("diagnostic_log_excluded_policy") {
            excluded_count += 1;
            digest_entries.push(format!("{file_id}|excluded|diagnostic_log_excluded_policy"));
            records.push(json!({
                "fileId": file_id,
                "format": format,
                "disposition": "excluded",
                "reason": "diagnostic_log_excluded_policy"
            }));
            continue;
        }

        if !exists || content_b64.is_none() {
            failed_count += 1;
            digest_entries.push(format!("{file_id}|failed|missing_input"));
            records.push(json!({
                "fileId": file_id,
                "format": format,
                "disposition": "failed",
                "reason": "missing_input"
            }));
            continue;
        }

        let b64 = content_b64.unwrap_or("");
        match base64_decode(b64) {
            Err(reason) => {
                failed_count += 1;
                digest_entries.push(format!("{file_id}|failed|{reason}"));
                records.push(json!({
                    "fileId": file_id,
                    "format": format,
                    "disposition": "failed",
                    "reason": reason
                }));
            }
            Ok(raw_bytes) => match normalize_and_compress_deterministic(format, &raw_bytes) {
                Ok(compressed) => {
                    completed_count += 1;
                    let raw_sha256 = sha256_hex(&raw_bytes);
                    let compressed_sha256 = sha256_hex(&compressed);
                    let compressed_b64 = base64_encode(&compressed);
                    digest_entries.push(format!(
                        "{file_id}|completed|{raw_sha256}|{compressed_sha256}"
                    ));
                    records.push(json!({
                        "fileId": file_id,
                        "format": format,
                        "disposition": "completed",
                        "rawBytes": raw_bytes.len(),
                        "compressedBytes": compressed.len(),
                        "rawSha256": raw_sha256,
                        "compressedSha256": compressed_sha256,
                        "compressedBase64": compressed_b64
                    }));
                }
                Err(reason) => {
                    failed_count += 1;
                    digest_entries.push(format!("{file_id}|failed|{reason}"));
                    records.push(json!({
                        "fileId": file_id,
                        "format": format,
                        "disposition": "failed",
                        "reason": reason
                    }));
                }
            },
        }
    }

    digest_entries.sort();
    let partition_digest_sha256 = sha256_hex(digest_entries.join("\n").as_bytes());
    let total_in_partition = completed_count + failed_count + excluded_count;

    PartitionBatchResult {
        total_in_partition,
        completed_count,
        failed_count,
        excluded_count,
        records,
        file_ids,
        partition_digest_sha256,
    }
}

/// Builds the compact JSON body for `POST /v1/artifacts/batch-write` and verifies it stays
/// strictly inside `wasm-micro`'s 64 KiB outbound HTTP request ceiling.
pub fn build_batch_write_request_bytes(
    run_id: &str,
    partition_id: &str,
    offset: u64,
    batch: &PartitionBatchResult,
) -> Result<(String, Vec<u8>), String> {
    let idempotency_key = format!("{run_id}:{partition_id}");
    let body_val = json!({
        "idempotencyKey": idempotency_key,
        "runId": run_id,
        "partitionId": partition_id,
        "offset": offset,
        "totalInPartition": batch.total_in_partition,
        "completedCount": batch.completed_count,
        "failedCount": batch.failed_count,
        "excludedCount": batch.excluded_count,
        "partitionDigestSha256": batch.partition_digest_sha256,
        "records": batch.records,
    });
    let bytes = serde_json::to_vec(&body_val).map_err(|e| format!("serialize batch-write: {e}"))?;
    if bytes.len() > MAX_BATCH_WRITE_REQUEST_BYTES {
        return Err(format!(
            "batch-write payload ({} bytes) exceeds safe wasm-micro cap ({} bytes); reduce batchSize",
            bytes.len(),
            MAX_BATCH_WRITE_REQUEST_BYTES
        ));
    }
    Ok((idempotency_key, bytes))
}

/// Builds a compact partition summary without `compressedBase64` (~280 bytes per partition)
/// so fan-in reconciliation over 100+ shards stays well inside `wasm-micro`'s 256 KiB HTTP
/// response ceiling while retaining exact per-file IDs and content digests.
pub fn build_compact_summary(
    run_id: &str,
    partition_id: &str,
    offset: u64,
    batch: &PartitionBatchResult,
) -> Value {
    json!({
        "runId": run_id,
        "partitionId": partition_id,
        "offset": offset,
        "totalInPartition": batch.total_in_partition,
        "completedCount": batch.completed_count,
        "failedCount": batch.failed_count,
        "excludedCount": batch.excluded_count,
        "partitionDigestSha256": batch.partition_digest_sha256,
        "fileIds": batch.file_ids,
    })
}

/// Deterministically reconciles all partition summaries, detects duplicate `fileId`s or count
/// mismatches, and produces the canonical `completion-manifest.json` payload.
pub fn reconcile_partition_summaries(
    summaries: &[Value],
    expected_total: u64,
    run_id: &str,
    summary_source: &str,
) -> Result<Value, ReconcileFailure> {
    if summaries.is_empty() {
        return Err(ReconcileFailure {
            code: "RECONCILIATION_MISMATCH",
            message: format!(
                "zero partition summaries found in '{summary_source}' (expectedTotal={expected_total})"
            ),
        });
    }

    let mut ordered: Vec<(String, &Value)> = summaries
        .iter()
        .map(|s| {
            let pid = s
                .get("partitionId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            (pid, s)
        })
        .collect();
    ordered.sort_by(|a, b| a.0.cmp(&b.0));

    let mut seen_partitions = BTreeSet::new();
    let mut seen_file_ids = BTreeSet::new();
    let mut duplicate_file_ids: Vec<String> = Vec::new();
    let mut total_inputs = 0u64;
    let mut completed_count = 0u64;
    let mut failed_count = 0u64;
    let mut excluded_count = 0u64;
    let mut digest_lines = Vec::with_capacity(ordered.len());

    for (partition_id, summary) in &ordered {
        if partition_id.is_empty() {
            return Err(ReconcileFailure {
                code: "RECONCILIATION_MISMATCH",
                message: "partition summary is missing required 'partitionId'".into(),
            });
        }
        if !seen_partitions.insert(partition_id.clone()) {
            return Err(ReconcileFailure {
                code: "RECONCILIATION_DUPLICATE_PARTITION",
                message: format!("duplicate partition summary detected for '{partition_id}'"),
            });
        }

        let p_total = summary
            .get("totalInPartition")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let p_completed = summary
            .get("completedCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let p_failed = summary
            .get("failedCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let p_excluded = summary
            .get("excludedCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let p_digest = summary
            .get("partitionDigestSha256")
            .and_then(Value::as_str)
            .unwrap_or("");

        if p_completed + p_failed + p_excluded != p_total {
            return Err(ReconcileFailure {
                code: "RECONCILIATION_MISMATCH",
                message: format!(
                    "partition '{partition_id}' internal accounting mismatch: {p_completed} + {p_failed} + {p_excluded} != {p_total}"
                ),
            });
        }

        let mut partition_file_ids: Vec<String> = Vec::new();
        if let Some(records) = summary.get("records").and_then(Value::as_array) {
            for rec in records {
                if let Some(fid) = rec.get("fileId").and_then(Value::as_str) {
                    partition_file_ids.push(fid.to_string());
                }
            }
        } else if let Some(ids) = summary.get("fileIds").and_then(Value::as_array) {
            for id_val in ids {
                if let Some(fid) = id_val.as_str() {
                    partition_file_ids.push(fid.to_string());
                }
            }
        }

        if partition_file_ids.len() as u64 != p_total {
            return Err(ReconcileFailure {
                code: "RECONCILIATION_MISMATCH",
                message: format!(
                    "partition '{partition_id}' record count {} != declared totalInPartition {p_total}",
                    partition_file_ids.len()
                ),
            });
        }

        for fid in partition_file_ids {
            if !seen_file_ids.insert(fid.clone()) {
                duplicate_file_ids.push(fid);
            }
        }

        total_inputs += p_total;
        completed_count += p_completed;
        failed_count += p_failed;
        excluded_count += p_excluded;
        digest_lines.push(format!(
            "{partition_id}|{p_total}|{p_completed}|{p_failed}|{p_excluded}|{p_digest}"
        ));
    }

    if !duplicate_file_ids.is_empty() {
        duplicate_file_ids.sort();
        return Err(ReconcileFailure {
            code: "RECONCILIATION_DUPLICATE_FILES",
            message: format!(
                "detected {} duplicate fileId(s) across partitions: {:?}",
                duplicate_file_ids.len(),
                duplicate_file_ids
            ),
        });
    }

    if completed_count + failed_count + excluded_count != total_inputs {
        return Err(ReconcileFailure {
            code: "RECONCILIATION_MISMATCH",
            message: format!(
                "aggregate accounting mismatch: {completed_count} + {failed_count} + {excluded_count} != {total_inputs}"
            ),
        });
    }

    if expected_total > 0 && total_inputs != expected_total {
        return Err(ReconcileFailure {
            code: "RECONCILIATION_MISMATCH",
            message: format!(
                "reconciled totalInputs ({total_inputs}) != expectedTotal ({expected_total}) across {} partition(s)",
                ordered.len()
            ),
        });
    }

    let reconciliation_digest_sha256 = sha256_hex(digest_lines.join("\n").as_bytes());

    Ok(json!({
        "schemaVersion": 1,
        "runId": run_id,
        "totalInputs": total_inputs,
        "completedCount": completed_count,
        "failedCount": failed_count,
        "excludedCount": excluded_count,
        "partitionsProcessed": ordered.len(),
        "summarySource": summary_source,
        "duplicateFileIds": duplicate_file_ids,
        "reconciled": true,
        "reconciliationDigestSha256": reconciliation_digest_sha256
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_partition_indices_across_naming_conventions() {
        assert_eq!(parse_partition_index("p000"), 0);
        assert_eq!(parse_partition_index("p009"), 9);
        assert_eq!(parse_partition_index("p099"), 99);
        assert_eq!(parse_partition_index("shard-012"), 12);
        assert_eq!(parse_partition_index("42"), 42);
        assert_eq!(parse_partition_index("a"), 0);
        assert_eq!(parse_partition_index("b"), 1);
        assert_eq!(parse_partition_index("default"), 0);
        assert_eq!(parse_partition_index(""), 0);
    }

    #[test]
    fn computes_deterministic_partition_slice_bounds() {
        assert_eq!(compute_partition_slice("p000", 10), (0, 10));
        assert_eq!(compute_partition_slice("p005", 10), (50, 10));
        assert_eq!(compute_partition_slice("p099", 10), (990, 10));
        assert_eq!(compute_partition_slice("p002", 0), (2, 1));
    }

    #[test]
    fn processes_valid_missing_corrupt_and_excluded_items_deterministically() {
        let valid_json = br#"{"b":2,"a":1}"#;
        let corrupt = b"CORRUPT_MERIDIAN_FRAME::MSF-002::BAD";
        let log_bytes = b"2026-11-15 INFO ok\n";

        let items = vec![
            json!({
                "fileId": "MSF-000",
                "format": "json",
                "exists": true,
                "contentBase64": base64_encode(valid_json),
                "defectKind": null
            }),
            json!({
                "fileId": "MSF-001",
                "format": "csv",
                "exists": false,
                "contentBase64": null,
                "defectKind": "missing_input"
            }),
            json!({
                "fileId": "MSF-002",
                "format": "json",
                "exists": true,
                "contentBase64": base64_encode(corrupt),
                "defectKind": "corrupt_payload"
            }),
            json!({
                "fileId": "MSF-003",
                "format": "log",
                "exists": true,
                "contentBase64": base64_encode(log_bytes),
                "defectKind": "diagnostic_log_excluded_policy"
            }),
        ];

        let res = process_manifest_items(&items);
        assert_eq!(res.total_in_partition, 4);
        assert_eq!(res.completed_count, 1);
        assert_eq!(res.failed_count, 2);
        assert_eq!(res.excluded_count, 1);
        assert_eq!(res.records[0]["disposition"], "completed");
        assert!(res.records[0]["compressedBase64"].as_str().is_some());
        assert_eq!(res.records[1]["disposition"], "failed");
        assert_eq!(res.records[1]["reason"], "missing_input");
        assert!(res.records[1].get("compressedBase64").is_none());
        assert_eq!(res.records[2]["disposition"], "failed");
        assert!(res.records[2]["reason"]
            .as_str()
            .unwrap()
            .contains("CORRUPT_INPUT_FRAME"));
        assert_eq!(res.records[3]["disposition"], "excluded");

        // Verify batch-write serialization stays compact & idempotent key matches format
        let (key, bytes) = build_batch_write_request_bytes("run-1", "p000", 0, &res).unwrap();
        assert_eq!(key, "run-1:p000");
        assert!(bytes.len() < MAX_BATCH_WRITE_REQUEST_BYTES);

        // Verify compact summary omits compressedBase64
        let compact = build_compact_summary("run-1", "p000", 0, &res);
        assert!(!compact.to_string().contains("compressedBase64"));
        assert_eq!(compact["fileIds"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn reconciles_summaries_and_fails_closed_on_mismatch_or_duplicates() {
        let p0 = json!({
            "partitionId": "p000",
            "totalInPartition": 2,
            "completedCount": 2,
            "failedCount": 0,
            "excludedCount": 0,
            "partitionDigestSha256": "aaa",
            "records": [{"fileId": "F-1"}, {"fileId": "F-2"}]
        });
        let p1 = json!({
            "partitionId": "p001",
            "totalInPartition": 2,
            "completedCount": 1,
            "failedCount": 1,
            "excludedCount": 0,
            "partitionDigestSha256": "bbb",
            "fileIds": ["F-3", "F-4"]
        });

        // Order-independent deterministic digest
        let m1 = reconcile_partition_summaries(
            &[p0.clone(), p1.clone()],
            4,
            "run-a",
            "partition-summaries",
        )
        .unwrap();
        let m2 = reconcile_partition_summaries(
            &[p1.clone(), p0.clone()],
            4,
            "run-b",
            "partition-summaries",
        )
        .unwrap();
        assert_eq!(m1["totalInputs"], 4);
        assert_eq!(m1["completedCount"], 3);
        assert_eq!(m1["failedCount"], 1);
        assert_eq!(m1["excludedCount"], 0);
        assert_eq!(m1["reconciled"], true);
        assert_eq!(
            m1["reconciliationDigestSha256"],
            m2["reconciliationDigestSha256"]
        );

        // Missing partition fails closed with RECONCILIATION_MISMATCH
        let err = reconcile_partition_summaries(&[p0.clone()], 4, "run-a", "partition-summaries")
            .unwrap_err();
        assert_eq!(err.code, "RECONCILIATION_MISMATCH");

        // Duplicate fileId across partitions fails closed
        let dup = json!({
            "partitionId": "p001",
            "totalInPartition": 2,
            "completedCount": 2,
            "failedCount": 0,
            "excludedCount": 0,
            "partitionDigestSha256": "ccc",
            "fileIds": ["F-2", "F-3"]
        });
        let dup_err = reconcile_partition_summaries(&[p0, dup], 4, "run-a", "partition-summaries")
            .unwrap_err();
        assert_eq!(dup_err.code, "RECONCILIATION_DUPLICATE_FILES");
    }
}
