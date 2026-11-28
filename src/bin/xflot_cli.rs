use serde_json::{json, Value};
use xflot::bridge::generate_client_config_snippet;
use xflot::bridge::ipc::{bridge_token_path, NamedPipeClient, DEFAULT_PIPE_NAME};
use xflot::bridge::mcp::{run_local_http_server, run_stdio_server};
use xflot::bridge::permissions::{BridgePermission, PermissionManager};
use xflot::bridge::protocol::{BridgeRequest, ClientIdentity};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        print_usage();
        return;
    }

    let mut json_mode = false;
    let mut client_id = "xflot-cli".to_string();
    let mut pipe_name = DEFAULT_PIPE_NAME.to_string();
    let mut positional: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => {
                json_mode = true;
                i += 1;
            }
            "--client" => {
                if let Some(v) = args.get(i + 1) {
                    client_id = v.clone();
                    i += 2;
                } else {
                    exit_err(json_mode, 2, "INVALID_INPUT", "--client requires a value");
                }
            }
            "--pipe" => {
                if let Some(v) = args.get(i + 1) {
                    pipe_name = v.clone();
                    i += 2;
                } else {
                    exit_err(json_mode, 2, "INVALID_INPUT", "--pipe requires a value");
                }
            }
            _ => {
                positional.push(args[i].clone());
                i += 1;
            }
        }
    }

    if positional.is_empty() {
        print_usage();
        return;
    }

    let cmd = positional[0].as_str();
    let rest = &positional[1..];

    // Local MCP server mode (stdio primary, optional loopback authenticated HTTP)
    if cmd == "mcp" {
        let http_bind = flag_val(rest, "--http");
        let cid_opt = Some(client_id);
        let res = if let Some(addr) = http_bind {
            run_local_http_server(&addr, pipe_name, cid_opt)
        } else {
            run_stdio_server(pipe_name, cid_opt)
        };
        if let Err(e) = res {
            eprintln!("[xflot-mcp] {}", e);
            std::process::exit(1);
        }
        return;
    }

    // Offline-capable bridge management helpers (config snippets, permission grant/revoke, token path)
    if cmd == "bridge" && !rest.is_empty() {
        match rest[0].as_str() {
            "config" => {
                let target = rest.get(1).map(|s| s.as_str()).unwrap_or("generic");
                let exe = std::env::current_exe()
                    .ok()
                    .map(|p| p.to_string_lossy().to_string());
                let snippet = generate_client_config_snippet(target, exe.as_deref());
                println!("{}", snippet);
                return;
            }
            "grant" => {
                let target_client = flag_val(rest, "--client").unwrap_or_else(|| "xflot-cli".to_string());
                let mut pm = PermissionManager::new();
                if has_flag(rest, "--workspace") {
                    pm.grant_workspace_defaults(&target_client);
                }
                if has_flag(rest, "--destructive") {
                    pm.set_allow_destructive(&target_client, true);
                }
                if let Some(perm_str) = flag_val(rest, "--permission") {
                    let Some(perm) = BridgePermission::from_str_name(&perm_str) else {
                        exit_err(json_mode, 2, "INVALID_INPUT", &format!("Unknown permission '{}'", perm_str));
                    };
                    pm.grant_permission(&target_client, perm);
                }
                let out = json!({ "granted": true, "client": target_client });
                print_val(json_mode, &out);
                return;
            }
            "revoke" => {
                let target_client = flag_val(rest, "--client").unwrap_or_else(|| "xflot-cli".to_string());
                let mut pm = PermissionManager::new();
                if let Some(perm_str) = flag_val(rest, "--permission") {
                    let Some(perm) = BridgePermission::from_str_name(&perm_str) else {
                        exit_err(json_mode, 2, "INVALID_INPUT", &format!("Unknown permission '{}'", perm_str));
                    };
                    pm.revoke_permission(&target_client, perm);
                } else {
                    pm.revoke_client(&target_client);
                }
                print_val(json_mode, &json!({ "revoked": true, "client": target_client }));
                return;
            }
            "clients" => {
                let pm = PermissionManager::new();
                print_val(json_mode, &json!({ "clients": pm.list_clients() }));
                return;
            }
            "token-path" => {
                println!("{}", bridge_token_path().display());
                return;
            }
            _ => {}
        }
    }

    let (method, params) = match parse_cli_command(cmd, rest) {
        Ok(pair) => pair,
        Err(msg) => exit_err(json_mode, 2, "INVALID_INPUT", &msg),
    };

    let req = BridgeRequest {
        id: "cli-1".to_string(),
        client: ClientIdentity {
            client_id: client_id.clone(),
            client_name: Some(client_id),
            client_version: Some(env!("CARGO_PKG_VERSION").to_string()),
            transport: Some("cli-pipe".to_string()),
        },
        method,
        params,
    };

    match NamedPipeClient::send(&pipe_name, &req, 5000) {
        Ok(resp) => {
            if resp.ok {
                let val = resp.result.unwrap_or_else(|| json!({}));
                print_val(json_mode, &val);
            } else {
                let err = resp.error.unwrap();
                if json_mode {
                    println!("{}", serde_json::to_string_pretty(&err).unwrap_or_default());
                } else {
                    eprintln!("Error [{}]: {}", err.code, err.message);
                }
                std::process::exit(err.exit_code.max(1));
            }
        }
        Err(msg) => {
            exit_err(json_mode, 1, "CONNECTION_FAILED", &msg);
        }
    }
}

