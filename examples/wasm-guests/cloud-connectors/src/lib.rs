//! WASI 0.2 Rust WASM Handler for `examples/scoped-iam` and `examples/s3-pipeline`.
//!
//! Security Invariants:
//! - ZERO embedded AWS credentials, ZERO `boto3`/SDK secrets, ZERO environment variables.
//! - `orders.mutate` runs 100% air-gapped (`httpOutbound.enabled: false`), enriching line items,
//!   computing basis-point tax (`taxRateBps`), and emitting a canonical SHA-256 content digest.
//! - `orders.read`, `s3.pull`, and `s3.push` either delegate I/O through an allowlisted
//!   host-mediated capability proxy (`host::http_invoke` to `proxyUrl` / `brokerUrl`) or execute
//!   deterministically on synthetic local fixtures when no proxy URL is configured.

use serde_json::{json, Value};
use wasm_guest_common::{canonicalize_json, extract_config_str, extract_config_val, sha256_hex};

#[derive(Debug, Clone, PartialEq)]
pub struct ConnectorError {
    pub code: String,
    pub message: String,
}

pub fn mutate_order_record(
    shard: &str,
    options: &Value,
    payload: &Value,
) -> Result<Value, ConnectorError> {
    let record = payload.get("record").cloned().unwrap_or_else(|| {
        json!({
            "orderId": shard,
            "items": [
                {"sku": "MS-CALIB-01", "qty": 2, "unitPriceCents": 12500},
                {"sku": "MS-SENSOR-09", "qty": 1, "unitPriceCents": 5000}
            ]
        })
    });
    let tax_rate_bps = extract_config_val(payload, options, "taxRateBps")
        .and_then(Value::as_u64)
        .unwrap_or(825);
    let currency = extract_config_str(payload, options, "currency").unwrap_or_else(|| "USD".into());

    let items = record
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| ConnectorError {
            code: "INVALID_ORDER_RECORD".to_string(),
            message: "record.items must be an array".to_string(),
        })?;

    let mut subtotal_cents: u64 = 0;
    for item in items {
        let qty = item.get("qty").and_then(Value::as_u64).unwrap_or(0);
        let unit = item
            .get("unitPriceCents")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        subtotal_cents = subtotal_cents.saturating_add(qty.saturating_mul(unit));
    }
    let tax_cents = (subtotal_cents.saturating_mul(tax_rate_bps) + 5_000) / 10_000;
    let total_cents = subtotal_cents.saturating_add(tax_cents);

    let enriched = json!({
        "orderId": record.get("orderId").and_then(Value::as_str).unwrap_or(shard),
        "currency": currency,
        "taxRateBps": tax_rate_bps,
        "items": items,
        "subtotalCents": subtotal_cents,
        "taxCents": tax_cents,
        "totalCents": total_cents,
    });
    let canonical = canonicalize_json(enriched.clone()).to_string();
    let digest = sha256_hex(canonical.as_bytes());

    Ok(json!({
        "shard": shard,
        "bucket": extract_config_str(payload, options, "bucket").unwrap_or_else(|| "app-orders".into()),
        "enriched": enriched,
        "contentSha256": digest,
        "embeddedAwsCredentials": false,
        "airGapped": true,
        "runtime": "wasm-rust",
        "sandbox": "wasm-micro",
    }))
}

pub fn build_mock_s3_pull(shard: &str, options: &Value, payload: &Value) -> Value {
    let bucket =
        extract_config_str(payload, options, "bucket").unwrap_or_else(|| "app-orders".into());
    let raw_prefix =
        extract_config_str(payload, options, "rawPrefix").unwrap_or_else(|| "raw".into());
    let key = format!("{raw_prefix}/{shard}.json");
    let record = payload.get("record").cloned().unwrap_or_else(|| {
        json!({
            "orderId": shard,
            "customerTier": "enterprise",
            "items": [
                {"sku": "MS-CALIB-01", "qty": 2, "unitPriceCents": 12500},
                {"sku": "MS-SENSOR-09", "qty": 1, "unitPriceCents": 5000}
            ]
        })
    });
    json!({
        "bucket": bucket,
        "key": key,
        "shard": shard,
        "record": record,
        "credentialBoundary": "host_mediated_capability_proxy",
        "embeddedAwsCredentials": false,
        "localMock": true,
        "runtime": "wasm-rust",
        "sandbox": "wasm-micro",
    })
}

