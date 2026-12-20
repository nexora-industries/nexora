//! Minimal JSON Schema validation for tool arguments and the final
//! structured answer. Same subset the existing workflow agent accepts:
//! type/enum/const/required/properties/additionalProperties and size bounds.

use serde_json::Value;

fn schema_type(schema: &Value) -> Option<String> {
    match schema.get("type") {
        Some(Value::String(t)) => Some(t.clone()),
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .find(|t| *t != "null")
            .map(str::to_owned)
            .or_else(|| types.iter().find_map(Value::as_str).map(str::to_owned)),
        _ => {
            if schema.get("properties").is_some() {
                Some("object".to_owned())
            } else if schema.get("items").is_some() {
                Some("array".to_owned())
            } else {
                None
            }
        }
    }
}

fn type_matches(expected: &str, value: &Value) -> bool {
    match expected {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => false,
    }
}

#[allow(clippy::too_many_lines)]
pub fn validate_structured(schema: &Value, value: &Value) -> Result<(), String> {
    validate_at(schema, value, "$", 0)
}

fn validate_at(schema: &Value, value: &Value, path: &str, depth: usize) -> Result<(), String> {
    if depth > 16 {
        return Err(format!("{path} 结构嵌套过深"));
    }
    match schema {
        Value::Bool(true) => return Ok(()),
        Value::Bool(false) => return Err(format!("{path} 不允许任何值")),
        _ => {}
    }
    if let Some(constant) = schema.get("const")
        && value != constant
    {
        return Err(format!("{path} 不等于固定值"));
    }
    if let Some(Value::Array(options)) = schema.get("enum")
        && !options.contains(value)
    {
        return Err(format!("{path} 不在允许的枚举中"));
    }
    let expected_types: Vec<String> = match schema.get("type") {
        Some(Value::String(t)) => vec![t.clone()],
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => schema_type(schema).into_iter().collect(),
    };
    if !expected_types.is_empty()
        && !expected_types
            .iter()
            .any(|expected| type_matches(expected, value))
    {
        return Err(format!("{path} 类型应为 {}", expected_types.join(" 或 ")));
    }
    match value {
        Value::Object(map) => {
            if let Some(Value::Array(required)) = schema.get("required") {
                for key in required.iter().filter_map(Value::as_str) {
                    if !map.contains_key(key) {
                        return Err(format!("缺少必填字段 {key}"));
                    }
                }
            }
            if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
                for (key, property_schema) in properties {
                    if let Some(property_value) = map.get(key) {
                        validate_at(
                            property_schema,
                            property_value,
                            &format!("{path}.{key}"),
                            depth + 1,
                        )?;
                    }
                }
            }
            if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
                let allowed = schema
                    .get("properties")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                if let Some(extra) = map.keys().find(|key| !allowed.contains_key(*key)) {
                    return Err(format!("{path}.{extra} 不是允许的字段"));
                }
            }
        }
        Value::Array(items) => {
            if let Some(min) = schema.get("minItems").and_then(Value::as_u64)
                && items.len() < min as usize
            {
                return Err(format!("{path} 元素过少"));
            }
            if let Some(max) = schema.get("maxItems").and_then(Value::as_u64)
                && items.len() > max as usize
            {
                return Err(format!("{path} 元素过多"));
            }
            if let Some(Value::Array(tuple)) = schema.get("items") {
                for (index, (item_schema, item_value)) in tuple.iter().zip(items.iter()).enumerate()
                {
                    validate_at(
                        item_schema,
                        item_value,
                        &format!("{path}[{index}]"),
                        depth + 1,
                    )?;
                }
            } else if let Some(item_schema) = schema.get("items") {
                for (index, item_value) in items.iter().enumerate() {
                    validate_at(
                        item_schema,
                        item_value,
                        &format!("{path}[{index}]"),
                        depth + 1,
                    )?;
                }
            }
        }
        Value::String(text) => {
            if let Some(min) = schema.get("minLength").and_then(Value::as_u64)
                && text.chars().count() < min as usize
            {
                return Err(format!("{path} 长度不足"));
            }
            if let Some(max) = schema.get("maxLength").and_then(Value::as_u64)
                && text.chars().count() > max as usize
            {
                return Err(format!("{path} 长度超出"));
            }
        }
        Value::Number(number) => {
            if let Some(min) = schema.get("minimum").and_then(Value::as_f64)
                && number.as_f64().is_some_and(|value| value < min)
            {
                return Err(format!("{path} 小于最小值"));
            }
            if let Some(max) = schema.get("maximum").and_then(Value::as_f64)
                && number.as_f64().is_some_and(|value| value > max)
            {
                return Err(format!("{path} 大于最大值"));
            }
        }
        _ => {}
    }
    Ok(())
}

/// Accepts plain JSON, a ```json fence, or a fenced block. Mirrors the
/// existing workflow-agent behaviour so the unified runtime does not become
/// stricter/looser by accident.
pub fn parse_model_json(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    let trimmed = trimmed.strip_prefix("```json").unwrap_or(trimmed);
    let trimmed = trimmed.strip_prefix("```").unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix("```").unwrap_or(trimmed).trim();
    serde_json::from_str(trimmed).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_required_and_types() {
        let schema = json!({
            "type":"object",
            "properties":{"path":{"type":"string"}},
            "required":["path"],
            "additionalProperties":false
        });
        assert!(validate_structured(&schema, &json!({"path":"a"})).is_ok());
        assert!(validate_structured(&schema, &json!({})).is_err());
        assert!(validate_structured(&schema, &json!({"path":1})).is_err());
        assert!(validate_structured(&schema, &json!({"path":"a","x":1})).is_err());
    }

    #[test]
    fn parses_fenced_json() {
        assert_eq!(
            parse_model_json("```json\n{\"a\":1}\n```"),
            Some(json!({"a": 1}))
        );
        assert!(parse_model_json("not json").is_none());
    }
}
