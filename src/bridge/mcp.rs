use crate::bridge::dispatcher::{all_tool_descriptors, dispatch_request, list_resources, read_resource, BridgeHostContext};
use crate::bridge::ipc::{ensure_local_http_token, NamedPipeClient, DEFAULT_PIPE_NAME};
use crate::bridge::permissions::sanitize_client_id;
use crate::bridge::protocol::{BridgeError, BridgeRequest, BridgeResponse, ClientIdentity};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-03-26", "2024-11-05", "2024-10-07"];

pub trait McpBackend {
    fn execute(&mut self, req: &BridgeRequest) -> BridgeResponse;
}

pub struct PipeMcpBackend {
    pub pipe_name: String,
}

impl Default for PipeMcpBackend {
    fn default() -> Self {
        Self {
            pipe_name: DEFAULT_PIPE_NAME.to_string(),
        }
    }
}

impl McpBackend for PipeMcpBackend {
    fn execute(&mut self, req: &BridgeRequest) -> BridgeResponse {
        match NamedPipeClient::send(&self.pipe_name, req, 4000) {
            Ok(resp) => resp,
            Err(msg) => BridgeResponse::err(req.id.clone(), BridgeError::internal(msg)),
        }
    }
}

pub struct InProcessMcpBackend<'a>(pub &'a mut dyn BridgeHostContext);

impl<'a> McpBackend for InProcessMcpBackend<'a> {
    fn execute(&mut self, req: &BridgeRequest) -> BridgeResponse {
        dispatch_request(self.0, req)
    }
}

pub struct McpServer {
    pub client: ClientIdentity,
    pub initialized: bool,
    pub negotiated_version: String,
    cancelled_ids: Arc<Mutex<HashSet<String>>>,
}