pub fn build_mock_s3_push(shard: &str, options: &Value, payload: &Value) -> Result<Value, ConnectorError> {
    let bucket =
        extract_config_str(payload, options, "bucket").unwrap_or_else(|| "app-orders".into());
    let processed_prefix = extract_config_str(payload, options, "processedPrefix")
        .unwrap_or_else(|| "processed".into());
    let key = format!("{processed_prefix}/{shard}.json");
    let enriched = payload
        .get("enriched")
        .cloned()
        .ok_or_else(|| ConnectorError {
            code: "MISSING_ENRICHED_PAYLOAD".to_string(),
            message: "push_to_s3 requires enriched order payload from mutate_records".to_string(),
        })?;
    let content_sha = payload
        .get("contentSha256")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .unwrap_or_else(|| sha256_hex(canonicalize_json(enriched.clone()).to_string().as_bytes()));
    Ok(json!({
        "bucket": bucket,
        "key": key,
        "shard": shard,
        "contentSha256": content_sha,
        "totalCents": enriched.get("totalCents").cloned().unwrap_or(Value::Null),
        "written": true,
        "credentialBoundary": "host_mediated_capability_proxy",
        "embeddedAwsCredentials": false,
        "localMock": true,
        "runtime": "wasm-rust",
        "sandbox": "wasm-micro",
    }))
}

pub fn build_mock_scoped_iam_read(options: &Value, payload: &Value) -> Result<Value, ConnectorError> {
    let table = extract_config_str(payload, options, "table").ok_or_else(|| ConnectorError {
        code: "MISSING_TABLE".to_string(),
        message: "orders.read requires options.table".to_string(),
    })?;
    let order_id =
        extract_config_str(payload, options, "orderId").ok_or_else(|| ConnectorError {
            code: "MISSING_ORDER_ID".to_string(),
            message: "orders.read requires options.orderId".to_string(),
        })?;
    Ok(json!({
        "table": table,
        "orderId": order_id,
        "status": "PAID",
        "credentialBoundary": "host_mediated_scoped_role_proxy",
        "embeddedAwsCredentials": false,
        "localMock": true,
        "runtime": "wasm-rust",
        "sandbox": "wasm-micro",
    }))
}

#[cfg(target_arch = "wasm32")]
mod wasm_entry {
    use super::*;

    wit_bindgen::generate!({
        path: "../wit/rippflow-handler-1.0.0.wit",
        world: "rippflow-handler",
    });

    use exports::rippflow::handler::guest::Guest;
    use rippflow::handler::host;
    use rippflow::handler::types::{
        ErrorKind, HandlerError, HandlerOutcome, HttpHeader, HttpRequest, InvocationContext,
        LogLevel,
    };

    fn http_json_call(method: &str, url: &str, body: Option<&Value>, idem: &str) -> Result<Value, HandlerError> {
        let bytes = body
            .map(|b| serde_json::to_vec(b).unwrap_or_default())
            .unwrap_or_default();
        let headers = if body.is_some() {
            vec![HttpHeader {
                name: "content-type".to_string(),
                value: "application/json".to_string(),
            }]
        } else {
            Vec::new()
        };
        let resp = host::http_invoke(&HttpRequest {
            method: method.to_string(),
            url: url.to_string(),
            headers,
            body: bytes,
            timeout_ms: Some(2500),
            idempotency_key: Some(idem.to_string()),
            sign_rippflow_auth: true,
        })?;
        if resp.status < 200 || resp.status >= 300 {
            return Err(HandlerError {
                kind: if resp.status >= 500 || resp.status == 429 {
                    ErrorKind::Retryable
                } else {
                    ErrorKind::Permanent
                },
                code: format!("HOST_PROXY_HTTP_{}", resp.status),
                message: format!("scoped capability proxy returned HTTP {}", resp.status),
                retry_after_ms: None,
                details_json: None,
            });
        }
        serde_json::from_slice(&resp.body).map_err(|e| HandlerError {
            kind: ErrorKind::Permanent,
            code: "INVALID_PROXY_JSON".to_string(),
            message: format!("failed to parse proxy JSON: {e}"),
            retry_after_ms: None,
            details_json: None,
        })
    }

    struct CloudConnectorsWasmHandler;

