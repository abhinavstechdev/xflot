use crate::modules::hub::clipboard::write_text_to_clipboard;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteEntry {
    pub id: u64,
    pub title: String,
    pub body: String,
    pub pinned: bool,
    pub updated_epoch: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedNotes {
    notes: Vec<NoteEntry>,
}

pub struct NotesManager {
    pub notes: Vec<NoteEntry>,
    pub selected_id: Option<u64>,
    pub search_query: String,
    pub editing_body: bool,
    pub status_msg: Option<String>,
    next_id: u64,
    loaded: bool,
}

impl Default for NotesManager {
    fn default() -> Self {
        Self {
            notes: Vec::new(),
            selected_id: None,
            search_query: String::new(),
            editing_body: true,
            status_msg: None,
            next_id: 1,
            loaded: false,
        }
    }
}

impl NotesManager {
    pub fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let path = notes_store_path();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(p) = toml::from_str::<PersistedNotes>(&raw) {
                self.notes = p.notes;
                self.next_id = self.notes.iter().map(|n| n.id + 1).max().unwrap_or(1);
            }
        }
        if self.notes.is_empty() {
            self.notes.push(NoteEntry {
                id: 1,
                title: "Scratchpad".to_string(),
                body: "# Quick Note\n- Capture thoughts cleanly\n- Supports *Markdown* & auto-save".to_string(),
                pinned: true,
                updated_epoch: now_epoch(),
            });
            self.next_id = 2;
        }
        self.sort_notes();
        self.selected_id = self.notes.first().map(|n| n.id);
    }

    pub fn save(&self) {
        let path = notes_store_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let payload = PersistedNotes { notes: self.notes.clone() };
        if let Ok(txt) = toml::to_string_pretty(&payload) {
            let tmp = path.with_extension("toml.tmp");
            if std::fs::write(&tmp, txt).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn create_note(&mut self) -> u64 {
        self.ensure_loaded();
        let id = self.next_id;
        self.next_id += 1;
        let n = NoteEntry {
            id,
            title: format!("Note {}", id),
            body: String::new(),
            pinned: false,
            updated_epoch: now_epoch(),
        };
        self.notes.insert(0, n);
        self.selected_id = Some(id);
        self.editing_body = true;
        self.sort_notes();
        self.save();
        id
    }

    pub fn active_note_mut(&mut self) -> Option<&mut NoteEntry> {
        let id = self.selected_id?;
        self.notes.iter_mut().find(|n| n.id == id)
    }

    pub fn active_note(&self) -> Option<&NoteEntry> {
        let id = self.selected_id?;
        self.notes.iter().find(|n| n.id == id)
    }

    pub fn push_char(&mut self, ch: char) {
        self.ensure_loaded();
        if ch.is_control() && ch != '\r' && ch != '\n' && ch != '\t' {
            return;
        }
        let inserted = if ch == '\r' { '\n' } else if ch == '\t' { ' ' } else { ch };
        if let Some(n) = self.active_note_mut() {
            if n.body.len() < 8192 {
                n.body.push(inserted);
                n.title = derive_title(&n.body, n.id);
                n.updated_epoch = now_epoch();
                self.save();
            }
        }
    }

    pub fn backspace(&mut self) {
        self.ensure_loaded();
        if let Some(n) = self.active_note_mut() {
            n.body.pop();
            n.title = derive_title(&n.body, n.id);
            n.updated_epoch = now_epoch();
            self.save();
        }
    }

    pub fn toggle_pin(&mut self, id: u64) {
        if let Some(n) = self.notes.iter_mut().find(|n| n.id == id) {
            n.pinned = !n.pinned;
        }
        self.sort_notes();
        self.save();
    }

    pub fn delete_note(&mut self, id: u64) {
        self.notes.retain(|n| n.id != id);
        if self.notes.is_empty() {
            self.create_note();
        } else if self.selected_id == Some(id) {
            self.selected_id = self.notes.first().map(|n| n.id);
            self.save();
        } else {
            self.save();
        }
    }

    pub fn copy_active(&mut self) -> bool {
        if let Some(n) = self.active_note() {
            if write_text_to_clipboard(&n.body) {
                self.status_msg = Some("Copied Markdown".to_string());
                return true;
            }
        }
        false
    }

    pub fn export_active(&mut self) -> Option<PathBuf> {
        let n = self.active_note()?.clone();
        let base = std::env::var_os("USERPROFILE")
            .map(|p| PathBuf::from(p).join("Documents").join("xflot_notes"))
            .unwrap_or_else(|| PathBuf::from("."));
        let _ = std::fs::create_dir_all(&base);
        let safe: String = n
            .title
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .take(36)
            .collect();
        let out = base.join(format!("{}_{}.md", if safe.is_empty() { "note" } else { &safe }, n.id));
        if std::fs::write(&out, &n.body).is_ok() {
            self.status_msg = Some(format!("Exported {}", out.file_name().unwrap_or_default().to_string_lossy()));
            Some(out)
        } else {
            None
        }
    }

    pub fn filtered(&self) -> Vec<&NoteEntry> {
        let q = self.search_query.trim().to_ascii_lowercase();
        self.notes
            .iter()
            .filter(|n| {
                q.is_empty()
                    || n.title.to_ascii_lowercase().contains(&q)
                    || n.body.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    fn sort_notes(&mut self) {
        self.notes.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.updated_epoch.cmp(&a.updated_epoch))
        });
    }
}

fn derive_title(body: &str, id: u64) -> String {
    let first = body
        .lines()
        .find(|l| !l.trim().is_empty())
        .map(|l| l.trim().trim_start_matches('#').trim())
        .unwrap_or("");
    if first.is_empty() {
        format!("Note {}", id)
    } else {
        first.chars().take(28).collect()
    }
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn notes_store_path() -> PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    appdata.join("xflot").join("notes.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_create_edit_pin_and_markdown_title() {
        let mut nm = NotesManager::default();
        nm.loaded = true;
        let id = nm.create_note();
        for c in "# Release Plan\n- Ship icons".chars() {
            nm.push_char(c);
        }
        assert_eq!(nm.active_note().unwrap().title, "Release Plan");
        nm.toggle_pin(id);
        assert!(nm.active_note().unwrap().pinned);
        assert_eq!(nm.filtered().len(), 1);
    }
}