impl McpServer {
    pub fn new(default_client_id: Option<String>) -> Self {
        let cid = default_client_id
            .map(|s| sanitize_client_id(&s))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "mcp-client".to_string());
        Self {
            client: ClientIdentity {
                client_id: cid.clone(),
                client_name: Some(cid),
                client_version: None,
                transport: Some("mcp-stdio".to_string()),
            },
            initialized: false,
            negotiated_version: SUPPORTED_PROTOCOL_VERSIONS[0].to_string(),
            cancelled_ids: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    pub fn handle_json_rpc_line<B: McpBackend>(&mut self, line: &str, backend: &mut B) -> Option<Value> {
        let parsed: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {}", e) }
                }));
            }
        };

        let id = parsed.get("id").cloned();
        let method = match parsed.get("method").and_then(|v| v.as_str()) {
            Some(m) => m,
            None => {
                return id.map(|req_id| {
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": { "code": -32600, "message": "Invalid Request: missing method" }
                    })
                });
            }
        };
        let params = parsed.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications have no id and require no JSON-RPC response
        if id.is_none() || id == Some(Value::Null) {
            match method {
                "notifications/initialized" => {
                    self.initialized = true;
                }
                "notifications/cancelled" => {
                    if let Some(cid) = params.get("requestId").map(id_to_string) {
                        if let Ok(mut g) = self.cancelled_ids.lock() {
                            if g.len() > 256 {
                                g.clear();
                            }
                            g.insert(cid);
                        }
                    }
                }
                _ => {}
            }
            return None;
        }

        let req_id = id.unwrap();
        let req_id_str = id_to_string(&req_id);
        if let Ok(mut g) = self.cancelled_ids.lock() {
            if g.remove(&req_id_str) {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": { "code": -32800, "message": "Request cancelled" }
                }));
            }
        }

        let resp = match method {
            "initialize" => {
                let requested_ver = params
                    .get("protocolVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or(SUPPORTED_PROTOCOL_VERSIONS[0]);
                if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested_ver) {
                    self.negotiated_version = requested_ver.to_string();
                } else {
                    self.negotiated_version = SUPPORTED_PROTOCOL_VERSIONS[0].to_string();
                }
                if let Some(info) = params.get("clientInfo").and_then(|v| v.as_object()) {
                    if let Some(name) = info.get("name").and_then(|v| v.as_str()) {
                        let clean = sanitize_client_id(name);
                        if self.client.client_id == "mcp-client" {
                            self.client.client_id = clean;
                        }
                        self.client.client_name = Some(name.to_string());
                    }
                    if let Some(ver) = info.get("version").and_then(|v| v.as_str()) {
                        self.client.client_version = Some(ver.to_string());
                    }
                }
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "protocolVersion": self.negotiated_version,
                        "capabilities": {
                            "tools": { "listChanged": false },
                            "resources": { "subscribe": false, "listChanged": false }
                        },
                        "serverInfo": {
                            "name": "xflot-ai-bridge",
                            "version": env!("CARGO_PKG_VERSION")
                        },
                        "instructions": "xflot AI Bridge controls xflot Dynamic Island, Notes, Tasks, Focus routines, Media sessions, System telemetry, Liquid Glass appearance, Custom Widgets, and AI Agent live activities."
                    }
                })
            }
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {}
            }),
            "tools/list" => {
                let tools: Vec<Value> = all_tool_descriptors()
                    .into_iter()
                    .map(|t| {
                        json!({
                            "name": t.name,
                            "description": format!("[{} | perm: {}] {}", t.category, t.required_permission, t.description),
                            "inputSchema": t.input_schema,
                            "annotations": {
                                "readOnlyHint": t.required_permission == "read_state",
                                "destructiveHint": t.destructive,
                                "openWorldHint": false
                            }
                        })
                    })
                    .collect();
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": { "tools": tools }
                })
            }
            "tools/call" => {
                let Some(tool_name) = params.get("name").and_then(|v| v.as_str()) else {
                    return Some(json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": { "code": -32602, "message": "Missing tool 'name' in tools/call" }
                    }));
                };
                let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                let bridge_req = BridgeRequest {
                    id: req_id_str,
                    client: self.client.clone(),
                    method: tool_name.to_string(),
                    params: args,
                };
                let br = backend.execute(&bridge_req);
                if br.ok {
                    let val = br.result.unwrap_or_else(|| json!({}));
                    let text = serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".into());
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": val,
                            "isError": false
                        }
                    })
                } else {
                    let err = br.error.unwrap_or_else(|| BridgeError::internal("Tool call failed"));
                    let err_json = serde_json::to_string_pretty(&err).unwrap_or_else(|_| err.message.clone());
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {
                            "content": [{ "type": "text", "text": err_json }],
                            "structuredContent": err,
                            "isError": true
                        }
                    })
                }
            }
            "resources/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "resources": list_resources() }
            }),
            "resources/templates/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "resourceTemplates": [] }
            }),
            "resources/read" => {
                let Some(uri) = params.get("uri").and_then(|v| v.as_str()) else {
                    return Some(json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": { "code": -32602, "message": "Missing resource 'uri'" }
                    }));
                };
                let method_opt = match uri {
                    "xflot://state" => Some("state.get"),
                    "xflot://notes" => Some("notes.list"),
                    "xflot://tasks" => Some("tasks.list"),
                    "xflot://focus" => Some("focus.get_state"),
                    "xflot://media" => Some("media.get_sessions"),
                    "xflot://system" => Some("system.get_overview"),
                    "xflot://appearance" => Some("appearance.get"),
                    "xflot://widgets" => Some("widgets.list"),
                    "xflot://agents" => Some("agents.list"),
                    "xflot://events" => Some("events.poll"),
                    _ => None,
                };
                let Some(m) = method_opt else {
                    return Some(json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": { "code": -32002, "message": format!("Resource not found: {}", uri) }
                    }));
                };
                let br = backend.execute(&BridgeRequest {
                    id: req_id_str,
                    client: self.client.clone(),
                    method: m.to_string(),
                    params: json!({}),
                });
                if br.ok {
                    let txt = serde_json::to_string_pretty(&br.result.unwrap_or_else(|| json!({})))
                        .unwrap_or_else(|_| "{}".into());
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {
                            "contents": [{
                                "uri": uri,
                                "mimeType": "application/json",
                                "text": txt
                            }]
                        }
                    })
                } else {
                    let err = br.error.unwrap_or_else(|| BridgeError::internal("Resource read failed"));
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": { "code": -32001, "message": err.message }
                    })
                }
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": { "code": -32601, "message": format!("Method not found: {}", method) }
            }),
        };

        Some(resp)
    }
}

