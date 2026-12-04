//! Air-Gapped Offline Industrial Equipment Diagnostics WASM Guest (`diag.offline`).
//!
//! Security & Edge Safety Invariants:
//! - Executed with `httpOutbound.enabled: false` in `handlers.json` (zero network access,
//!   zero filesystem preopens, zero environment variables).
//! - ZERO autonomous physical equipment actuation: every output explicitly asserts
//!   `"autonomousActuationAttempted": false` and emits advisory-only technician procedures.
//! - Deterministic evaluation over sanitized local telemetry payloads and embedded
//!   Meridian Scientific service catalog.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use wasm_guest_common::{extract_config_str, extract_config_val};

pub const SAFETY_NOTICE: &str =
    "ADVISORY ONLY: Zero autonomous physical equipment actuation. Human technician verification and hardware interlock sign-off are mandatory.";

#[derive(Debug, Clone, PartialEq)]
pub struct CatalogEntry {
    pub fault_code: &'static str,
    pub title: &'static str,
    pub resolution_route: &'static str,
    pub requires_cloud_llm: bool,
    pub advisory_steps: &'static [&'static str],
    pub interim_containment_note: &'static str,
}

/// Deterministic embedded Meridian Scientific offline service catalog compiled directly
/// into the air-gapped WASM component.
pub fn lookup_offline_catalog(fault_code: &str) -> Option<CatalogEntry> {
    match fault_code {
        "E-THERM-401" => Some(CatalogEntry {
            fault_code: "E-THERM-401",
            title: "Cryostat Cold-Head Thermal Drift",
            resolution_route: "local_deterministic",
            requires_cloud_llm: false,
            advisory_steps: &[
                "Verify hardware thermal safety interlock is engaged (manual technician check; no autonomous actuation).",
                "Inspect closed-cycle helium cold-head thermal strap seating and PT-100 sensor continuity.",
                "Perform manual cold-head purge/regeneration checklist per Meridian Bulletin SB-THERM-401.",
                "Capture post-service temperature baseline (target <= 298.0 K, cryoHead health >= 0.85) and record technician sign-off.",
            ],
            interim_containment_note: "Complete offline deterministic resolution available; zero cloud connectivity required.",
        }),
        "E-CAL-109" => Some(CatalogEntry {
            fault_code: "E-CAL-109",
            title: "Reference Wavelength Offset Beyond +/-0.4nm",
            resolution_route: "local_deterministic",
            requires_cloud_llm: false,
            advisory_steps: &[
                "Verify optical shutter interlock is engaged manually before opening reference housing.",
                "Inspect traceable reference lamp alignment and clean quartz calibration cell.",
                "Execute manual technician wavelength zeroing procedure using ISO-17025 reference standard.",
                "Capture post-service calibration offset baseline (target <= 0.40 nm) and record technician sign-off.",
            ],
            interim_containment_note: "Complete offline deterministic resolution available; zero cloud connectivity required.",
        }),
        "E-FLOW-308" => Some(CatalogEntry {
            fault_code: "E-FLOW-308",
            title: "Solvent Degasser Micro-Bubble Fault",
            resolution_route: "local_deterministic",
            requires_cloud_llm: false,
            advisory_steps: &[
                "Manually close solvent feed isolation valve and confirm zero line pressure.",
                "Inspect degasser vacuum chamber fittings and flush purge line via manual bleed port.",
                "Verify micro-bubble optical sensor baseline with fresh degassed mobile phase.",
                "Capture post-service baseline telemetry and record technician sign-off.",
            ],
            interim_containment_note: "Complete offline deterministic resolution available; zero cloud connectivity required.",
        }),
        "E-VAC-204" => Some(CatalogEntry {
            fault_code: "E-VAC-204",
            title: "Turbomolecular Pump Foreline Pressure Spike",
            resolution_route: "cloud_assisted",
            requires_cloud_llm: true,
            advisory_steps: &[
                "OFFLINE INTERIM CONTAINMENT: Confirm hardware vacuum safety interlock is engaged (manual technician verification only).",
                "Visually inspect turbomolecular foreline KF-25 flange seal, roughing pump oil level, and Pirani gauge cable.",
                "Hold instrument in safe manual standby without commanding autonomous valve or pump motion.",
                "If cloud connectivity is available, run cloud-assisted fleet telemetry correlation; otherwise retain deferred sync record until connectivity restores.",
            ],
            interim_containment_note: "Cloud-assisted diagnostic correlation recommended; safe offline interim containment checklist generated for air-gapped operation.",
        }),
        "E-RF-512" => Some(CatalogEntry {
            fault_code: "E-RF-512",
            title: "Quadrupole RF Amplifier Harmonic Instability",
            resolution_route: "cloud_assisted",
            requires_cloud_llm: true,
            advisory_steps: &[
                "OFFLINE INTERIM CONTAINMENT: Engage manual RF power standby interlock and verify lock-out tag-out.",
                "Inspect quadrupole RF matching network coaxial connectors and amplifier cooling fans.",
                "Capture local harmonic spectrum snapshot for technician review without commanding autonomous RF tuning.",
                "If cloud connectivity is available, run cloud-assisted RF harmonic root-cause correlation; otherwise queue deferred sync record.",
            ],
            interim_containment_note: "Cloud-assisted diagnostic correlation recommended; safe offline interim containment checklist generated for air-gapped operation.",
        }),
        "E-OPT-615" => Some(CatalogEntry {
            fault_code: "E-OPT-615",
            title: "Interferometer Beam-Splitter Contamination",
            resolution_route: "cloud_assisted",
            requires_cloud_llm: true,
            advisory_steps: &[
                "OFFLINE INTERIM CONTAINMENT: Confirm Class-1 laser safety shutter interlock is closed manually.",
                "Inspect beam-splitter enclosure seals and cleanroom desiccant cartridge.",
                "Do not command autonomous stage or mirror movement; capture manual contrast-ratio reading.",
                "If cloud connectivity is available, run cloud-assisted optical degradation analysis; otherwise queue deferred sync record.",
            ],
            interim_containment_note: "Cloud-assisted diagnostic correlation recommended; safe offline interim containment checklist generated for air-gapped operation.",
        }),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct TriageThresholds {
    pub max_temperature_k: f64,
    pub min_temperature_k: f64,
    pub max_vacuum_pa: f64,
    pub max_calibration_offset_nm: f64,
    pub min_component_health: f64,
}

impl Default for TriageThresholds {
    fn default() -> Self {
        Self {
            max_temperature_k: 298.0,
            min_temperature_k: 3.8,
            max_vacuum_pa: 0.05,
            max_calibration_offset_nm: 0.4,
            min_component_health: 0.70,
        }
    }
}

fn parse_thresholds(payload: &Value, options: &Value) -> TriageThresholds {
    let mut t = TriageThresholds::default();
    let src = extract_config_val(payload, options, "nominalThresholds")
        .or_else(|| {
            extract_config_val(payload, options, "device")
                .and_then(|d| d.get("nominalThresholds"))
        });
    if let Some(obj) = src.and_then(Value::as_object) {
        if let Some(v) = obj.get("maxTemperatureK").and_then(Value::as_f64) {
            t.max_temperature_k = v;
        }
        if let Some(v) = obj.get("minTemperatureK").and_then(Value::as_f64) {
            t.min_temperature_k = v;
        }
        if let Some(v) = obj.get("maxVacuumPa").and_then(Value::as_f64) {
            t.max_vacuum_pa = v;
        }
        if let Some(v) = obj.get("maxCalibrationOffsetNm").and_then(Value::as_f64) {
            t.max_calibration_offset_nm = v;
        }
        if let Some(v) = obj.get("minComponentHealth").and_then(Value::as_f64) {
            t.min_component_health = v;
        }
    }
    t
}

/// Evaluates deterministic local telemetry thresholds and produces sorted breach diagnostics.
pub fn evaluate_thresholds(telemetry: &Value, thresholds: &TriageThresholds) -> Vec<Value> {
    let mut breaches = Vec::new();

    if let Some(temp_k) = telemetry.get("temperatureK").and_then(Value::as_f64) {
        if temp_k > thresholds.max_temperature_k {
            breaches.push(json!({
                "metric": "temperatureK",
                "code": "TEMPERATURE_ABOVE_MAX",
                "observed": temp_k,
                "limit": thresholds.max_temperature_k,
                "operator": ">"
            }));
        } else if temp_k < thresholds.min_temperature_k {
            breaches.push(json!({
                "metric": "temperatureK",
                "code": "TEMPERATURE_BELOW_MIN",
                "observed": temp_k,
                "limit": thresholds.min_temperature_k,
                "operator": "<"
            }));
        }
    }

    if let Some(pressure_pa) = telemetry.get("pressurePa").and_then(Value::as_f64) {
        if pressure_pa > thresholds.max_vacuum_pa {
            breaches.push(json!({
                "metric": "pressurePa",
                "code": "VACUUM_PRESSURE_ABOVE_MAX",
                "observed": pressure_pa,
                "limit": thresholds.max_vacuum_pa,
                "operator": ">"
            }));
        }
    }

    if let Some(offset_nm) = telemetry.get("calibrationOffsetNm").and_then(Value::as_f64) {
        if offset_nm > thresholds.max_calibration_offset_nm {
            breaches.push(json!({
                "metric": "calibrationOffsetNm",
                "code": "CALIBRATION_OFFSET_EXCEEDED",
                "observed": offset_nm,
                "limit": thresholds.max_calibration_offset_nm,
                "operator": ">"
            }));
        }
    }

    if let Some(health_map) = telemetry.get("componentHealth").and_then(Value::as_object) {
        let sorted: BTreeMap<&String, &Value> = health_map.iter().collect();
        for (component, raw_score) in sorted {
            if let Some(score) = raw_score.as_f64() {
                if score < thresholds.min_component_health {
                    breaches.push(json!({
                        "metric": format!("componentHealth.{component}"),
                        "code": "COMPONENT_HEALTH_DEGRADED",
                        "component": component,
                        "observed": score,
                        "limit": thresholds.min_component_health,
                        "operator": "<"
                    }));
                }
            }
        }
    }

    breaches
}

pub fn run_local_threshold_triage(
    payload: &Value,
    options: &Value,
    execution_id: &str,
    logical_timestamp_ms: u64,
    air_gap_probe: Option<Value>,
) -> Result<Value, String> {
    let device_id = extract_config_str(payload, options, "deviceId")
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "missing required field 'deviceId' in diagnostic payload".to_string())?;

    let run_id = extract_config_str(payload, options, "runId")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(execution_id);

    let broker_url = extract_config_str(payload, options, "brokerUrl").map(str::to_string);
    let online = extract_config_val(payload, options, "online")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let strict_cloud_required = extract_config_val(payload, options, "strictCloudRequired")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let degrade_immediately_on_outage =
        extract_config_val(payload, options, "degradeImmediatelyOnOutage")
            .and_then(Value::as_bool)
            .unwrap_or(false);

    let fault_code = extract_config_str(payload, options, "faultCode").unwrap_or("");
    let fault_desc_input = extract_config_str(payload, options, "faultDescription");
    let telemetry = extract_config_val(payload, options, "telemetry")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let thresholds = parse_thresholds(payload, options);
    let breaches = evaluate_thresholds(&telemetry, &thresholds);

    let (resolution_route, requires_cloud_llm, catalog_title, local_steps, interim_note) =
        if let Some(entry) = lookup_offline_catalog(fault_code) {
            (
                entry.resolution_route,
                entry.requires_cloud_llm,
                entry.title.to_string(),
                entry
                    .advisory_steps
                    .iter()
                    .map(|s| Value::String((*s).to_string()))
                    .collect::<Vec<_>>(),
                entry.interim_containment_note.to_string(),
            )
        } else if !fault_code.is_empty() || !breaches.is_empty() {
            (
                "cloud_assisted",
                true,
                fault_desc_input
                    .unwrap_or("Unclassified Equipment Fault")
                    .to_string(),
                vec![
                    json!("OFFLINE INTERIM CONTAINMENT: Engage manual hardware safety interlock (zero autonomous actuation)."),
                    json!("Record local telemetry snapshot and isolate instrument in safe manual standby."),
                    json!("Escalate to cloud-assisted diagnostics when connectivity is restored."),
                ],
                "Fault code not in offline local catalog; safe interim containment generated and cloud-assisted analysis requested.".to_string(),
            )
        } else {
            (
                "local_deterministic",
                false,
                "Nominal Telemetry Inspection".to_string(),
                vec![
                    json!("All local deterministic telemetry thresholds are within nominal Meridian tolerances."),
                    json!("No corrective service action required; log routine inspection sign-off."),
                ],
                "Instrument nominal; zero cloud connectivity required.".to_string(),
            )
        };

    let severity = if breaches.len() >= 2 || requires_cloud_llm {
        "high"
    } else if !breaches.is_empty() || !fault_code.is_empty() {
        "medium"
    } else {
        "nominal"
    };

    let technician_gate_id = extract_config_str(payload, options, "technicianGateId")
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("tech-gate-{run_id}-{device_id}"));

    let technician_delay_ms = extract_config_val(payload, options, "technicianDelayMs")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let duplicate_technician_event =
        extract_config_val(payload, options, "duplicateTechnicianEvent")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let technician_actor = extract_config_str(payload, options, "technicianActor")
        .unwrap_or("field-tech-meridian-01");
    let require_technician_ack = extract_config_val(payload, options, "requireTechnicianAck")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let local_procedure = json!({
        "catalogFaultCode": fault_code,
        "title": fault_desc_input.unwrap_or(&catalog_title),
        "resolutionRoute": resolution_route,
        "advisoryOnly": true,
        "autonomousActuationAttempted": false,
        "steps": local_steps,
        "interimContainmentNote": interim_note,
        "safetyNotice": SAFETY_NOTICE
    });

    let offline_final_status = if requires_cloud_llm {
        "offline_interim_containment_deferred"
    } else {
        "offline_resolved_advisory"
    };

    let mut out = json!({
        "schemaVersion": 1,
        "completedStage": "local-threshold-triage",
        "deviceId": device_id,
        "runId": run_id,
        "brokerUrl": broker_url,
        "online": online,
        "strictCloudRequired": strict_cloud_required,
        "degradeImmediatelyOnOutage": degrade_immediately_on_outage,
        "faultCode": fault_code,
        "faultDescription": fault_desc_input.unwrap_or(&catalog_title),
        "resolutionRoute": resolution_route,
        "requiresCloudLlm": requires_cloud_llm,
        "severity": severity,
        "thresholdBreaches": breaches,
        "nominalThresholds": {
            "maxTemperatureK": thresholds.max_temperature_k,
            "minTemperatureK": thresholds.min_temperature_k,
            "maxVacuumPa": thresholds.max_vacuum_pa,
            "maxCalibrationOffsetNm": thresholds.max_calibration_offset_nm,
            "minComponentHealth": thresholds.min_component_health
        },
        "telemetry": telemetry,
        "localProcedure": local_procedure,
        "recommendedProcedure": local_procedure["steps"],
        "technicianGateId": technician_gate_id,
        "technicianDelayMs": technician_delay_ms,
        "duplicateTechnicianEvent": duplicate_technician_event,
        "technicianActor": technician_actor,
        "requireTechnicianAck": require_technician_ack,
        "cloudAnalysisUsed": false,
        "deferredSyncQueued": requires_cloud_llm && !online,
        "finalStatus": offline_final_status,
        "autonomousActuationAttempted": false,
        "advisoryOnly": true,
        "airGappedExecution": true,
        "externalHttpCallsMade": 0,
        "logicalTimestampMs": logical_timestamp_ms,
        "safetyNotice": SAFETY_NOTICE
    });

    if let Some(device_meta) = extract_config_val(payload, options, "device") {
        out["device"] = device_meta.clone();
    }
    if let Some(provider) = extract_config_str(payload, options, "provider") {
        out["provider"] = json!(provider);
    }
    if let Some(model) = extract_config_str(payload, options, "model") {
        out["model"] = json!(model);
    }
    for k in ["mockFault", "mockFaultByPhase"] {
        if let Some(v) = extract_config_val(payload, options, k) {
            if !v.is_null() {
                out[k] = v.clone();
            }
        }
    }
    if let Some(probe) = air_gap_probe {
        out["airGapBoundaryProbe"] = probe;
    }

    Ok(out)
}

