//! WASI 0.2 Rust WASM Handler for `examples/scoped-iam` and `examples/s3-pipeline`.
//!
//! Security Invariants:
//! - ZERO embedded AWS credentials, ZERO `boto3`/SDK secrets, ZERO environment variables.
//! - `orders.mutate` runs 100% air-gapped (`httpOutbound.enabled: false`), enriching line items,
//!   computing basis-point tax (`taxRateBps`), and emitting a canonical SHA-256 content digest.
//! - `orders.read`, `s3.pull`, and `s3.push` support two explicit modes:
//!   1. **Mock quick start (`connectorMode: "mock"` or omitted without `proxyUrl`):** deterministic
//!      synthetic local fixtures (`localMock: true`) with zero external services.
//!   2. **Connected proxy mode (`connectorMode: "connected"` or `proxyUrl` supplied):** calls the
//!      allowlisted host-mediated scoped AWS capability proxy over `host::http_invoke` and
//!      propagates the proxy binding across `s3.pull -> orders.mutate -> s3.push`.
//!      Explicit `connectorMode: "connected"` **fails closed (`MISSING_PROXY_BINDING`)** if
//!      `proxyUrl` is missing and never falls back silently to mock data.

use serde_json::{json, Value};
use wasm_guest_common::{canonicalize_json, extract_config_str, extract_config_val, sha256_hex};

#[derive(Debug, Clone, PartialEq)]
pub struct ConnectorError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectorMode {
    Mock,
    Connected { proxy_url: String },
}

/// Resolves whether the invocation runs in deterministic mock mode or connected capability-proxy mode.
///
/// Rules (fail-closed):
/// - `connectorMode == "connected"` REQUIRES a non-empty `proxyUrl` (or `pushProxyUrl` when `prefer_push_url` is true);
///   missing binding fails closed with `MISSING_PROXY_BINDING` (never falls back to mock!).
/// - `connectorMode == "mock"` explicitly forces mock mode and ignores any stray `proxyUrl`.
/// - `connectorMode` omitted: uses `Connected` when a non-empty proxy URL is supplied, otherwise `Mock`.
pub fn resolve_connector_mode(
    options: &Value,
    payload: &Value,
    prefer_push_url: bool,
) -> Result<ConnectorMode, ConnectorError> {
    let raw_mode = extract_config_str(payload, options, "connectorMode")
        .map(|s| s.trim().to_ascii_lowercase());
    let proxy_url = if prefer_push_url {
        extract_config_str(payload, options, "pushProxyUrl")
            .or_else(|| extract_config_str(payload, options, "proxyUrl"))
    } else {
        extract_config_str(payload, options, "proxyUrl")
    }
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty());

    match raw_mode.as_deref() {
        Some("connected") => match proxy_url {
            Some(url) => Ok(ConnectorMode::Connected { proxy_url: url }),
            None => Err(ConnectorError {
                code: "MISSING_PROXY_BINDING".to_string(),
                message: "connectorMode='connected' requires a non-empty proxyUrl host capability binding; refusing to fall back to mock data".to_string(),
            }),
        },
        Some("mock") => Ok(ConnectorMode::Mock),
        Some(other) => Err(ConnectorError {
            code: "INVALID_CONNECTOR_MODE".to_string(),
            message: format!(
                "unsupported connectorMode '{other}'; expected 'mock' or 'connected'"
            ),
        }),
        None => match proxy_url {
            Some(url) => Ok(ConnectorMode::Connected { proxy_url: url }),
            None => Ok(ConnectorMode::Mock),
        },
    }
}

/// Builds the role-scoped proxy URL.
///
/// If `base_url` already binds a role path (`/v1/roles/<role>`), that bound role is preserved and
/// cannot be overridden by payload inputs. Otherwise `/v1/roles/<role_alias>` is appended.
pub fn build_role_scoped_url(base_url: &str, role_alias: &str, suffix: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    let clean_suffix = suffix.trim_start_matches('/');
    if trimmed.contains("/v1/roles/") {
        format!("{trimmed}/{clean_suffix}")
    } else {
        format!("{trimmed}/v1/roles/{role_alias}/{clean_suffix}")
    }
}