pub fn run_stdio_server(pipe_name: String, client_id: Option<String>) -> Result<(), String> {
    let mut srv = McpServer::new(client_id);
    let mut backend = PipeMcpBackend { pipe_name };
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let reader = BufReader::new(stdin.lock());
    let mut out = stdout.lock();

    for line_res in reader.lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(e) => return Err(format!("stdin read error: {}", e)),
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(resp) = srv.handle_json_rpc_line(trimmed, &mut backend) {
            let encoded = serde_json::to_string(&resp).map_err(|e| e.to_string())?;
            writeln!(out, "{}", encoded).map_err(|e| e.to_string())?;
            out.flush().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Optional authenticated local-only HTTP MCP transport (strictly bound to loopback `127.0.0.1`).
/// Requires `Authorization: Bearer <token>` matching `%APPDATA%\xflot\bridge_token`.
pub fn run_local_http_server(
    bind_addr: &str,
    pipe_name: String,
    client_id: Option<String>,
) -> Result<(), String> {
    let addr: SocketAddr = bind_addr
        .parse()
        .map_err(|e| format!("Invalid bind address '{}': {}", bind_addr, e))?;
    if !addr.ip().is_loopback() {
        return Err("Refusing to bind non-loopback address; local HTTP MCP transport is strictly loopback-only (127.0.0.1)".to_string());
    }
    let token = ensure_local_http_token()?;
    let listener = TcpListener::bind(addr).map_err(|e| format!("HTTP bind failed: {}", e))?;
    eprintln!(
        "[xflot-mcp] Authenticated local HTTP MCP listening on http://{} (Bearer token in bridge_token)",
        addr
    );

    let srv = Arc::new(Mutex::new(McpServer::new(client_id)));
    for stream_res in listener.incoming() {
        let Ok(mut stream) = stream_res else {
            continue;
        };
        let tok = token.clone();
        let pname = pipe_name.clone();
        let srv_c = srv.clone();
        std::thread::spawn(move || {
            handle_http_conn(&mut stream, &tok, &pname, &srv_c);
        });
    }
    Ok(())
}

fn handle_http_conn(
    stream: &mut TcpStream,
    expected_token: &str,
    pipe_name: &str,
    srv: &Arc<Mutex<McpServer>>,
) {
    let mut buf = [0u8; 65536];
    let Ok(n) = stream.read(&mut buf) else {
        return;
    };
    if n == 0 {
        return;
    }
    let req_str = String::from_utf8_lossy(&buf[..n]);
    let Some((head, body)) = req_str.split_once("\r\n\r\n") else {
        let _ = write_http_resp(stream, 400, "Bad Request", r#"{"error":"Malformed HTTP request"}"#);
        return;
    };
    let mut lines = head.lines();
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/");

    if method == "GET" && path == "/health" {
        let _ = write_http_resp(stream, 200, "OK", r#"{"ok":true,"server":"xflot-ai-bridge"}"#);
        return;
    }

    let mut auth_ok = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("Authorization") {
                if let Some(tok) = v.trim().strip_prefix("Bearer ") {
                    if constant_time_eq(tok.trim().as_bytes(), expected_token.as_bytes()) {
                        auth_ok = true;
                    }
                }
            }
        }
    }
    if !auth_ok {
        let _ = write_http_resp(stream, 401, "Unauthorized", r#"{"error":"Missing or invalid Bearer token"}"#);
        return;
    }

    if method != "POST" || (path != "/mcp" && path != "/") {
        let _ = write_http_resp(stream, 404, "Not Found", r#"{"error":"Use POST /mcp"}"#);
        return;
    }

    let mut backend = PipeMcpBackend {
        pipe_name: pipe_name.to_string(),
    };
    let mut guard = match srv.lock() {
        Ok(g) => g,
        Err(_) => {
            let _ = write_http_resp(stream, 500, "Internal Server Error", r#"{"error":"Lock poisoned"}"#);
            return;
        }
    };
    guard.client.transport = Some("mcp-http-local".to_string());
    match guard.handle_json_rpc_line(body.trim(), &mut backend) {
        Some(resp) => {
            let txt = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".into());
            let _ = write_http_resp(stream, 200, "OK", &txt);
        }
        None => {
            let _ = write_http_resp(stream, 202, "Accepted", "");
        }
    }
}

fn write_http_resp(stream: &mut TcpStream, code: u16, reason: &str, body: &str) -> std::io::Result<()> {
    let hdr = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        code,
        reason,
        body.len(),
        body
    );
    stream.write_all(hdr.as_bytes())?;
    stream.flush()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn id_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

#[allow(dead_code)]
fn _keep_read_resource(host: &mut dyn BridgeHostContext, client: &ClientIdentity, uri: &str) -> Result<Value, BridgeError> {
    read_resource(host, client, uri)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::dispatcher::HeadlessBridgeHost;

    #[test]
    fn mcp_stdio_initialize_tools_list_call_resources_and_cancellation() {
        let mut host = HeadlessBridgeHost::default();
        host.bridge.permissions.grant_workspace_defaults("claude-code");
        let mut backend = InProcessMcpBackend(&mut host);
        let mut srv = McpServer::new(Some("claude-code".into()));

        // 1. Initialize + capability negotiation
        let init = srv
            .handle_json_rpc_line(
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","clientInfo":{"name":"Claude Code","version":"1.0"}}}"#,
                &mut backend,
            )
            .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert!(srv.handle_json_rpc_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#, &mut backend).is_none());

        // 2. Discover tools
        let list = srv
            .handle_json_rpc_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#, &mut backend)
            .unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert!(tools.iter().any(|t| t["name"] == "notes.create"));
        assert!(tools.iter().any(|t| t["name"] == "widgets.create"));

        // 3. Call tool with invalid schema -> structured isError=true
        let bad_call = srv
            .handle_json_rpc_line(
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"notes.create","arguments":{}}}"#,
                &mut backend,
            )
            .unwrap();
        assert_eq!(bad_call["result"]["isError"], true);

        // 4. Call tool validly
        let good_call = srv
            .handle_json_rpc_line(
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"notes.create","arguments":{"title":"MCP Note","content":"Hello MCP"}}}"#,
                &mut backend,
            )
            .unwrap();
        assert_eq!(good_call["result"]["isError"], false);
        assert_eq!(good_call["result"]["structuredContent"]["note"]["title"], "MCP Note");

        // 5. Resources list & read
        let res_list = srv
            .handle_json_rpc_line(r#"{"jsonrpc":"2.0","id":5,"method":"resources/list"}"#, &mut backend)
            .unwrap();
        assert!(!res_list["result"]["resources"].as_array().unwrap().is_empty());
        let res_read = srv
            .handle_json_rpc_line(
                r#"{"jsonrpc":"2.0","id":6,"method":"resources/read","params":{"uri":"xflot://notes"}}"#,
                &mut backend,
            )
            .unwrap();
        let txt = res_read["result"]["contents"][0]["text"].as_str().unwrap();
        assert!(txt.contains("MCP Note"));

        // 6. Cancellation notification
        assert!(srv.handle_json_rpc_line(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":99}}"#, &mut backend).is_none());
        let cancelled = srv
            .handle_json_rpc_line(r#"{"jsonrpc":"2.0","id":99,"method":"ping"}"#, &mut backend)
            .unwrap();
        assert_eq!(cancelled["error"]["code"], -32800);
    }
}