#[cfg(target_arch = "wasm32")]
mod wasm_entry {
    use super::*;

    wit_bindgen::generate!({
        path: "wit/rippflow-handler-1.0.0.wit",
        world: "rippflow-handler",
    });

    use exports::rippflow::handler::guest::Guest;
    use rippflow::handler::host;
    use rippflow::handler::types::{
        ErrorKind, HandlerError, HandlerOutcome, HttpRequest, InvocationContext, LogLevel,
    };

    struct OfflineDiagnosticsHandler;

    impl Guest for OfflineDiagnosticsHandler {
        fn handle(ctx: InvocationContext) -> Result<HandlerOutcome, HandlerError> {
            let options: Value =
                serde_json::from_str(&ctx.options_json).unwrap_or_else(|_| json!({}));
            let payload: Value = ctx
                .payload_json
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_else(|| json!({}));

            // Optional negative security probe used exclusively by certification tests to
            // prove Wasmtime denies outbound HTTP when `httpOutbound.enabled == false`.
            let air_gap_probe = if extract_config_val(&payload, &options, "probeAirGapBoundary")
                .and_then(Value::as_bool)
                == Some(true)
            {
                let probe_res = host::http_invoke(&HttpRequest {
                    method: "GET".to_string(),
                    url: "http://127.0.0.1:9/air-gap-boundary-probe".to_string(),
                    headers: Vec::new(),
                    body: Vec::new(),
                    timeout_ms: Some(500),
                    idempotency_key: None,
                    sign_rippflow_auth: false,
                });
                match probe_res {
                    Err(err) if err.kind == ErrorKind::CapabilityDenied => Some(json!({
                        "attempted": true,
                        "deniedByHost": true,
                        "errorKind": "capability_denied",
                        "errorCode": err.code,
                        "message": err.message
                    })),
                    Err(err) => {
                        return Err(HandlerError {
                            kind: ErrorKind::Permanent,
                            code: "AIR_GAP_UNEXPECTED_ERROR_KIND".to_string(),
                            message: format!(
                                "Expected CapabilityDenied on air-gapped http_invoke probe, got {:?}: {}",
                                err.kind, err.message
                            ),
                            retry_after_ms: None,
                            details_json: None,
                        });
                    }
                    Ok(resp) => {
                        return Err(HandlerError {
                            kind: ErrorKind::Permanent,
                            code: "AIR_GAP_INVARIANT_VIOLATION".to_string(),
                            message: format!(
                                "Air-gapped guest unexpectedly received HTTP {} on http_invoke!",
                                resp.status
                            ),
                            retry_after_ms: None,
                            details_json: None,
                        });
                    }
                }
            } else {
                None
            };

            let result = run_local_threshold_triage(
                &payload,
                &options,
                &ctx.metadata.execution_id,
                ctx.metadata.logical_timestamp_ms,
                air_gap_probe,
            )
            .map_err(|msg| HandlerError {
                kind: ErrorKind::InvalidInput,
                code: "INVALID_DIAGNOSTIC_PAYLOAD".to_string(),
                message: msg,
                retry_after_ms: None,
                details_json: None,
            })?;

            let log_fields = json!({
                "deviceId": result["deviceId"],
                "faultCode": result["faultCode"],
                "resolutionRoute": result["resolutionRoute"],
                "requiresCloudLlm": result["requiresCloudLlm"],
                "breachCount": result["thresholdBreaches"].as_array().map_or(0, Vec::len),
                "autonomousActuationAttempted": false,
                "airGappedExecution": true
            });
            let _ = host::emit_log(
                LogLevel::Info,
                &format!(
                    "air-gapped offline triage completed for {} ({}) -> route={}",
                    result["deviceId"].as_str().unwrap_or("unknown"),
                    result["faultCode"].as_str().unwrap_or("none"),
                    result["resolutionRoute"].as_str().unwrap_or("unknown"),
                ),
                Some(&log_fields.to_string()),
            );

            let async_branching = options
                .get("asyncBranching")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let outcome = if async_branching {
                if result["requiresCloudLlm"].as_bool().unwrap_or(false) {
                    "needs_cloud".to_string()
                } else {
                    "local_resolved".to_string()
                }
            } else {
                "completed".to_string()
            };

            Ok(HandlerOutcome {
                outcome,
                output_pointer: None,
                payload_json: Some(result.to_string()),
                context_mutations_json: None,
                async_continuation: None,
            })
        }
    }