    impl Guest for CloudConnectorsWasmHandler {
        fn handle(ctx: InvocationContext) -> Result<HandlerOutcome, HandlerError> {
            let options: Value =
                serde_json::from_str(&ctx.options_json).unwrap_or_else(|_| json!({}));
            let payload: Value = ctx
                .payload_json
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_else(|| json!({}));
            let shard = ctx.metadata.shard.as_deref().unwrap_or("order-001");
            let proxy_url = extract_config_str(&payload, &options, "proxyUrl");

            let out = match ctx.metadata.service.as_str() {
                "orders.read" => {
                    let base = build_mock_scoped_iam_read(&options, &payload).map_err(|e| {
                        HandlerError {
                            kind: ErrorKind::InvalidInput,
                            code: e.code,
                            message: e.message,
                            retry_after_ms: None,
                            details_json: None,
                        }
                    })?;
                    if let Some(base_url) = proxy_url {
                        let url = format!(
                            "{}/v1/dynamodb/get-item?table={}&orderId={}",
                            base_url.trim_end_matches('/'),
                            base["table"].as_str().unwrap_or(""),
                            base["orderId"].as_str().unwrap_or("")
                        );
                        let resp = http_json_call(
                            "GET",
                            &url,
                            None,
                            &format!("{}:orders-read", ctx.metadata.execution_id),
                        )?;
                        json!({
                            "table": base["table"],
                            "orderId": base["orderId"],
                            "status": resp.get("status").cloned().unwrap_or(Value::Null),
                            "credentialBoundary": "host_mediated_scoped_role_proxy",
                            "embeddedAwsCredentials": false,
                            "localMock": false,
                            "runtime": "wasm-rust",
                            "sandbox": "wasm-micro",
                        })
                    } else {
                        base
                    }
                }
                "s3.pull" => {
                    let base = build_mock_s3_pull(shard, &options, &payload);
                    if let Some(base_url) = proxy_url {
                        let url = format!(
                            "{}/v1/s3/get?bucket={}&key={}",
                            base_url.trim_end_matches('/'),
                            base["bucket"].as_str().unwrap_or(""),
                            base["key"].as_str().unwrap_or("")
                        );
                        let resp = http_json_call(
                            "GET",
                            &url,
                            None,
                            &format!("{}:s3-pull:{shard}", ctx.metadata.execution_id),
                        )?;
                        json!({
                            "bucket": base["bucket"],
                            "key": base["key"],
                            "shard": shard,
                            "record": resp.get("record").cloned().unwrap_or(resp),
                            "credentialBoundary": "host_mediated_capability_proxy",
                            "embeddedAwsCredentials": false,
                            "localMock": false,
                            "runtime": "wasm-rust",
                            "sandbox": "wasm-micro",
                        })
                    } else {
                        base
                    }
                }
                "orders.mutate" => {
                    // Strictly zero network / zero credentials!
                    mutate_order_record(shard, &options, &payload).map_err(|e| HandlerError {
                        kind: ErrorKind::InvalidInput,
                        code: e.code,
                        message: e.message,
                        retry_after_ms: None,
                        details_json: None,
                    })?
                }
                "s3.push" => {
                    let base = build_mock_s3_push(shard, &options, &payload).map_err(|e| {
                        HandlerError {
                            kind: ErrorKind::InvalidInput,
                            code: e.code,
                            message: e.message,
                            retry_after_ms: None,
                            details_json: None,
                        }
                    })?;
                    if let Some(base_url) = proxy_url {
                        let url = format!("{}/v1/s3/put", base_url.trim_end_matches('/'));
                        let req_body = json!({
                            "bucket": base["bucket"],
                            "key": base["key"],
                            "enriched": payload.get("enriched").cloned().unwrap_or_else(|| json!({})),
                            "contentSha256": base["contentSha256"],
                        });
                        let _ = http_json_call(
                            "POST",
                            &url,
                            Some(&req_body),
                            &format!("{}:s3-push:{shard}", ctx.metadata.execution_id),
                        )?;
                        let mut live_out = base;
                        live_out["localMock"] = json!(false);
                        live_out
                    } else {
                        base
                    }
                }
                other => {
                    return Err(HandlerError {
                        kind: ErrorKind::Permanent,
                        code: "UNKNOWN_CONNECTOR_SERVICE".to_string(),
                        message: format!("unsupported cloud-connectors service: {other}"),
                        retry_after_ms: None,
                        details_json: None,
                    });
                }
            };

            let _ = host::emit_log(
                LogLevel::Info,
                &format!(
                    "cloud-connectors-wasm service={} shard={} embeddedAwsCredentials=false",
                    ctx.metadata.service, shard
                ),
                None,
            );

            Ok(HandlerOutcome {
                outcome: "completed".to_string(),
                output_pointer: None,
                payload_json: Some(out.to_string()),
                context_mutations_json: None,
                async_continuation: None,
            })
        }
    }

    export!(CloudConnectorsWasmHandler);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutate_records_computes_exact_tax_and_digest_airgapped() {
        let pulled = build_mock_s3_pull("order-001", &json!({"bucket": "app-orders"}), &json!({}));
        let mutated = mutate_order_record(
            "order-001",
            &json!({"taxRateBps": 825, "currency": "USD"}),
            &pulled,
        )
        .unwrap();
        assert_eq!(mutated["enriched"]["subtotalCents"], 30000);
        assert_eq!(mutated["enriched"]["taxCents"], 2475);
        assert_eq!(mutated["enriched"]["totalCents"], 32475);
        assert_eq!(mutated["embeddedAwsCredentials"], false);
        assert_eq!(mutated["airGapped"], true);
        let pushed = build_mock_s3_push("order-001", &json!({"bucket": "app-orders"}), &mutated).unwrap();
        assert_eq!(pushed["written"], true);
        assert_eq!(pushed["totalCents"], 32475);
    }

    #[test]
    fn scoped_iam_validates_required_fields_with_zero_embedded_creds() {
        let out = build_mock_scoped_iam_read(
            &json!({"table": "app-orders", "orderId": "order-123"}),
            &json!({}),
        )
        .unwrap();
        assert_eq!(out["orderId"], "order-123");
        assert_eq!(out["status"], "PAID");
        assert_eq!(out["embeddedAwsCredentials"], false);
    }
}
