//! Air-Gapped WASI 0.2 Rust WASM Handler for Rippflow Edge Examples.
//!
//! Replaces legacy native subprocess binaries (`examples/native-handlers/`) across:
//! - `examples/edge-native/sensor` (`sensor` -> `alert`)
//! - `examples/edge-native/vision` (`capture` -> `brightness` + `objects` -> `decision`)
//! - `examples/edge-native/document` (`ingest` -> `validate` -> `transform` -> `artifact`)
//! - `examples/edge-native/recovery` (`admit` -> `left` + `right` -> `join` -> `final`)
//!
//! Executes strictly inside `wasm-micro` (`httpOutbound: false`, 0 filesystem preopens, 0 env vars)
//! on both `rippflow dev` and embedded SQLite WAL `rippflow edge run --db` / `edge recover --db`.

use serde_json::{json, Value};
use wasm_guest_common::{extract_config_val, sha256_hex};

#[derive(Debug, Clone, PartialEq)]
pub struct EdgeError {
    pub retryable: bool,
    pub code: String,
    pub message: String,
}

fn find_branch<'a>(payload: &'a Value, name: &str) -> Option<&'a Value> {
    payload
        .get("inputs")
        .and_then(|m| m.get(name))
        .or_else(|| payload.get(name))
}

pub fn dispatch_edge_phase(
    execution_id: &str,
    phase: &str,
    service: &str,
    shard: Option<&str>,
    attempt: u32,
    options: &Value,
    payload: &Value,
) -> Result<Value, EdgeError> {
    // Recovery / fault-injection example (`service: "fault"`)
    if service == "fault" || matches!(phase, "admit" | "left" | "right" | "join" | "final") {
        let fail_once = extract_config_val(payload, options, "failPhaseOnce")
            .and_then(Value::as_str);
        if fail_once == Some(phase) && attempt <= 1 {
            return Err(EdgeError {
                retryable: true,
                code: "SIMULATED_TRANSIENT_EDGE_FAULT".to_string(),
                message: format!("injected retryable fault on phase '{phase}' attempt {attempt}"),
            });
        }
        let fail_fatal = extract_config_val(payload, options, "failPhaseFatal")
            .and_then(Value::as_str);
        if fail_fatal == Some(phase) {
            return Err(EdgeError {
                retryable: false,
                code: "SIMULATED_PERMANENT_EDGE_FAULT".to_string(),
                message: format!("injected permanent fault on phase '{phase}'"),
            });
        }

        let shard_label = shard.unwrap_or("root");
        let effect_key = sha256_hex(format!("{execution_id}:{phase}:{shard_label}").as_bytes());
        let mut out = if let Some(obj) = payload.as_object() {
            obj.clone()
        } else {
            serde_json::Map::new()
        };
        out.insert("phase".to_string(), json!(phase));
        out.insert("shard".to_string(), json!(shard_label));
        out.insert("attempt".to_string(), json!(attempt));
        out.insert("effectKey".to_string(), json!(effect_key));
        out.insert("runtime".to_string(), json!("wasm-rust"));
        out.insert("sandbox".to_string(), json!("wasm-micro"));
        out.insert("airGapped".to_string(), json!(true));
        return Ok(Value::Object(out));
    }

    match phase {
        // 1. Sensor workflow
        "sensor" => {
            let value = extract_config_val(payload, options, "temperature")
                .and_then(Value::as_f64)
                .ok_or_else(|| EdgeError {
                    retryable: false,
                    code: "INVALID_SENSOR_INPUT".to_string(),
                    message: "temperature must be numeric".to_string(),
                })?;
            Ok(json!({
                "temperature": value,
                "alert": value > 30.0,
                "runtime": "wasm-rust",
                "airGapped": true,
            }))
        }
        "alert" => {
            let alert = extract_config_val(payload, options, "alert")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let temperature = extract_config_val(payload, options, "temperature").cloned();
            Ok(json!({
                "alert": alert,
                "temperature": temperature,
                "message": if alert { "Temperature threshold exceeded" } else { "Temperature normal" },
                "runtime": "wasm-rust",
                "airGapped": true,
            }))
        }

        // 2. Vision workflow
        "capture" => {
            let frame_id = extract_config_val(payload, options, "frameId")
                .cloned()
                .unwrap_or(Value::Null);
            let brightness = extract_config_val(payload, options, "brightness")
                .cloned()
                .unwrap_or(Value::Null);
            let objects = extract_config_val(payload, options, "objects")
                .cloned()
                .unwrap_or_else(|| json!([]));
            Ok(json!({
                "frameId": frame_id,
                "brightness": brightness,
                "objects": objects,
                "runtime": "wasm-rust",
                "airGapped": true,
            }))
        }
        "brightness" => {
            let b = extract_config_val(payload, options, "brightness")
                .and_then(Value::as_f64)
                .ok_or_else(|| EdgeError {
                    retryable: false,
                    code: "INVALID_VISION_INPUT".to_string(),
                    message: "brightness must be numeric".to_string(),
                })?;
            Ok(json!({
                "brightness": b,
                "dark": b < 0.2,
                "runtime": "wasm-rust",
                "airGapped": true,
            }))
        }
        "objects" => {
            let objs = extract_config_val(payload, options, "objects")
                .and_then(Value::as_array)
                .ok_or_else(|| EdgeError {
                    retryable: false,
                    code: "INVALID_VISION_INPUT".to_string(),
                    message: "objects must be an array".to_string(),
                })?;
            Ok(json!({
                "objectCount": objs.len(),
                "runtime": "wasm-rust",
                "airGapped": true,
            }))
        }
        "decision" => {
            let dark = find_branch(payload, "brightness")
                .and_then(|v| v.get("dark"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let object_count = find_branch(payload, "objects")
                .and_then(|v| v.get("objectCount"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            Ok(json!({
                "inspection": "simulated-metadata",
                "accepted": !dark && object_count > 0,
                "checks": payload.get("inputs").cloned().unwrap_or_else(|| payload.clone()),
                "runtime": "wasm-rust",
                "airGapped": true,
            }))
        }

        // 3. Document workflow (pure air-gapped deterministic artifact synthesis; 0 preopens, 0 env vars)
        "ingest" => {
            let text = extract_config_val(payload, options, "text")
                .and_then(Value::as_str)
                .ok_or_else(|| EdgeError {
                    retryable: false,
                    code: "INVALID_DOCUMENT_INPUT".to_string(),
                    message: "text is required".to_string(),
                })?;
            Ok(json!({ "text": text, "runtime": "wasm-rust", "airGapped": true }))
        }
        "validate" => {
            let text = extract_config_val(payload, options, "text")
                .and_then(Value::as_str)
                .unwrap_or("");
            if text.trim().is_empty() {
                return Err(EdgeError {
                    retryable: false,
                    code: "EMPTY_DOCUMENT".to_string(),
                    message: "empty document".to_string(),
                });
            }
            Ok(json!({ "text": text, "validated": true, "runtime": "wasm-rust", "airGapped": true }))
        }
        "transform" => {
            let text = extract_config_val(payload, options, "text")
                .and_then(Value::as_str)
                .ok_or_else(|| EdgeError {
                    retryable: false,
                    code: "INVALID_DOCUMENT_INPUT".to_string(),
                    message: "text is required".to_string(),
                })?;
            Ok(json!({
                "text": text.trim().to_uppercase(),
                "runtime": "wasm-rust",
                "airGapped": true,
            }))
        }
        "artifact" => {
            let text = extract_config_val(payload, options, "text")
                .and_then(Value::as_str)
                .ok_or_else(|| EdgeError {
                    retryable: false,
                    code: "INVALID_DOCUMENT_INPUT".to_string(),
                    message: "text missing".to_string(),
                })?;
            let idempotency_key = format!("{execution_id}:{phase}");
            let artifact_key = format!("{}.txt", sha256_hex(idempotency_key.as_bytes()));
            let digest = sha256_hex(text.as_bytes());
            Ok(json!({
                "artifactKey": artifact_key,
                "bytes": text.len(),
                "sha256": digest,
                "text": text,
                "runtime": "wasm-rust",
                "sandbox": "wasm-micro",
                "airGapped": true,
            }))
        }

        other => Err(EdgeError {
            retryable: false,
            code: "UNKNOWN_EDGE_PHASE".to_string(),
            message: format!("unknown phase {other}"),
        }),
    }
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
        ErrorKind, HandlerError, HandlerOutcome, InvocationContext, LogLevel,
    };

    struct EdgeExamplesWasmHandler;

    impl Guest for EdgeExamplesWasmHandler {
        fn handle(ctx: InvocationContext) -> Result<HandlerOutcome, HandlerError> {
            let options: Value =
                serde_json::from_str(&ctx.options_json).unwrap_or_else(|_| json!({}));
            let payload: Value = ctx
                .payload_json
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_else(|| json!({}));

            let out = dispatch_edge_phase(
                &ctx.metadata.execution_id,
                &ctx.metadata.phase,
                &ctx.metadata.service,
                ctx.metadata.shard.as_deref(),
                ctx.metadata.attempt,
                &options,
                &payload,
            )
            .map_err(|err| HandlerError {
                kind: if err.retryable {
                    ErrorKind::Retryable
                } else {
                    ErrorKind::Permanent
                },
                code: err.code,
                message: err.message,
                retry_after_ms: if err.retryable { Some(25) } else { None },
                details_json: None,
            })?;

            let _ = host::emit_log(
                LogLevel::Info,
                &format!("edge-wasm phase={} completed", ctx.metadata.phase),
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

    export!(EdgeExamplesWasmHandler);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensor_threshold_triggers_alert() {
        let s = dispatch_edge_phase("e1", "sensor", "sensor", None, 1, &json!({}), &json!({"temperature": 35.5})).unwrap();
        assert_eq!(s["alert"], true);
        let a = dispatch_edge_phase("e1", "alert", "sensor", None, 1, &json!({}), &s).unwrap();
        assert_eq!(a["message"], "Temperature threshold exceeded");
    }

    #[test]
    fn vision_branches_and_decision_work() {
        let cap = dispatch_edge_phase(
            "e1",
            "capture",
            "vision",
            None,
            1,
            &json!({}),
            &json!({"frameId": "f1", "brightness": 0.72, "objects": ["bolt", "seal"]}),
        )
        .unwrap();
        let br = dispatch_edge_phase("e1", "brightness", "vision", None, 1, &json!({}), &cap).unwrap();
        let ob = dispatch_edge_phase("e1", "objects", "vision", None, 1, &json!({}), &cap).unwrap();
        let dec = dispatch_edge_phase(
            "e1",
            "decision",
            "vision",
            None,
            1,
            &json!({}),
            &json!({"inputs": {"brightness": br, "objects": ob}}),
        )
        .unwrap();
        assert_eq!(dec["accepted"], true);
    }

    #[test]
    fn document_pipeline_produces_deterministic_airgapped_artifact() {
        let ing = dispatch_edge_phase("e1", "ingest", "document", None, 1, &json!({}), &json!({"text": "  hello wasm  "})).unwrap();
        let val = dispatch_edge_phase("e1", "validate", "document", None, 1, &json!({}), &ing).unwrap();
        let tr = dispatch_edge_phase("e1", "transform", "document", None, 1, &json!({}), &val).unwrap();
        assert_eq!(tr["text"], "HELLO WASM");
        let art = dispatch_edge_phase("e1", "artifact", "document", None, 1, &json!({}), &tr).unwrap();
        assert_eq!(art["bytes"], 10);
        assert_eq!(art["airGapped"], true);
    }

    #[test]
    fn recovery_retries_once_then_succeeds() {
        let err = dispatch_edge_phase(
            "e1",
            "left",
            "fault",
            Some("s1"),
            1,
            &json!({}),
            &json!({"failPhaseOnce": "left"}),
        )
        .unwrap_err();
        assert!(err.retryable);
        let ok = dispatch_edge_phase(
            "e1",
            "left",
            "fault",
            Some("s1"),
            2,
            &json!({}),
            &json!({"failPhaseOnce": "left"}),
        )
        .unwrap();
        assert_eq!(ok["attempt"], 2);
    }
}
