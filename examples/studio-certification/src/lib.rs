//! WASI 0.2 Component Model entrypoint (`rippflow:handler@1.0.0`) for Bookcicle
//! Studio App Release Certification (`wasm-micro`).

pub mod certification;

#[cfg(target_arch = "wasm32")]
mod wasm_guest {
    wit_bindgen::generate!({
        path: "wit/rippflow-handler-1.0.0.wit",
        world: "rippflow-handler",
    });

    use crate::certification::execute_phase;
    use exports::rippflow::handler::guest::Guest;
    use rippflow::handler::host;
    use rippflow::handler::types::{
        ErrorKind, HandlerError, HandlerOutcome, InvocationContext, LogLevel,
    };
    use serde_json::{json, Value};

    struct CertifyHandler;

    impl Guest for CertifyHandler {
        fn handle(ctx: InvocationContext) -> Result<HandlerOutcome, HandlerError> {
            let options: Value =
                serde_json::from_str(&ctx.options_json).unwrap_or_else(|_| json!({}));
            let payload: Value = ctx
                .payload_json
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_else(|| json!({}));

            let track = options
                .get("track")
                .and_then(Value::as_str)
                .unwrap_or(ctx.metadata.phase.as_str());

            let _ = host::emit_log(
                LogLevel::Info,
                &format!("executing certification phase '{track}' in portable wasm-micro"),
                Some(
                    &json!({
                        "phase": ctx.metadata.phase,
                        "track": track,
                        "runtimeGroup": ctx.metadata.runtime_group,
                        "runtimeEnv": ctx.metadata.runtime_env,
                    })
                    .to_string(),
                ),
            );

            match execute_phase(track, &ctx.metadata.execution_id, &options, &payload) {
                Ok(result) => Ok(HandlerOutcome {
                    outcome: "completed".to_string(),
                    output_pointer: None,
                    payload_json: Some(result.to_string()),
                    context_mutations_json: None,
                    async_continuation: None,
                }),
                Err(message) => Err(HandlerError {
                    kind: ErrorKind::InvalidInput,
                    code: "CERTIFICATION_INVALID_INPUT".to_string(),
                    message,
                    retry_after_ms: None,
                    details_json: None,
                }),
            }
        }
    }

    export!(CertifyHandler);
}
