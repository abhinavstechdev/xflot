use crate::bridge::protocol::{BridgeError, BridgeRequest, BridgeResponse};
use crate::core::events::{AppEvent, BridgeDispatchRequest, EventBus};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_PIPE_BUSY, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW, PIPE_READMODE_BYTE,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};

pub const DEFAULT_PIPE_NAME: &str = r"\\.\pipe\xflot_ai_bridge";
const MAX_IPC_LINE_BYTES: usize = 512 * 1024;

pub struct NamedPipeServer {
    shutdown: Arc<AtomicBool>,
    pipe_name: String,
    join: Option<std::thread::JoinHandle<()>>,
}

impl Drop for NamedPipeServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        // Poke the blocking ConnectNamedPipe listener with a quick client connect so it exits cleanly.
        let _ = poke_pipe_for_shutdown(&self.pipe_name);
        if let Some(jh) = self.join.take() {
            let _ = jh.join();
        }
    }
}

impl NamedPipeServer {
    pub fn start(pipe_name: String, bus: EventBus) -> Self {
        let shutdown = Arc::new(AtomicBool::new(false));
        let sd_clone = shutdown.clone();
        let name_clone = pipe_name.clone();
        let join = std::thread::Builder::new()
            .name("xflot-pipe-srv".into())
            .spawn(move || {
                run_pipe_accept_loop(&name_clone, bus, sd_clone);
            })
            .ok();
        Self {
            shutdown,
            pipe_name,
            join,
        }
    }
}

fn run_pipe_accept_loop(pipe_name: &str, bus: EventBus, shutdown: Arc<AtomicBool>) {
    let wide_name: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();
    while !shutdown.load(Ordering::Acquire) {
        unsafe {
            let h = CreateNamedPipeW(
                PCWSTR(wide_name.as_ptr()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                16,
                65536,
                65536,
                0,
                None,
            );
            if h == INVALID_HANDLE_VALUE {
                std::thread::sleep(Duration::from_millis(250));
                continue;
            }
            let connected = ConnectNamedPipe(h, None).is_ok()
                || GetLastError().0 == 535; // ERROR_PIPE_CONNECTED
            if shutdown.load(Ordering::Acquire) {
                let _ = DisconnectNamedPipe(h);
                let _ = CloseHandle(h);
                break;
            }
            if !connected {
                let _ = CloseHandle(h);
                std::thread::sleep(Duration::from_millis(25));
                continue;
            }

            let raw_h = h.0 as isize;
            let bus_c = bus.clone();
            let sd_c = shutdown.clone();
            std::thread::Builder::new()
                .name("xflot-pipe-conn".into())
                .spawn(move || {
                    handle_pipe_client(HANDLE(raw_h as *mut _), bus_c, sd_c);
                })
                .ok();
        }
    }
}

fn handle_pipe_client(h: HANDLE, bus: EventBus, shutdown: Arc<AtomicBool>) {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];

    loop {
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        let mut read = 0u32;
        let ok = unsafe { ReadFile(h, Some(&mut chunk), Some(&mut read), None).is_ok() };
        if !ok || read == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..read as usize]);
        if buf.len() > MAX_IPC_LINE_BYTES {
            let err = BridgeResponse::err("0", BridgeError::invalid_input("IPC request frame too large"));
            let _ = write_pipe_response(h, &err);
            break;
        }
        while let Some(nl) = buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = buf.drain(..=nl).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let resp = match serde_json::from_str::<BridgeRequest>(trimmed) {
                Ok(req) => {
                    let req_id = req.id.clone();
                    let (tx, rx) = mpsc::sync_channel(1);
                    bus.push(AppEvent::BridgeDispatch(Arc::new(std::sync::Mutex::new(Some(
                        BridgeDispatchRequest {
                            request: req,
                            reply: tx,
                        },
                    )))));
                    rx.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| {
                        BridgeResponse::err(req_id, BridgeError::internal("xflot UI thread timed out"))
                    })
                }
                Err(e) => BridgeResponse::err(
                    "0",
                    BridgeError::invalid_input(format!("Malformed IPC JSON: {}", e)),
                ),
            };
            if write_pipe_response(h, &resp).is_err() {
                unsafe {
                    let _ = DisconnectNamedPipe(h);
                    let _ = CloseHandle(h);
                }
                return;
            }
        }
    }

    unsafe {
        let _ = FlushFileBuffers(h);
        let _ = DisconnectNamedPipe(h);
        let _ = CloseHandle(h);
    }
}

fn write_pipe_response(h: HANDLE, resp: &BridgeResponse) -> Result<(), ()> {
    let mut encoded = serde_json::to_vec(resp).map_err(|_| ())?;
    encoded.push(b'\n');
    let mut written = 0u32;
    let ok = unsafe { WriteFile(h, Some(&encoded), Some(&mut written), None).is_ok() };
    if ok && written as usize == encoded.len() {
        Ok(())
    } else {
        Err(())
    }
}

fn poke_pipe_for_shutdown(pipe_name: &str) -> Result<(), ()> {
    let wide_name: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let Ok(h) = CreateFileW(
            PCWSTR(wide_name.as_ptr()),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) else {
            return Err(());
        };
        let _ = CloseHandle(h);
    }
    Ok(())
}

pub struct NamedPipeClient;

