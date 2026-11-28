use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientIdentity {
    pub client_id: String,
    #[serde(default)]
    pub client_name: Option<String>,
    #[serde(default)]
    pub client_version: Option<String>,
    #[serde(default)]
    pub transport: Option<String>,
}

impl Default for ClientIdentity {
    fn default() -> Self {
        Self {
            client_id: "unknown".to_string(),
            client_name: None,
            client_version: None,
            transport: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeRequest {
    pub id: String,
    pub client: ClientIdentity,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeError {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub exit_code: i32,
    #[serde(default)]
    pub details: Option<Value>,
}

impl BridgeError {
    pub fn invalid_input(msg: impl Into<String>) -> Self {
        Self {
            code: "INVALID_INPUT".to_string(),
            message: msg.into(),
            exit_code: 2,
            details: None,
        }
    }

    pub fn permission_denied(msg: impl Into<String>) -> Self {
        Self {
            code: "PERMISSION_DENIED".to_string(),
            message: msg.into(),
            exit_code: 3,
            details: None,
        }
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self {
            code: "NOT_FOUND".to_string(),
            message: msg.into(),
            exit_code: 4,
            details: None,
        }
    }

    pub fn conflict(msg: impl Into<String>) -> Self {
        Self {
            code: "CONFLICT".to_string(),
            message: msg.into(),
            exit_code: 4,
            details: None,
        }
    }

    pub fn rate_limited(msg: impl Into<String>) -> Self {
        Self {
            code: "RATE_LIMITED".to_string(),
            message: msg.into(),
            exit_code: 1,
            details: None,
        }
    }

    pub fn disabled(msg: impl Into<String>) -> Self {
        Self {
            code: "BRIDGE_DISABLED".to_string(),
            message: msg.into(),
            exit_code: 1,
            details: None,
        }
    }

    pub fn internal(msg: impl Into<String>) -> Self {
        Self {
            code: "INTERNAL_ERROR".to_string(),
            message: msg.into(),
            exit_code: 1,
            details: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeResponse {
    pub id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<BridgeError>,
}

impl BridgeResponse {
    pub fn ok(id: impl Into<String>, result: Value) -> Self {
        Self {
            id: id.into(),
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: impl Into<String>, error: BridgeError) -> Self {
        Self {
            id: id.into(),
            ok: false,
            result: None,
            error: Some(error),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDescriptor {
    pub name: String,
    pub category: String,
    pub description: String,
    pub required_permission: String,
    pub sensitive: bool,
    pub destructive: bool,
    pub input_schema: Value,
}

/// Validates a JSON input `Value` against a subset of JSON Schema Draft-07/2020-12
/// used by all xflot MCP & CLI tool definitions.
pub fn validate_json_schema(schema: &Value, input: &Value) -> Result<(), String> {
    validate_node(schema, input, "$")
}

fn validate_node(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    let Some(obj) = schema.as_object() else {
        return Ok(());
    };

    if let Some(enum_vals) = obj.get("enum").and_then(|v| v.as_array()) {
        if !enum_vals.iter().any(|e| e == value) {
            return Err(format!("{}: value must be one of {:?}", path, enum_vals));
        }
    }

    if let Some(ty) = obj.get("type").and_then(|v| v.as_str()) {
        match ty {
            "object" => {
                let Some(map) = value.as_object() else {
                    return Err(format!("{}: expected object", path));
                };
                if let Some(req) = obj.get("required").and_then(|v| v.as_array()) {
                    for r in req {
                        if let Some(key) = r.as_str() {
                            if !map.contains_key(key) {
                                return Err(format!("{}.{}: missing required field", path, key));
                            }
                        }
                    }
                }
                let props = obj.get("properties").and_then(|v| v.as_object());
                let allow_extra = obj
                    .get("additionalProperties")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                for (k, v) in map {
                    if let Some(prop_map) = props {
                        if let Some(sub_schema) = prop_map.get(k) {
                            validate_node(sub_schema, v, &format!("{}.{}", path, k))?;
                        } else if !allow_extra {
                            return Err(format!("{}.{}: unknown property", path, k));
                        }
                    }
                }
            }
            "array" => {
                let Some(arr) = value.as_array() else {
                    return Err(format!("{}: expected array", path));
                };
                if let Some(min_i) = obj.get("minItems").and_then(|v| v.as_u64()) {
                    if (arr.len() as u64) < min_i {
                        return Err(format!("{}: expected at least {} items", path, min_i));
                    }
                }
                if let Some(max_i) = obj.get("maxItems").and_then(|v| v.as_u64()) {
                    if (arr.len() as u64) > max_i {
                        return Err(format!("{}: expected at most {} items", path, max_i));
                    }
                }
                if let Some(item_schema) = obj.get("items") {
                    for (idx, item) in arr.iter().enumerate() {
                        validate_node(item_schema, item, &format!("{}[{}]", path, idx))?;
                    }
                }
            }
            "string" => {
                let Some(s) = value.as_str() else {
                    return Err(format!("{}: expected string", path));
                };
                let len = s.chars().count() as u64;
                if let Some(min_l) = obj.get("minLength").and_then(|v| v.as_u64()) {
                    if len < min_l {
                        return Err(format!("{}: string shorter than minLength {}", path, min_l));
                    }
                }
                if let Some(max_l) = obj.get("maxLength").and_then(|v| v.as_u64()) {
                    if len > max_l {
                        return Err(format!("{}: string exceeds maxLength {}", path, max_l));
                    }
                }
            }
            "integer" => {
                let Some(n) = value.as_i64().or_else(|| value.as_u64().and_then(|u| i64::try_from(u).ok())) else {
                    return Err(format!("{}: expected integer", path));
                };
                if let Some(min_v) = obj.get("minimum").and_then(|v| v.as_f64()) {
                    if (n as f64) < min_v {
                        return Err(format!("{}: {} < minimum {}", path, n, min_v));
                    }
                }
                if let Some(max_v) = obj.get("maximum").and_then(|v| v.as_f64()) {
                    if (n as f64) > max_v {
                        return Err(format!("{}: {} > maximum {}", path, n, max_v));
                    }
                }
            }
            "number" => {
                let Some(n) = value.as_f64() else {
                    return Err(format!("{}: expected number", path));
                };
                if !n.is_finite() {
                    return Err(format!("{}: number must be finite", path));
                }
                if let Some(min_v) = obj.get("minimum").and_then(|v| v.as_f64()) {
                    if n < min_v {
                        return Err(format!("{}: {} < minimum {}", path, n, min_v));
                    }
                }
                if let Some(max_v) = obj.get("maximum").and_then(|v| v.as_f64()) {
                    if n > max_v {
                        return Err(format!("{}: {} > maximum {}", path, n, max_v));
                    }
                }
            }
            "boolean" => {
                if !value.is_boolean() {
                    return Err(format!("{}: expected boolean", path));
                }
            }
            "null" => {
                if !value.is_null() {
                    return Err(format!("{}: expected null", path));
                }
            }
            _ => {}
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn schema_validator_checks_types_required_enum_and_bounds() {
        let schema = json!({
            "type": "object",
            "required": ["title", "minutes"],
            "additionalProperties": false,
            "properties": {
                "title": { "type": "string", "minLength": 1, "maxLength": 40 },
                "minutes": { "type": "integer", "minimum": 1, "maximum": 120 },
                "mode": { "type": "string", "enum": ["focus", "short_break", "long_break"] }
            }
        });
        assert!(validate_json_schema(&schema, &json!({"title": "Deep Work", "minutes": 45, "mode": "focus"})).is_ok());
        assert!(validate_json_schema(&schema, &json!({"title": "", "minutes": 45})).is_err());
        assert!(validate_json_schema(&schema, &json!({"title": "Ok", "minutes": 200})).is_err());
        assert!(validate_json_schema(&schema, &json!({"title": "Ok", "minutes": 10, "extra": true})).is_err());
        assert!(validate_json_schema(&schema, &json!({"title": "Ok", "minutes": 10, "mode": "bad"})).is_err());
    }
}