fn parse_cli_command(cmd: &str, rest: &[String]) -> Result<(String, Value), String> {
    match cmd {
        "status" => Ok(("state.get".into(), json!({}))),
        "tools" => Ok(("tools.list".into(), json!({}))),
        "call" => {
            let tool = rest.first().ok_or("Missing tool name after 'call'")?.clone();
            let args_str = flag_val(rest, "--args").unwrap_or_else(|| "{}".to_string());
            let val: Value = serde_json::from_str(&args_str)
                .map_err(|e| format!("Invalid JSON in --args: {}", e))?;
            Ok((tool, val))
        }
        "notify" => {
            let title = flag_val(rest, "--title")
                .or_else(|| rest.first().filter(|s| !s.starts_with("--")).cloned())
                .ok_or("notify requires --title <text>")?;
            let mut obj = serde_json::Map::new();
            obj.insert("title".into(), json!(title));
            if let Some(sub) = flag_val(rest, "--subtitle") {
                obj.insert("subtitle".into(), json!(sub));
            }
            if let Some(pri) = flag_val(rest, "--priority") {
                obj.insert("priority".into(), json!(pri));
            }
            if let Some(key) = flag_val(rest, "--coalesce-key") {
                obj.insert("coalesce_key".into(), json!(key));
            }
            if let Some(ms) = flag_val(rest, "--duration-ms").and_then(|s| s.parse::<u64>().ok()) {
                obj.insert("duration_ms".into(), json!(ms));
            }
            Ok(("notifications.send".into(), Value::Object(obj)))
        }
        "notes" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("list");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "list" => {
                    let mut obj = serde_json::Map::new();
                    if let Some(f) = flag_val(r, "--folder") { obj.insert("folder".into(), json!(f)); }
                    if let Some(t) = flag_val(r, "--tag") { obj.insert("tag".into(), json!(t)); }
                    Ok(("notes.list".into(), Value::Object(obj)))
                }
                "get" => Ok(("notes.get".into(), json!({"id": req_u64_flag(r, "--id")?}))),
                "create" => {
                    let content = flag_val(r, "--content").ok_or("notes create requires --content")?;
                    let mut obj = serde_json::Map::new();
                    obj.insert("content".into(), json!(content));
                    if let Some(t) = flag_val(r, "--title") { obj.insert("title".into(), json!(t)); }
                    if let Some(f) = flag_val(r, "--folder") { obj.insert("folder".into(), json!(f)); }
                    if let Some(tags) = flag_val(r, "--tags") {
                        let arr: Vec<String> = tags.split(',').map(|s| s.trim().to_string()).collect();
                        obj.insert("tags".into(), json!(arr));
                    }
                    Ok(("notes.create".into(), Value::Object(obj)))
                }
                "update" => {
                    let mut obj = serde_json::Map::new();
                    obj.insert("id".into(), json!(req_u64_flag(r, "--id")?));
                    if let Some(t) = flag_val(r, "--title") { obj.insert("title".into(), json!(t)); }
                    if let Some(c) = flag_val(r, "--content") { obj.insert("content".into(), json!(c)); }
                    Ok(("notes.update".into(), Value::Object(obj)))
                }
                "append" => Ok((
                    "notes.append".into(),
                    json!({
                        "id": req_u64_flag(r, "--id")?,
                        "text": flag_val(r, "--text").ok_or("notes append requires --text")?
                    }),
                )),
                "delete" => Ok(("notes.delete".into(), json!({"id": req_u64_flag(r, "--id")?}))),
                "search" => Ok(("notes.search".into(), json!({"query": flag_val(r, "--query").unwrap_or_default()}))),
                "export" => Ok((
                    "notes.export".into(),
                    json!({
                        "id": req_u64_flag(r, "--id")?,
                        "format": flag_val(r, "--format").unwrap_or_else(|| "markdown".into())
                    }),
                )),
                _ => Err(format!("Unknown notes subcommand '{}'", sub)),
            }
        }
        "tasks" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("list");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "list" => Ok(("tasks.list".into(), json!({}))),
                "add" | "create" => {
                    let title = flag_val(r, "--title").ok_or("tasks add requires --title")?;
                    let mut obj = serde_json::Map::new();
                    obj.insert("title".into(), json!(title));
                    if let Some(p) = flag_val(r, "--priority") { obj.insert("priority".into(), json!(p)); }
                    if let Some(p) = flag_val(r, "--project") { obj.insert("project".into(), json!(p)); }
                    if let Some(d) = flag_val(r, "--due-date") { obj.insert("due_date".into(), json!(d)); }
                    if let Some(t) = flag_val(r, "--due-time") { obj.insert("due_hhmm".into(), json!(t)); }
                    Ok(("tasks.create".into(), Value::Object(obj)))
                }
                "complete" => Ok(("tasks.complete".into(), json!({"id": req_u64_flag(r, "--id")?, "completed": true}))),
                "delete" => Ok(("tasks.delete".into(), json!({"id": req_u64_flag(r, "--id")?}))),
                "priority" => Ok((
                    "tasks.set_priority".into(),
                    json!({
                        "id": req_u64_flag(r, "--id")?,
                        "priority": flag_val(r, "--priority").ok_or("requires --priority")?
                    }),
                )),
                "due" => Ok((
                    "tasks.set_due_date".into(),
                    json!({
                        "id": req_u64_flag(r, "--id")?,
                        "due_date": flag_val(r, "--due-date"),
                        "due_hhmm": flag_val(r, "--due-time")
                    }),
                )),
                "create-project" => Ok(("tasks.create_project".into(), json!({"name": flag_val(r, "--name").ok_or("requires --name")?}))),
                _ => Err(format!("Unknown tasks subcommand '{}'", sub)),
            }
        }
        "focus" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("state");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "state" | "status" => Ok(("focus.get_state".into(), json!({}))),
                "start" => {
                    let mut obj = serde_json::Map::new();
                    if let Some(m) = flag_val(r, "--minutes").and_then(|s| s.parse::<u64>().ok()) {
                        obj.insert("minutes".into(), json!(m));
                    }
                    if let Some(m) = flag_val(r, "--mode") { obj.insert("mode".into(), json!(m)); }
                    if let Some(p) = flag_val(r, "--preset") { obj.insert("preset_id".into(), json!(p)); }
                    if let Some(rt) = flag_val(r, "--routine") { obj.insert("routine_id".into(), json!(rt)); }
                    if let Some(tid) = flag_val(r, "--task-id").and_then(|s| s.parse::<u64>().ok()) {
                        obj.insert("task_id".into(), json!(tid));
                    }
                    if let Some(nid) = flag_val(r, "--note-id").and_then(|s| s.parse::<u64>().ok()) {
                        obj.insert("note_id".into(), json!(nid));
                    }
                    Ok(("focus.start".into(), Value::Object(obj)))
                }
                "pause" => Ok(("focus.pause".into(), json!({}))),
                "resume" => Ok(("focus.resume".into(), json!({}))),
                "reset" => Ok(("focus.reset".into(), json!({}))),
                "stop" => Ok(("focus.stop".into(), json!({}))),
                "stats" => Ok(("focus.get_statistics".into(), json!({}))),
                _ => Err(format!("Unknown focus subcommand '{}'", sub)),
            }
        }
        "appearance" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("get");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "get" => Ok(("appearance.get".into(), json!({}))),
                "apply" => {
                    let preset = flag_val(r, "--preset").ok_or("appearance apply requires --preset")?;
                    let target = flag_val(r, "--target").unwrap_or_else(|| "both".into());
                    Ok(("appearance.apply_preset".into(), json!({"preset": preset, "target": target})))
                }
                "restore" => Ok(("appearance.restore".into(), json!({"mode": flag_val(r, "--mode").unwrap_or_else(|| "undo".into())}))),
                _ => Err(format!("Unknown appearance subcommand '{}'", sub)),
            }
        }
        "agents" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("list");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "list" => Ok(("agents.list".into(), json!({}))),
                "register" => Ok((
                    "agents.register".into(),
                    json!({
                        "session_id": flag_val(r, "--session-id"),
                        "agent_name": flag_val(r, "--name").unwrap_or_else(|| "CLI Agent".into()),
                        "project_name": flag_val(r, "--project").unwrap_or_default(),
                        "current_task": flag_val(r, "--task").unwrap_or_default()
                    }),
                )),
                "update" => {
                    let mut obj = serde_json::Map::new();
                    obj.insert("session_id".into(), json!(flag_val(r, "--session-id").ok_or("requires --session-id")?));
                    if let Some(st) = flag_val(r, "--status") { obj.insert("status".into(), json!(st)); }
                    if let Some(t) = flag_val(r, "--task") { obj.insert("current_task".into(), json!(t)); }
                    if let Some(s) = flag_val(r, "--stage") { obj.insert("current_stage".into(), json!(s)); }
                    if let Some(p) = flag_val(r, "--progress").and_then(|v| v.parse::<f64>().ok()) {
                        obj.insert("progress_pct".into(), json!(p));
                    }
                    Ok(("agents.update_activity".into(), Value::Object(obj)))
                }
                "complete" => Ok((
                    "agents.complete_activity".into(),
                    json!({
                        "session_id": flag_val(r, "--session-id").ok_or("requires --session-id")?,
                        "summary": flag_val(r, "--summary")
                    }),
                )),
                "fail" => Ok((
                    "agents.fail_activity".into(),
                    json!({
                        "session_id": flag_val(r, "--session-id").ok_or("requires --session-id")?,
                        "error": flag_val(r, "--error").unwrap_or_else(|| "Failed".into())
                    }),
                )),
                "unregister" => Ok((
                    "agents.unregister".into(),
                    json!({"session_id": flag_val(r, "--session-id").ok_or("requires --session-id")?}),
                )),
                _ => Err(format!("Unknown agents subcommand '{}'", sub)),
            }
        }
        "media" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("state");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "sessions" => Ok(("media.get_sessions".into(), json!({}))),
                "state" => Ok(("media.get_state".into(), json!({}))),
                "play" => Ok(("media.play".into(), json!({}))),
                "pause" => Ok(("media.pause".into(), json!({}))),
                "next" => Ok(("media.next".into(), json!({}))),
                "prev" | "previous" => Ok(("media.previous".into(), json!({}))),
                "volume" => Ok(("media.set_volume".into(), json!({"percent": req_u64_flag(r, "--percent")?}))),
                "mute" => Ok(("media.mute".into(), json!({}))),
                _ => Err(format!("Unknown media subcommand '{}'", sub)),
            }
        }
        "system" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("overview");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "overview" => Ok(("system.get_overview".into(), json!({}))),
                "cpu" => Ok(("system.get_cpu".into(), json!({}))),
                "gpu" => Ok(("system.get_gpu".into(), json!({}))),
                "ram" => Ok(("system.get_ram".into(), json!({}))),
                "disk" => Ok(("system.get_disk".into(), json!({}))),
                "network" => Ok(("system.get_network".into(), json!({}))),
                "battery" => Ok(("system.get_battery".into(), json!({}))),
                "processes" => Ok(("system.get_processes".into(), json!({}))),
                "uptime" => Ok(("system.get_uptime".into(), json!({}))),
                "hardware" => Ok(("system.get_hardware".into(), json!({}))),
                "set-volume" => Ok(("system.set_volume".into(), json!({"percent": req_u64_flag(r, "--percent")?}))),
                "set-brightness" => Ok(("system.set_brightness".into(), json!({"percent": req_u64_flag(r, "--percent")?}))),
                _ => Err(format!("Unknown system subcommand '{}'", sub)),
            }
        }
        "widgets" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("list");
            let r = rest.get(1..).unwrap_or(&[]);
            match sub {
                "list" => Ok(("widgets.list".into(), json!({}))),
                "show" => Ok(("widgets.show".into(), json!({"id": flag_val(r, "--id").ok_or("requires --id")?, "focus_island": true}))),
                "hide" => Ok(("widgets.hide".into(), json!({"id": flag_val(r, "--id").ok_or("requires --id")?}))),
                "delete" => Ok(("widgets.delete".into(), json!({"id": flag_val(r, "--id").ok_or("requires --id")?}))),
                _ => Err(format!("Unknown widgets subcommand '{}'", sub)),
            }
        }
        "bridge" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("status");
            match sub {
                "status" => Ok(("bridge.status".into(), json!({}))),
                "audit" => Ok(("bridge.audit".into(), json!({}))),
                "disconnect" => Ok(("bridge.disconnect".into(), json!({}))),
                _ => Err(format!("Unknown bridge subcommand '{}'", sub)),
            }
        }
        other => Err(format!("Unknown command '{}'. Run `xflot-cli --help`.", other)),
    }
}

