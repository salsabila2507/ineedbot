use ineedbot_core::{AgentEvent, ClientEnvelope};
use serde_json::Value;

/// Decodes one WebSocket text frame into a `ClientEnvelope`. A frame the protocol
/// does not recognise is answered with `AgentEvent::Error`: dropping it in silence
/// leaves the app waiting for an answer that never arrives.
pub fn decode_client_message(raw: &str) -> Result<ClientEnvelope, Box<AgentEvent>> {
    serde_json::from_str::<ClientEnvelope>(raw).map_err(|err| {
        Box::new(AgentEvent::Error {
            session_id: session_hint(raw),
            text: match frame_hint(raw) {
                Some(kind) => format!("Pesan {kind} tidak valid: {err}"),
                None => format!("Pesan client tidak dikenali: {err}"),
            },
        })
    })
}

/// The message type the client claimed, so the error says which message it was.
fn frame_hint(raw: &str) -> Option<String> {
    serde_json::from_str::<Value>(raw)
        .ok()?
        .get("type")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// The session the client claimed, so the error lands on the chat that sent it.
fn session_hint(raw: &str) -> String {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| {
            v.get("session_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "protocol".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn byok() -> serde_json::Value {
        serde_json::json!({
            "provider": "open_ai",
            "api_key": "k",
            "model": "m",
            "base_url": null
        })
    }

    fn task_with_mode(mode: &str) -> String {
        serde_json::json!({
            "type": "run_task",
            "session_id": "s-42",
            "prompt": "cek port",
            "byok": byok(),
            "permission_mode": mode
        })
        .to_string()
    }

    #[test]
    fn unknown_permission_mode_answers_with_an_error_naming_the_field() {
        let ev = decode_client_message(&task_with_mode("auto")).expect_err("must be rejected");
        match *ev {
            AgentEvent::Error { session_id, text } => {
                assert_eq!(session_id, "s-42");
                assert!(text.contains("run_task"), "text: {text}");
                assert!(text.contains("auto"), "text: {text}");
                assert!(text.contains("turbo"), "valid variants listed: {text}");
            }
            other => panic!("expected an error event, got {other:?}"),
        }
    }

    #[test]
    fn valid_permission_modes_still_decode() {
        for mode in ["ask", "always_ask", "turbo"] {
            let env = decode_client_message(&task_with_mode(mode)).expect(mode);
            assert!(matches!(env, ClientEnvelope::RunTask { .. }));
        }
    }

    #[test]
    fn an_unknown_type_is_answered_too() {
        let ev = decode_client_message(r#"{"type":"nope","session_id":"s-7"}"#)
            .expect_err("must be rejected");
        match *ev {
            AgentEvent::Error { session_id, text } => {
                assert_eq!(session_id, "s-7");
                assert!(text.contains("nope"), "text: {text}");
            }
            other => panic!("expected an error event, got {other:?}"),
        }
    }

    #[test]
    fn a_frame_that_is_not_json_falls_back_to_the_protocol_session() {
        let ev = decode_client_message("bukan json").expect_err("must be rejected");
        match *ev {
            AgentEvent::Error { session_id, .. } => assert_eq!(session_id, "protocol"),
            other => panic!("expected an error event, got {other:?}"),
        }
    }
}