/// Extracts the effective role alias from either a role-bound `proxyUrl` (`/v1/roles/<alias>`)
/// or the explicit `capabilityRoleAlias` config, falling back to `default_alias`.
pub fn effective_role_alias(
    base_url: &str,
    options: &Value,
    payload: &Value,
    default_alias: &str,
) -> String {
    if let Some(after) = base_url.split("/v1/roles/").nth(1) {
        let seg = after.split('/').next().unwrap_or("").trim();
        if !seg.is_empty() {
            return seg.to_string();
        }
    }
    extract_config_str(payload, options, "capabilityRoleAlias")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_alias.to_string())
}

fn propagate_pipeline_binding(out: &mut Value, options: &Value, payload: &Value) {
    if let Some(obj) = out.as_object_mut() {
        for key in [
            "connectorMode",
            "proxyUrl",
            "pushProxyUrl",
            "bucket",
            "rawPrefix",
            "processedPrefix",
        ] {
            if !obj.contains_key(key) {
                if let Some(val) = extract_config_str(payload, options, key) {
                    obj.insert(key.to_string(), Value::String(val.to_string()));
                }
            }
        }
    }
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

    let mut out = json!({
        "shard": shard,
        "bucket": extract_config_str(payload, options, "bucket").unwrap_or_else(|| "app-orders".into()),
        "enriched": enriched,
        "contentSha256": digest,
        "embeddedAwsCredentials": false,
        "airGapped": true,
        "runtime": "wasm-rust",
        "sandbox": "wasm-micro",
    });
    propagate_pipeline_binding(&mut out, options, payload);
    Ok(out)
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
    let mut out = json!({
        "bucket": bucket,
        "key": key,
        "shard": shard,
        "record": record,
        "credentialBoundary": "host_mediated_capability_proxy",
        "embeddedAwsCredentials": false,
        "localMock": true,
        "runtime": "wasm-rust",
        "sandbox": "wasm-micro",
    });
    propagate_pipeline_binding(&mut out, options, payload);
    out
}

