//! Machine-readable contract bundle. Run the `schema` binary to regenerate
//! `schema/agent-runtime-v1.schema.json`.

use schemars::{JsonSchema, schema_for};
use serde_json::Value;

use crate::requests::ContractEnvelope;

#[derive(JsonSchema)]
pub struct ContractBundle {
    pub envelope: ContractEnvelope,
}

/// Returns the complete JSON Schema document for protocol v1.
pub fn schema_value() -> Value {
    serde_json::to_value(schema_for!(ContractBundle)).expect("schema is JSON serialisable")
}

pub fn schema_json() -> String {
    serde_json::to_string_pretty(&schema_value()).expect("schema is JSON serialisable")
}
