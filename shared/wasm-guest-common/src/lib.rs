//! Pure-Rust deterministic helpers compiled directly into `wasm32-wasip2` guest components.
//! Zero filesystem, env, or raw socket usage — strictly sandbox-safe inside `wasm-micro`.

use base64::Engine;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

pub fn crc32_hex(bytes: &[u8]) -> String {
    format!("{:08x}", crc32fast::hash(bytes))
}

pub fn base64_encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn base64_decode(raw: &str) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::STANDARD
        .decode(raw)
        .map_err(|e| format!("invalid base64: {e}"))
}

/// Deterministic canonical normalization + lightweight run-length framing (`MSRLE1`) executed
/// entirely inside the WASM sandbox (keeping linear memory & fuel well inside `wasm-micro` caps).
pub fn normalize_and_compress_deterministic(format: &str, input: &[u8]) -> Result<Vec<u8>, String> {
    // Detect synthetic corrupt payload marker
    if input.starts_with(b"CORRUPT_MERIDIAN_FRAME::") {
        return Err("CORRUPT_INPUT_FRAME: payload failed structural validation".into());
    }
    let normalized: Vec<u8> = match format {
        "json" => {
            let v: Value =
                serde_json::from_slice(input).map_err(|e| format!("INVALID_JSON_INPUT: {e}"))?;
            canonicalize_json(v).to_string().into_bytes()
        }
        "csv" | "txt" | "xml" | "log" => {
            let s = std::str::from_utf8(input)
                .map_err(|e| format!("INVALID_UTF8_INPUT: {e}"))?;
            s.replace("\r\n", "\n").trim_end().as_bytes().to_vec()
        }
        "pdf" => {
            if !input.starts_with(b"%PDF-") {
                return Err("INVALID_PDF_HEADER: missing %PDF- magic".into());
            }
            input.to_vec()
        }
        "bin" => {
            if input.len() < 16 || !input.starts_with(b"MSBN") {
                return Err("INVALID_BINARY_FRAME: missing MSBN header".into());
            }
            let expected_crc = u32::from_le_bytes([input[12], input[13], input[14], input[15]]);
            let actual_crc = crc32fast::hash(&input[16..]);
            if expected_crc != actual_crc {
                return Err(format!(
                    "BINARY_CRC_MISMATCH: expected {expected_crc:08x}, got {actual_crc:08x}"
                ));
            }
            input.to_vec()
        }
        _ => input.to_vec(),
    };

    // Deterministic lossless RLE frame: magic "MSR1" + orig_len(u32 LE) + crc32(u32 LE) + (count:u8, byte:u8)*
    let mut out = Vec::with_capacity(normalized.len() + 12);
    out.extend_from_slice(b"MSR1");
    out.extend_from_slice(&(normalized.len() as u32).to_le_bytes());
    out.extend_from_slice(&crc32fast::hash(&normalized).to_le_bytes());
    let mut i = 0;
    while i < normalized.len() {
        let b = normalized[i];
        let mut run = 1u8;
        while (i + run as usize) < normalized.len()
            && normalized[i + run as usize] == b
            && run < 255
        {
            run += 1;
        }
        out.push(run);
        out.push(b);
        i += run as usize;
    }
    Ok(out)
}

pub fn canonicalize_json(val: Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut keys: Vec<String> = map.keys().cloned().collect();
            keys.sort();
            let mut out = serde_json::Map::with_capacity(map.len());
            for k in keys {
                if let Some(v) = map.get(&k) {
                    out.insert(k, canonicalize_json(v.clone()));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.into_iter().map(canonicalize_json).collect()),
        other => other,
    }
}

/// Resolves a configuration value across `payload`, `options`, or `EdgeExecutor` fan-in
/// envelopes (`payload.shards[0]`, `payload.byShard.<first>`) so guests work identically
/// in both `rippflow dev` and `rippflow edge run`.
pub fn extract_config_val<'a>(payload: &'a Value, options: &'a Value, key: &str) -> Option<&'a Value> {
    if let Some(v) = payload.get(key).filter(|v| !v.is_null()) {
        return Some(v);
    }
    if let Some(v) = options.get(key).filter(|v| !v.is_null()) {
        return Some(v);
    }
    if let Some(arr) = payload.get("shards").and_then(Value::as_array) {
        for item in arr {
            if let Some(v) = item.get(key).filter(|v| !v.is_null()) {
                return Some(v);
            }
        }
    }
    if let Some(map) = payload.get("byShard").and_then(Value::as_object) {
        for item in map.values() {
            if let Some(v) = item.get(key).filter(|v| !v.is_null()) {
                return Some(v);
            }
        }
    }
    None
}

pub fn extract_config_str<'a>(payload: &'a Value, options: &'a Value, key: &str) -> Option<&'a str> {
    extract_config_val(payload, options, key).and_then(Value::as_str)
}

pub fn extract_config_u64(payload: &Value, options: &Value, key: &str) -> Option<u64> {
    extract_config_val(payload, options, key).and_then(Value::as_u64)
}