    export!(OfflineDiagnosticsHandler);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_deterministic_fault_routes_offline_with_zero_actuation() {
        let payload = json!({
            "deviceId": "MS-DEV-00001",
            "runId": "run-offline-1",
            "online": false,
            "faultCode": "E-THERM-401",
            "telemetry": {
                "temperatureK": 312.4,
                "pressurePa": 0.008,
                "calibrationOffsetNm": 0.08,
                "componentHealth": {
                    "cryoHead": 0.52,
                    "turboPump": 0.94,
                    "rfAmplifier": 0.97,
                    "opticsBench": 0.98
                }
            }
        });
        let out = run_local_threshold_triage(&payload, &json!({}), "exec-1", 1_764_756_000_000, None)
            .expect("triage succeeds");
        assert_eq!(out["resolutionRoute"], "local_deterministic");
        assert_eq!(out["requiresCloudLlm"], false);
        assert_eq!(out["autonomousActuationAttempted"], false);
        assert_eq!(out["airGappedExecution"], true);
        assert_eq!(out["externalHttpCallsMade"], 0);
        let breaches = out["thresholdBreaches"].as_array().unwrap();
        assert_eq!(breaches.len(), 2);
        assert_eq!(breaches[0]["code"], "TEMPERATURE_ABOVE_MAX");
        assert_eq!(breaches[1]["code"], "COMPONENT_HEALTH_DEGRADED");
        assert_eq!(breaches[1]["component"], "cryoHead");
    }

