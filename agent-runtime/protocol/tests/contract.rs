//! Golden-wire contract checks. These are the first gate both the standalone
//! agent and the manager must pass before their implementation is trusted.

use nexora_agent_protocol::*;
use serde_json::Value;
use uuid::Uuid;

fn fixture(name: &str) -> Value {
    let text = std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    serde_json::from_str(&text).unwrap()
}

fn assert_roundtrip<T>(name: &str)
where
    T: serde::de::DeserializeOwned + serde::Serialize,
{
    let value = fixture(name);
    let typed: T = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(&typed).unwrap(), value, "{name}");
}

#[test]
fn protocol_v1_is_the_only_supported_version() {
    assert_eq!(PROTOCOL_VERSION, 1);
    assert!(check_protocol_version(1));
    assert!(!check_protocol_version(2));
}

#[test]
fn fixtures_roundtrip_through_typed_contract() {
    assert_roundtrip::<BootstrapRequest>("bootstrap_request.json");
    assert_roundtrip::<BootstrapResponse>("bootstrap_response.json");
    assert_roundtrip::<EventBatchRequest>("event_batch_request.json");
    assert_roundtrip::<EventBatchResponse>("event_batch_response.json");
    assert_roundtrip::<AcceptInputsRequest>("accept_inputs_request.json");
    assert_roundtrip::<AcceptInputsResponse>("accept_inputs_response.json");
    assert_roundtrip::<StreamEvent>("stream_event.json");
    assert_roundtrip::<ModelRequest>("model_request.json");
    assert_roundtrip::<WorkspaceCommitRequest>("workspace_commit_request.json");
    assert_roundtrip::<WorkspaceCommitResponse>("workspace_commit_response.json");
    assert_roundtrip::<FinishRequest>("finish_request.json");
    assert_roundtrip::<FinishResponse>("finish_response.json");
    assert_roundtrip::<ErrorResponse>("error_response.json");
}

#[test]
fn event_batch_has_attempt_local_seq_and_nested_event_object() {
    let batch: EventBatchRequest =
        serde_json::from_value(fixture("event_batch_request.json")).unwrap();
    assert_eq!(batch.attempt, 1);
    assert_eq!(batch.events[0].client_seq, 1);
    assert_eq!(batch.events[0].event.event_type(), "message_created");

    let value = serde_json::to_value(&batch).unwrap();
    assert!(value["events"][0]["event"]["type"].is_string());
    assert!(value["events"][0]["event"]["payload"].is_object());
}

#[test]
fn public_stream_frame_has_cursor_and_event_type() {
    let frame: StreamEvent = serde_json::from_value(fixture("stream_event.json")).unwrap();
    assert_eq!(frame.seq, 5);
    assert_eq!(
        frame.run_id,
        Some(Uuid::from_u128(0x0a00_0000_0000_0000_0000_0000_0000_0001))
    );
    assert_eq!(frame.event.event_type(), "message_delta");

    let value = serde_json::to_value(&frame).unwrap();
    assert_eq!(value["event"]["type"], "message_delta");
    assert!(value["event"]["payload"]["delta"].is_string());
    assert_eq!(value["seq"], 5);
}

#[test]
fn model_stream_is_a_typed_sse_data_sequence() {
    let events: Vec<ModelStreamEvent> =
        serde_json::from_value(fixture("model_stream.json")).unwrap();
    assert_eq!(events[0].event_type(), "started");
    assert_eq!(events.last().unwrap().event_type(), "finished");
    let started = match &events[0] {
        ModelStreamEvent::Started(p) => p,
        _ => panic!("first model event must be started"),
    };
    assert_eq!(
        started.model_call_id,
        Uuid::from_u128(0x0a00_0000_0000_0000_0000_0000_0000_0015)
    );
}

#[test]
fn unknown_event_type_is_not_silently_accepted() {
    let bad = serde_json::json!({
        "client_seq": 1,
        "event": {"type": "made_up", "payload": {}}
    });
    let parsed: Result<AgentEvent, _> = serde_json::from_value(bad);
    assert!(parsed.is_err());
}

#[test]
fn message_created_may_omit_manager_owned_sequence() {
    let message: Message = serde_json::from_value(serde_json::json!({
        "id": "0a000000-0000-0000-0000-000000000009",
        "role": "assistant",
        "content": "",
        "status": "streaming",
        "created_at": "2026-12-18T00:00:00Z"
    }))
    .unwrap();
    assert_eq!(message.seq, None);
    assert!(message.tool_calls.is_empty());
}

#[test]
fn bundled_schema_has_both_directions_and_the_critical_envelopes() {
    let schema = nexora_agent_protocol::schema::schema_value();
    let defs = schema["$defs"].as_object().unwrap();
    for name in [
        "BootstrapResponse",
        "EventBatchRequest",
        "EventBatchResponse",
        "ModelRequest",
        "ModelStreamEvent",
        "WorkspaceCommitRequest",
        "FinishRequest",
        "RuntimeControl",
        "ErrorResponse",
    ] {
        assert!(defs.contains_key(name), "schema is missing {name}");
    }
    assert!(defs.contains_key("AgentEvent"));
    assert!(defs.contains_key("StreamEvent"));
    let agent_event = &defs["AgentEvent"]["properties"];
    assert!(agent_event["client_seq"].is_object());
    assert!(agent_event["event"].is_object());
}