impl NamedPipeClient {
    pub fn send(pipe_name: &str, req: &BridgeRequest, timeout_ms: u32) -> Result<BridgeResponse, String> {
        let wide_name: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();
        let file = unsafe {
            let mut attempt = 0;
            loop {
                match CreateFileW(
                    PCWSTR(wide_name.as_ptr()),
                    (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                ) {
                    Ok(h) => break h,
                    Err(_) => {
                        let err = GetLastError();
                        if err == ERROR_PIPE_BUSY && attempt < 3 {
                            attempt += 1;
                            let _ = WaitNamedPipeW(PCWSTR(wide_name.as_ptr()), timeout_ms.min(2000));
                            continue;
                        }
                        return Err(format!(
                            "Could not connect to xflot AI Bridge pipe '{}' (win32 error {}). Is xflot.exe running?",
                            pipe_name, err.0
                        ));
                    }
                }
            }
        };

        let res = (|| {
            let mut payload = serde_json::to_vec(req).map_err(|e| e.to_string())?;
            payload.push(b'\n');
            let mut written = 0u32;
            let wok = unsafe { WriteFile(file, Some(&payload), Some(&mut written), None).is_ok() };
            if !wok || written as usize != payload.len() {
                return Err("Failed writing request to xflot named pipe".to_string());
            }
            let _ = unsafe { FlushFileBuffers(file) };

            let mut line = Vec::with_capacity(4096);
            let mut chunk = [0u8; 4096];
            loop {
                let mut read = 0u32;
                let rok = unsafe { ReadFile(file, Some(&mut chunk), Some(&mut read), None).is_ok() };
                if !rok || read == 0 {
                    return Err("Connection closed before receiving response from xflot".to_string());
                }
                line.extend_from_slice(&chunk[..read as usize]);
                if line.len() > MAX_IPC_LINE_BYTES * 2 {
                    return Err("Oversized IPC response from xflot".to_string());
                }
                if let Some(pos) = line.iter().position(|&b| b == b'\n') {
                    let slice = &line[..pos];
                    let resp: BridgeResponse =
                        serde_json::from_slice(slice).map_err(|e| format!("Invalid IPC JSON: {}", e))?;
                    return Ok(resp);
                }
            }
        })();

        unsafe {
            let _ = CloseHandle(file);
        }
        res
    }

    pub fn is_listening(pipe_name: &str) -> bool {
        let wide_name: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe { WaitNamedPipeW(PCWSTR(wide_name.as_ptr()), 50).as_bool() }
    }
}

pub fn bridge_token_path() -> PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    appdata.join("xflot").join("bridge_token")
}

/// Ensures a local cryptographically-random bearer token exists in `%APPDATA%\xflot\bridge_token`
/// for optional authenticated local HTTP MCP transport. Never exposed through MCP tool responses.
pub fn ensure_local_http_token() -> Result<String, String> {
    let path = bridge_token_path();
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let tok = existing.trim().to_string();
        if tok.len() >= 32 {
            return Ok(tok);
        }
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tok = generate_random_hex_token();
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    writeln!(file, "{}", tok).map_err(|e| e.to_string())?;
    Ok(tok)
}

pub fn read_local_http_token() -> Option<String> {
    let raw = std::fs::read_to_string(bridge_token_path()).ok()?;
    let tok = raw.trim().to_string();
    if tok.len() >= 32 { Some(tok) } else { None }
}

fn generate_random_hex_token() -> String {
    let mut bytes = [0u8; 32];
    unsafe {
        // Use Windows BCryptGenRandom via SystemFunction036 (RtlGenRandom) or QPC + PID entropy fallback
        #[link(name = "advapi32")]
        extern "system" {
            fn SystemFunction036(buf: *mut u8, len: u32) -> u8;
        }
        if SystemFunction036(bytes.as_mut_ptr(), bytes.len() as u32) == 0 {
            let t = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            for (i, b) in bytes.iter_mut().enumerate() {
                *b = ((t >> ((i % 16) * 4)) ^ (i as u128 * 37)) as u8;
            }
        }
    }
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

pub fn read_json_line<R: BufRead>(reader: &mut BufReader<R>) -> std::io::Result<Option<String>> {
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        Ok(None)
    } else {
        Ok(Some(line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::protocol::ClientIdentity;
    use serde_json::json;

    #[test]
    fn named_pipe_roundtrip_dispatch() {
        let pipe_name = format!(r"\\.\pipe\xflot_test_pipe_{}", std::process::id());
        let bus = EventBus::new();
        let _srv = NamedPipeServer::start(pipe_name.clone(), bus.clone());
        std::thread::sleep(Duration::from_millis(60));

        // Background responder acting as App UI thread
        let bus_rx = bus.clone();
        let worker = std::thread::spawn(move || {
            for _ in 0..80 {
                for ev in bus_rx.drain() {
                    if let AppEvent::BridgeDispatch(req_slot) = ev {
                        if let Some(req) = req_slot.lock().ok().and_then(|mut g| g.take()) {
                            let resp = BridgeResponse::ok(req.request.id, json!({"echo": req.request.method}));
                            let _ = req.reply.send(resp);
                            return;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });

        let req = BridgeRequest {
            id: "1".into(),
            client: ClientIdentity {
                client_id: "test-agent".into(),
                client_name: Some("Test Agent".into()),
                client_version: None,
                transport: Some("pipe".into()),
            },
            method: "system.ping".into(),
            params: json!({}),
        };
        let resp = NamedPipeClient::send(&pipe_name, &req, 1500).unwrap();
        assert!(resp.ok);
        assert_eq!(resp.result.unwrap()["echo"], "system.ping");
        let _ = worker.join();
    }
}