    #[test]
    fn cloud_assisted_fault_generates_interim_containment_checklist() {
        let payload = json!({
            "deviceId": "MS-DEV-00002",
            "runId": "run-cloud-1",
            "online": true,
            "brokerUrl": "http://127.0.0.1:41234",
            "faultCode": "E-VAC-204",
            "telemetry": {
                "temperatureK": 294.2,
                "pressurePa": 1.42,
                "calibrationOffsetNm": 0.08,
                "componentHealth": {
                    "cryoHead": 0.96,
                    "turboPump": 0.41,
                    "rfAmplifier": 0.97,
                    "opticsBench": 0.98
                }
            }
        });
        let out = run_local_threshold_triage(&payload, &json!({}), "exec-2", 1_764_756_000_000, None)
            .expect("triage succeeds");
        assert_eq!(out["resolutionRoute"], "cloud_assisted");
        assert_eq!(out["requiresCloudLlm"], true);
        assert_eq!(out["autonomousActuationAttempted"], false);
        assert_eq!(out["brokerUrl"], "http://127.0.0.1:41234");
        assert!(!out["localProcedure"]["steps"].as_array().unwrap().is_empty());
        let breaches = out["thresholdBreaches"].as_array().unwrap();
        assert_eq!(breaches.len(), 2);
        assert_eq!(breaches[0]["code"], "VACUUM_PRESSURE_ABOVE_MAX");
        assert_eq!(breaches[1]["component"], "turboPump");
    }