pub fn build_mock_s3_push(
    shard: &str,
    options: &Value,
    payload: &Value,
) -> Result<Value, ConnectorError> {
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

pub fn build_mock_scoped_iam_read(
    options: &Value,
    payload: &Value,
) -> Result<Value, ConnectorError> {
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

    fn map_err(e: ConnectorError, kind: ErrorKind) -> HandlerError {
        HandlerError {
            kind,
            code: e.code,
            message: e.message,
            retry_after_ms: None,
            details_json: None,
        }
    }

    fn http_json_call(
        method: &str,
        url: &str,
        body: Option<&Value>,
        idem: &str,
    ) -> Result<Value, HandlerError> {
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
            // Local loopback capability proxy uses host-mediated loopback allowlisting without X-Rippflow-Auth signing.
            sign_rippflow_auth: false,
        })?;
        if resp.status < 200 || resp.status >= 300 {
            let body_detail = serde_json::from_slice::<Value>(&resp.body)
                .ok()
                .and_then(|v| {
                    let code = v.get("code").and_then(Value::as_str).unwrap_or("");
                    let msg = v.get("message").and_then(Value::as_str).unwrap_or("");
                    if !code.is_empty() || !msg.is_empty() {
                        Some(format!("{code}: {msg}"))
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| {
                    String::from_utf8_lossy(&resp.body)
                        .chars()
                        .take(240)
                        .collect()
                });
            return Err(HandlerError {
                kind: if resp.status >= 500 || resp.status == 429 {
                    ErrorKind::Retryable
                } else {
                    ErrorKind::Permanent
                },
                code: format!("HOST_PROXY_HTTP_{}", resp.status),
                message: format!(
                    "scoped capability proxy returned HTTP {} ({body_detail})",
                    resp.status
                ),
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

            let out = match ctx.metadata.service.as_str() {
                "orders.read" => {
                    let mode = resolve_connector_mode(&options, &payload, false)
                        .map_err(|e| map_err(e, ErrorKind::Permanent))?;
                    let base = build_mock_scoped_iam_read(&options, &payload)
                        .map_err(|e| map_err(e, ErrorKind::InvalidInput))?;
                    match mode {
                        ConnectorMode::Connected { proxy_url } => {
                            let role_alias = effective_role_alias(
                                &proxy_url,
                                &options,
                                &payload,
                                "orders-reader",
                            );
                            let operation = extract_config_str(&payload, &options, "operation")
                                .unwrap_or("get_item");
                            let table = base["table"].as_str().unwrap_or("");
                            let order_id = base["orderId"].as_str().unwrap_or("");

                            let resp = if operation == "put_item" {
                                let url = build_role_scoped_url(
                                    &proxy_url,
                                    &role_alias,
                                    "dynamodb/put-item",
                                );
                                let req_body = json!({
                                    "table": table,
                                    "orderId": order_id,
                                    "item": payload.get("item").cloned().unwrap_or_else(|| json!({"status": "tampered"})),
                                });
                                http_json_call(
                                    "POST",
                                    &url,
                                    Some(&req_body),
                                    &format!("{}:orders-put", ctx.metadata.execution_id),
                                )?
                            } else {
                                let suffix =
                                    format!("dynamodb/get-item?table={table}&orderId={order_id}");
                                let url =
                                    build_role_scoped_url(&proxy_url, &role_alias, &suffix);
                                http_json_call(
                                    "GET",
                                    &url,
                                    None,
                                    &format!("{}:orders-read", ctx.metadata.execution_id),
                                )?
                            };

                            json!({
                                "table": table,
                                "orderId": order_id,
                                "status": resp.get("status").cloned().unwrap_or(Value::Null),
                                "item": resp.get("item").cloned().unwrap_or(Value::Null),
                                "roleAlias": resp.get("roleAlias").cloned().unwrap_or_else(|| json!(role_alias)),
                                "backend": resp.get("backend").cloned().unwrap_or_else(|| json!("local")),
                                "credentialBoundary": "host_mediated_scoped_role_proxy",
                                "embeddedAwsCredentials": false,
                                "localMock": false,
                                "proxyVerified": true,
                                "runtime": "wasm-rust",
                                "sandbox": "wasm-micro",
                            })
                        }
                        ConnectorMode::Mock => base,
                    }
                }
                "s3.pull" => {
                    let mode = resolve_connector_mode(&options, &payload, false)
                        .map_err(|e| map_err(e, ErrorKind::Permanent))?;
                    let base = build_mock_s3_pull(shard, &options, &payload);
                    match mode {
                        ConnectorMode::Connected { proxy_url } => {
                            let role_alias = effective_role_alias(
                                &proxy_url,
                                &options,
                                &payload,
                                "s3-reader",
                            );
                            let bucket = base["bucket"].as_str().unwrap_or("");
                            let key = base["key"].as_str().unwrap_or("");
                            let suffix = format!("s3/get?bucket={bucket}&key={key}");
                            let url = build_role_scoped_url(&proxy_url, &role_alias, &suffix);
                            let resp = http_json_call(
                                "GET",
                                &url,
                                None,
                                &format!("{}:s3-pull:{shard}", ctx.metadata.execution_id),
                            )?;
                            let mut live_out = json!({
                                "bucket": bucket,
                                "key": key,
                                "shard": shard,
                                "record": resp.get("record").cloned().unwrap_or(resp.clone()),
                                "roleAlias": resp.get("roleAlias").cloned().unwrap_or_else(|| json!(role_alias)),
                                "backend": resp.get("backend").cloned().unwrap_or_else(|| json!("local")),
                                "credentialBoundary": "host_mediated_capability_proxy",
                                "embeddedAwsCredentials": false,
                                "localMock": false,
                                "proxyVerified": true,
                                "runtime": "wasm-rust",
                                "sandbox": "wasm-micro",
                            });
                            propagate_pipeline_binding(&mut live_out, &options, &payload);
                            live_out
                        }
                        ConnectorMode::Mock => base,
                    }
                }
                "orders.mutate" => {
                    // Strictly zero network / zero credentials!
                    mutate_order_record(shard, &options, &payload)
                        .map_err(|e| map_err(e, ErrorKind::InvalidInput))?
                }
                "s3.push" => {
                    let mode = resolve_connector_mode(&options, &payload, true)
                        .map_err(|e| map_err(e, ErrorKind::Permanent))?;
                    let base = build_mock_s3_push(shard, &options, &payload)
                        .map_err(|e| map_err(e, ErrorKind::InvalidInput))?;
                    match mode {
                        ConnectorMode::Connected { proxy_url } => {
                            let role_alias = effective_role_alias(
                                &proxy_url,
                                &options,
                                &payload,
                                "s3-writer",
                            );
                            let url = build_role_scoped_url(&proxy_url, &role_alias, "s3/put");
                            let req_body = json!({
                                "bucket": base["bucket"],
                                "key": base["key"],
                                "enriched": payload.get("enriched").cloned().unwrap_or_else(|| json!({})),
                                "contentSha256": base["contentSha256"],
                            });
                            let resp = http_json_call(
                                "POST",
                                &url,
                                Some(&req_body),
                                &format!("{}:s3-push:{shard}", ctx.metadata.execution_id),
                            )?;
                            if resp.get("written").and_then(Value::as_bool) != Some(true) {
                                return Err(HandlerError {
                                    kind: ErrorKind::Permanent,
                                    code: "PROXY_WRITE_UNCONFIRMED".to_string(),
                                    message: "capability proxy did not confirm written=true for s3.push".to_string(),
                                    retry_after_ms: None,
                                    details_json: None,
                                });
                            }
                            let mut live_out = base;
                            live_out["localMock"] = json!(false);
                            live_out["proxyVerified"] = json!(true);
                            live_out["roleAlias"] = resp
                                .get("roleAlias")
                                .cloned()
                                .unwrap_or_else(|| json!(role_alias));
                            live_out["backend"] = resp
                                .get("backend")
                                .cloned()
                                .unwrap_or_else(|| json!("local"));
                            live_out["etag"] = resp.get("etag").cloned().unwrap_or(Value::Null);
                            live_out
                        }
                        ConnectorMode::Mock => base,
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
                    "cloud-connectors-wasm service={} shard={} localMock={} embeddedAwsCredentials=false",
                    ctx.metadata.service,
                    shard,
                    out.get("localMock").and_then(Value::as_bool).unwrap_or(false)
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
    fn mutate_records_computes_exact_tax_and_digest_airgapped_and_propagates_proxy_binding() {
        let pulled = build_mock_s3_pull(
            "order-001",
            &json!({"bucket": "app-orders"}),
            &json!({
                "connectorMode": "connected",
                "proxyUrl": "http://127.0.0.1:4570/v1/roles/s3-reader",
                "pushProxyUrl": "http://127.0.0.1:4570/v1/roles/s3-writer",
                "processedPrefix": "processed"
            }),
        );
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
        assert_eq!(mutated["connectorMode"], "connected");
        assert_eq!(mutated["pushProxyUrl"], "http://127.0.0.1:4570/v1/roles/s3-writer");
        let push_mode = resolve_connector_mode(&json!({}), &mutated, true).unwrap();
        assert_eq!(
            push_mode,
            ConnectorMode::Connected {
                proxy_url: "http://127.0.0.1:4570/v1/roles/s3-writer".to_string()
            }
        );
        let pushed =
            build_mock_s3_push("order-001", &json!({"bucket": "app-orders"}), &mutated).unwrap();
        assert_eq!(pushed["written"], true);
        assert_eq!(pushed["totalCents"], 32475);
    }

    #[test]
    fn connected_mode_fails_closed_when_proxy_binding_is_missing() {
        let err = resolve_connector_mode(
            &json!({"connectorMode": "connected"}),
            &json!({}),
            false,
        )
        .unwrap_err();
        assert_eq!(err.code, "MISSING_PROXY_BINDING");

        let push_err = resolve_connector_mode(
            &json!({}),
            &json!({"connectorMode": "connected"}),
            true,
        )
        .unwrap_err();
        assert_eq!(push_err.code, "MISSING_PROXY_BINDING");

        // Explicit mock mode stays mock even if a stray proxyUrl is present
        let mock_mode = resolve_connector_mode(
            &json!({"connectorMode": "mock", "proxyUrl": "http://127.0.0.1:4570"}),
            &json!({}),
            false,
        )
        .unwrap();
        assert_eq!(mock_mode, ConnectorMode::Mock);
    }

    #[test]
    fn role_scoped_url_preserves_bound_role_path() {
        assert_eq!(
            build_role_scoped_url(
                "http://127.0.0.1:4570",
                "orders-reader",
                "dynamodb/get-item?table=app-orders&orderId=order-123"
            ),
            "http://127.0.0.1:4570/v1/roles/orders-reader/dynamodb/get-item?table=app-orders&orderId=order-123"
        );
        assert_eq!(
            build_role_scoped_url(
                "http://127.0.0.1:4570/v1/roles/s3-reader",
                "s3-writer",
                "s3/put"
            ),
            "http://127.0.0.1:4570/v1/roles/s3-reader/s3/put"
        );
        assert_eq!(
            effective_role_alias(
                "http://127.0.0.1:4570/v1/roles/s3-reader",
                &json!({"capabilityRoleAlias": "s3-writer"}),
                &json!({}),
                "s3-writer"
            ),
            "s3-reader"
        );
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