fn flag_val(args: &[String], flag: &str) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            return args.get(i + 1).cloned();
        }
        if let Some(rest) = args[i].strip_prefix(&format!("{}=", flag)) {
            return Some(rest.to_string());
        }
        i += 1;
    }
    None
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn req_u64_flag(args: &[String], flag: &str) -> Result<u64, String> {
    flag_val(args, flag)
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(|| format!("Missing or invalid integer for {}", flag))
}

fn print_val(json_mode: bool, val: &Value) {
    if json_mode {
        println!("{}", serde_json::to_string_pretty(val).unwrap_or_else(|_| "{}".into()));
    } else {
        println!("{}", serde_json::to_string_pretty(val).unwrap_or_else(|_| "{}".into()));
    }
}

fn exit_err(json_mode: bool, code: i32, err_code: &str, msg: &str) -> ! {
    if json_mode {
        println!(
            "{}",
            json!({ "ok": false, "error": { "code": err_code, "message": msg, "exit_code": code } })
        );
    } else {
        eprintln!("Error [{}]: {}", err_code, msg);
    }
    std::process::exit(code);
}

fn print_usage() {
    println!(
        "xflot-cli — Control xflot Dynamic Island & AI Bridge\n\
         \n\
         USAGE:\n\
           xflot-cli [--json] [--client <id>] <command> [args]\n\
           xflot-cli mcp [--client <id>] [--http 127.0.0.1:49152]\n\
         \n\
         COMMANDS:\n\
           status                                          Show live xflot state summary\n\
           notes list|get|create|update|append|delete|search|export\n\
           tasks list|add|complete|delete|priority|due|create-project\n\
           focus state|start|pause|resume|reset|stop|stats\n\
           media sessions|state|play|pause|next|prev|volume|mute\n\
           system overview|cpu|gpu|ram|disk|network|battery|processes|uptime|hardware|set-volume|set-brightness\n\
           notify --title <t> [--subtitle <s>]\n\
           appearance get|apply --preset <name>|restore\n\
           widgets list|show|hide|delete\n\
           agents list|register|update|complete|fail|unregister\n\
           bridge status|audit|clients|grant|revoke|config <antigravity|codex|opencode|claude|vscode>|token-path\n\
           call <tool_name> [--args '<json>']              Invoke any MCP tool directly"
    );
}