    #[test]
    fn all_six_meridian_fault_codes_route_deterministically() {
        for code in ["E-THERM-401", "E-CAL-109", "E-FLOW-308"] {
            let entry = lookup_offline_catalog(code).unwrap();
            assert_eq!(entry.resolution_route, "local_deterministic");
            assert!(!entry.requires_cloud_llm);
        }
        for code in ["E-VAC-204", "E-RF-512", "E-OPT-615"] {
            let entry = lookup_offline_catalog(code).unwrap();
            assert_eq!(entry.resolution_route, "cloud_assisted");
            assert!(entry.requires_cloud_llm);
        }
    }

    #[test]
    fn detects_low_temp_and_calibration_offset_breaches() {
        let telemetry = json!({
            "temperatureK": 2.9,
            "pressurePa": 0.01,
            "calibrationOffsetNm": 0.85,
            "componentHealth": {"opticsBench": 0.65}
        });
        let breaches = evaluate_thresholds(&telemetry, &TriageThresholds::default());
        assert_eq!(breaches.len(), 3);
        assert_eq!(breaches[0]["code"], "TEMPERATURE_BELOW_MIN");
        assert_eq!(breaches[1]["code"], "CALIBRATION_OFFSET_EXCEEDED");
        assert_eq!(breaches[2]["code"], "COMPONENT_HEALTH_DEGRADED");
    }

    #[test]
    fn missing_device_id_fails_validation() {
        let err = run_local_threshold_triage(&json!({}), &json!({}), "e", 1, None).unwrap_err();
        assert!(err.contains("deviceId"));
    }
}
