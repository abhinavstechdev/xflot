use crate::core::events::{AppEvent, EventBus};
use crate::modules::hub::clipboard::write_text_to_clipboard;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_FLAG_SECURE,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LangCode {
    En,
    Es,
    Fr,
    De,
    Hi,
    Ja,
    Zh,
}

impl LangCode {
    pub fn all() -> [LangCode; 7] {
        [
            Self::En,
            Self::Es,
            Self::Fr,
            Self::De,
            Self::Hi,
            Self::Ja,
            Self::Zh,
        ]
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Es => "es",
            Self::Fr => "fr",
            Self::De => "de",
            Self::Hi => "hi",
            Self::Ja => "ja",
            Self::Zh => "zh-CN",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Es => "Spanish",
            Self::Fr => "French",
            Self::De => "German",
            Self::Hi => "Hindi",
            Self::Ja => "Japanese",
            Self::Zh => "Chinese",
        }
    }

    pub fn next(&self) -> Self {
        let a = Self::all();
        let i = a.iter().position(|x| x == self).unwrap_or(0);
        a[(i + 1) % a.len()]
    }
}

pub struct TranslatorState {
    pub source_text: String,
    pub translated_text: String,
    pub target_lang: LangCode,
    pub translating: bool,
    pub status_msg: Option<String>,
}

impl Default for TranslatorState {
    fn default() -> Self {
        Self {
            source_text: String::new(),
            translated_text: String::new(),
            target_lang: LangCode::Es,
            translating: false,
            status_msg: None,
        }
    }
}

impl TranslatorState {
    /// Translates explicitly entered text only on explicit user action.
    /// Checks offline dictionary first; uses WinHTTP only when `online_allowed` is enabled.
    pub fn trigger_translate(&mut self, online_allowed: bool, bus: &EventBus) {
        let q = self.source_text.trim().to_string();
        if q.is_empty() {
            self.translated_text.clear();
            self.status_msg = Some("Enter text or click Paste".into());
            return;
        }
        if let Some(local) = offline_phrase_lookup(&q, self.target_lang) {
            self.translated_text = local.to_string();
            self.status_msg = Some("Offline glossary match".into());
            return;
        }
        if !online_allowed {
            self.translated_text.clear();
            self.status_msg = Some("Online translation off — enable to translate phrases".into());
            return;
        }
        self.translating = true;
        self.status_msg = Some("Translating...".into());
        let lang = self.target_lang.code().to_string();
        let bus_c = bus.clone();
        std::thread::spawn(move || {
            let res = online_translate_winhttp(&q, &lang)
                .unwrap_or_else(|| "Translation unavailable offline".to_string());
            bus_c.push(AppEvent::TranslatorResult(res));
        });
    }

    pub fn copy_result(&mut self) -> bool {
        if !self.translated_text.is_empty() && write_text_to_clipboard(&self.translated_text) {
            self.status_msg = Some("Copied translation".into());
            true
        } else {
            false
        }
    }
}

fn offline_phrase_lookup(text: &str, lang: LangCode) -> Option<&'static str> {
    let low = text.trim().to_ascii_lowercase();
    match (low.as_str(), lang) {
        ("hello", LangCode::Es) => Some("Hola"),
        ("hello", LangCode::Fr) => Some("Bonjour"),
        ("hello", LangCode::De) => Some("Hallo"),
        ("hello", LangCode::Hi) => Some("नमस्ते"),
        ("hello", LangCode::Ja) => Some("こんにちは"),
        ("hello", LangCode::Zh) => Some("你好"),
        ("thank you", LangCode::Es) => Some("Gracias"),
        ("thank you", LangCode::Fr) => Some("Merci"),
        ("thank you", LangCode::De) => Some("Danke"),
        ("thank you", LangCode::Hi) => Some("धन्यवाद"),
        ("thank you", LangCode::Ja) => Some("ありがとう"),
        ("thank you", LangCode::Zh) => Some("谢谢"),
        ("yes", LangCode::Es) => Some("Sí"),
        ("yes", LangCode::Fr) => Some("Oui"),
        ("yes", LangCode::De) => Some("Ja"),
        ("no", LangCode::Es) => Some("No"),
        ("no", LangCode::Fr) => Some("Non"),
        ("no", LangCode::De) => Some("Nein"),
        _ => None,
    }
}

fn percent_encode_utf8(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else if *b == b' ' {
            out.push_str("%20");
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn online_translate_winhttp(text: &str, tl: &str) -> Option<String> {
    let path = format!(
        "/translate_a/single?client=gtx&sl=auto&tl={}&dt=t&q={}",
        tl,
        percent_encode_utf8(text)
    );
    let hpath = HSTRING::from(path);
    unsafe {
        let session = WinHttpOpen(
            w!("xflot/1.0"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return None;
        }
        let conn = WinHttpConnect(session, w!("translate.googleapis.com"), 443, 0);
        if conn.is_null() {
            let _ = WinHttpCloseHandle(session);
            return None;
        }
        let req = WinHttpOpenRequest(
            conn,
            w!("GET"),
            &hpath,
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if req.is_null() {
            let _ = WinHttpCloseHandle(conn);
            let _ = WinHttpCloseHandle(session);
            return None;
        }
        let mut body = Vec::new();
        if WinHttpSendRequest(req, None, None, 0, 0, 0).is_ok()
            && WinHttpReceiveResponse(req, std::ptr::null_mut()).is_ok()
        {
            let mut chunk = [0u8; 2048];
            loop {
                let mut read = 0u32;
                if WinHttpReadData(req, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut read).is_err()
                    || read == 0
                {
                    break;
                }
                body.extend_from_slice(&chunk[..read as usize]);
                if body.len() > 32 * 1024 {
                    break;
                }
            }
        }
        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(conn);
        let _ = WinHttpCloseHandle(session);
        let json = String::from_utf8(body).ok()?;
        extract_gtx_translation(&json)
    }
}

fn extract_gtx_translation(json: &str) -> Option<String> {
    // Parse leading `[[["<translated>",` safely without heavy JSON crate
    let start = json.find("[[[\"")? + 4;
    let rest = &json[start..];
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(esc) = chars.next() {
                match esc {
                    'n' => out.push('\n'),
                    'r' => {}
                    't' => out.push('\t'),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    _ => out.push(esc),
                }
            }
        } else if c == '"' {
            break;
        } else {
            out.push(c);
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translator_offline_and_gtx_parser_respect_permission() {
        let bus = EventBus::new();
        let mut tr = TranslatorState::default();
        tr.source_text = "Thank you".into();
        tr.target_lang = LangCode::Fr;
        tr.trigger_translate(false, &bus);
        assert_eq!(tr.translated_text, "Merci");

        tr.source_text = "custom cloud phrase".into();
        tr.trigger_translate(false, &bus);
        assert!(tr.translated_text.is_empty());
        assert!(!tr.translating);

        assert_eq!(
            extract_gtx_translation("[[[\"Hola mundo\",\"Hello world\",null,null,1]],null,\"en\"]"),
            Some("Hola mundo".into())
        );
    }
}
