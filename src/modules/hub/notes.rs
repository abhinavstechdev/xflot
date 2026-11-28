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
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub explicit_title: bool,
    #[serde(default)]
    pub created_epoch: u64,
    pub updated_epoch: u64,
    #[serde(default = "default_revision")]
    pub revision: u64,
}

fn default_revision() -> u64 {
    1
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
                for n in &mut self.notes {
                    if n.created_epoch == 0 {
                        n.created_epoch = n.updated_epoch;
                    }
                    if n.revision == 0 {
                        n.revision = 1;
                    }
                }
                self.next_id = self.notes.iter().map(|n| n.id + 1).max().unwrap_or(1);
            }
        }
        if self.notes.is_empty() {
            let now = now_epoch();
            self.notes.push(NoteEntry {
                id: 1,
                title: "Scratchpad".to_string(),
                body: "# Quick Note\n- Capture thoughts cleanly\n- Supports *Markdown* & auto-save".to_string(),
                pinned: true,
                tags: vec!["welcome".to_string()],
                folder: String::new(),
                explicit_title: true,
                created_epoch: now,
                updated_epoch: now,
                revision: 1,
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
        let now = now_epoch();
        let n = NoteEntry {
            id,
            title: format!("Note {}", id),
            body: String::new(),
            pinned: false,
            tags: Vec::new(),
            folder: String::new(),
            explicit_title: false,
            created_epoch: now,
            updated_epoch: now,
            revision: 1,
        };
        self.notes.insert(0, n);
        self.selected_id = Some(id);
        self.editing_body = true;
        self.sort_notes();
        self.save();
        id
    }

    pub fn create_note_with(
        &mut self,
        title: Option<String>,
        body: String,
        tags: Vec<String>,
        folder: Option<String>,
        pinned: bool,
        select: bool,
    ) -> NoteEntry {
        self.ensure_loaded();
        let id = self.next_id;
        self.next_id += 1;
        let now = now_epoch();
        let clean_title = title.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        let explicit_title = clean_title.is_some();
        let final_title = clean_title.unwrap_or_else(|| derive_title(&body, id));
        let clean_tags = normalize_tags(tags);
        let clean_folder = folder.map(|f| f.trim().to_string()).unwrap_or_default();
        let entry = NoteEntry {
            id,
            title: final_title,
            body: body.chars().take(32768).collect(),
            pinned,
            tags: clean_tags,
            folder: clean_folder,
            explicit_title,
            created_epoch: now,
            updated_epoch: now,
            revision: 1,
        };
        self.notes.insert(0, entry.clone());
        if select || self.selected_id.is_none() {
            self.selected_id = Some(id);
        }
        self.sort_notes();
        self.save();
        self.notes.iter().find(|n| n.id == id).cloned().unwrap_or(entry)
    }

    pub fn get_note(&mut self, id: u64) -> Option<&NoteEntry> {
        self.ensure_loaded();
        self.notes.iter().find(|n| n.id == id)
    }

    pub fn update_note_with(
        &mut self,
        id: u64,
        title: Option<String>,
        body: Option<String>,
        tags: Option<Vec<String>>,
        folder: Option<String>,
        pinned: Option<bool>,
        expected_revision: Option<u64>,
    ) -> Result<NoteEntry, &'static str> {
        self.ensure_loaded();
        let Some(idx) = self.notes.iter().position(|n| n.id == id) else {
            return Err("note_not_found");
        };
        if let Some(exp) = expected_revision {
            if self.notes[idx].revision != exp {
                return Err("revision_conflict");
            }
        }
        let now = now_epoch();
        {
            let n = &mut self.notes[idx];
            if let Some(b) = body {
                n.body = b.chars().take(32768).collect();
                if !n.explicit_title && title.is_none() {
                    n.title = derive_title(&n.body, n.id);
                }
            }
            if let Some(t) = title {
                let trimmed = t.trim().to_string();
                if trimmed.is_empty() {
                    n.explicit_title = false;
                    n.title = derive_title(&n.body, n.id);
                } else {
                    n.explicit_title = true;
                    n.title = trimmed;
                }
            }
            if let Some(tg) = tags {
                n.tags = normalize_tags(tg);
            }
            if let Some(fl) = folder {
                n.folder = fl.trim().to_string();
            }
            if let Some(p) = pinned {
                n.pinned = p;
            }
            n.updated_epoch = now;
            n.revision = n.revision.saturating_add(1);
        }
        self.sort_notes();
        self.save();
        self.notes
            .iter()
            .find(|n| n.id == id)
            .cloned()
            .ok_or("note_not_found")
    }

    pub fn append_to_note(
        &mut self,
        id: u64,
        text: &str,
        newline: bool,
        expected_revision: Option<u64>,
    ) -> Result<NoteEntry, &'static str> {
        self.ensure_loaded();
        let Some(idx) = self.notes.iter().position(|n| n.id == id) else {
            return Err("note_not_found");
        };
        if let Some(exp) = expected_revision {
            if self.notes[idx].revision != exp {
                return Err("revision_conflict");
            }
        }
        {
            let n = &mut self.notes[idx];
            if newline && !n.body.is_empty() && !n.body.ends_with('\n') {
                n.body.push('\n');
            }
            n.body.push_str(text);
            if n.body.chars().count() > 32768 {
                n.body = n.body.chars().take(32768).collect();
            }
            if !n.explicit_title {
                n.title = derive_title(&n.body, n.id);
            }
            n.updated_epoch = now_epoch();
            n.revision = n.revision.saturating_add(1);
        }
        self.sort_notes();
        self.save();
        self.notes
            .iter()
            .find(|n| n.id == id)
            .cloned()
            .ok_or("note_not_found")
    }

    pub fn organize_note(
        &mut self,
        id: u64,
        folder: Option<String>,
        add_tags: Vec<String>,
        remove_tags: Vec<String>,
        pinned: Option<bool>,
    ) -> Result<NoteEntry, &'static str> {
        self.ensure_loaded();
        let Some(idx) = self.notes.iter().position(|n| n.id == id) else {
            return Err("note_not_found");
        };
        {
            let n = &mut self.notes[idx];
            if let Some(fl) = folder {
                n.folder = fl.trim().to_string();
            }
            if !remove_tags.is_empty() {
                let rm: Vec<String> = remove_tags.into_iter().map(|t| t.trim().to_ascii_lowercase()).collect();
                n.tags.retain(|t| !rm.contains(&t.to_ascii_lowercase()));
            }
            if !add_tags.is_empty() {
                let mut combined = n.tags.clone();
                combined.extend(add_tags);
                n.tags = normalize_tags(combined);
            }
            if let Some(p) = pinned {
                n.pinned = p;
            }
            n.updated_epoch = now_epoch();
            n.revision = n.revision.saturating_add(1);
        }
        self.sort_notes();
        self.save();
        self.notes
            .iter()
            .find(|n| n.id == id)
            .cloned()
            .ok_or("note_not_found")
    }

    pub fn search_notes(
        &mut self,
        query: &str,
        tag: Option<&str>,
        folder: Option<&str>,
    ) -> Vec<NoteEntry> {
        self.ensure_loaded();
        let q = query.trim().to_ascii_lowercase();
        let t = tag.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
        let f = folder.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
        self.notes
            .iter()
            .filter(|n| {
                let matches_q = q.is_empty()
                    || n.title.to_ascii_lowercase().contains(&q)
                    || n.body.to_ascii_lowercase().contains(&q)
                    || n.tags.iter().any(|tg| tg.to_ascii_lowercase().contains(&q))
                    || n.folder.to_ascii_lowercase().contains(&q);
                let matches_t = t
                    .as_ref()
                    .map(|tv| n.tags.iter().any(|tg| tg.to_ascii_lowercase() == *tv))
                    .unwrap_or(true);
                let matches_f = f
                    .as_ref()
                    .map(|fv| n.folder.to_ascii_lowercase() == *fv)
                    .unwrap_or(true);
                matches_q && matches_t && matches_f
            })
            .cloned()
            .collect()
    }

    pub fn export_note_data(&mut self, id: u64, format: &str) -> Result<(String, String), &'static str> {
        self.ensure_loaded();
        let Some(n) = self.notes.iter().find(|n| n.id == id).cloned() else {
            return Err("note_not_found");
        };
        let content = match format {
            "json" => serde_json::to_string_pretty(&n).map_err(|_| "serialize_failed")?,
            _ => {
                let mut md = format!("# {}\n\n", n.title);
                if !n.folder.is_empty() || !n.tags.is_empty() {
                    md.push_str("---\n");
                    if !n.folder.is_empty() {
                        md.push_str(&format!("folder: {}\n", n.folder));
                    }
                    if !n.tags.is_empty() {
                        md.push_str(&format!("tags: [{}]\n", n.tags.join(", ")));
                    }
                    md.push_str("---\n\n");
                }
                md.push_str(&n.body);
                md
            }
        };
        let safe: String = n
            .title
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .take(36)
            .collect();
        let ext = if format == "json" { "json" } else { "md" };
        let base = std::env::var_os("USERPROFILE")
            .map(|p| PathBuf::from(p).join("Documents").join("xflot_notes"))
            .unwrap_or_else(|| PathBuf::from("."));
        let _ = std::fs::create_dir_all(&base);
        let out = base.join(format!(
            "{}_{}.{}",
            if safe.is_empty() { "note" } else { &safe },
            n.id,
            ext
        ));
        std::fs::write(&out, &content).map_err(|_| "write_failed")?;
        Ok((out.to_string_lossy().to_string(), content))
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
                if !n.explicit_title {
                    n.title = derive_title(&n.body, n.id);
                }
                n.updated_epoch = now_epoch();
                n.revision = n.revision.saturating_add(1);
                self.save();
            }
        }
    }

    pub fn backspace(&mut self) {
        self.ensure_loaded();
        if let Some(n) = self.active_note_mut() {
            n.body.pop();
            if !n.explicit_title {
                n.title = derive_title(&n.body, n.id);
            }
            n.updated_epoch = now_epoch();
            n.revision = n.revision.saturating_add(1);
            self.save();
        }
    }

    pub fn set_active_body(&mut self, body: String) {
        self.ensure_loaded();
        if let Some(n) = self.active_note_mut() {
            if n.body != body {
                n.body = body;
                if !n.explicit_title {
                    n.title = derive_title(&n.body, n.id);
                }
                n.updated_epoch = now_epoch();
                n.revision = n.revision.saturating_add(1);
                self.save();
            }
        }
    }

    pub fn toggle_pin(&mut self, id: u64) {
        if let Some(n) = self.notes.iter_mut().find(|n| n.id == id) {
            n.pinned = !n.pinned;
            n.revision = n.revision.saturating_add(1);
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

    pub fn delete_note_by_id(&mut self, id: u64) -> bool {
        self.ensure_loaded();
        let before = self.notes.len();
        self.notes.retain(|n| n.id != id);
        if self.notes.len() == before {
            return false;
        }
        if self.selected_id == Some(id) {
            self.selected_id = self.notes.first().map(|n| n.id);
        }
        self.save();
        true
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
                    || n.tags.iter().any(|tg| tg.to_ascii_lowercase().contains(&q))
                    || n.folder.to_ascii_lowercase().contains(&q)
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

fn normalize_tags(tags: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in tags {
        let t = raw.trim().trim_start_matches('#').to_string();
        if !t.is_empty() && !out.iter().any(|x| x.eq_ignore_ascii_case(&t)) {
            out.push(t);
        }
        if out.len() >= 16 {
            break;
        }
    }
    out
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
        first.chars().take(48).collect()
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

    #[test]
    fn notes_ai_tags_folders_append_and_revision_conflict() {
        let mut nm = NotesManager::default();
        nm.loaded = true;
        let created = nm.create_note_with(
            Some("Architecture".into()),
            "Line 1".into(),
            vec!["ai".into(), "design".into()],
            Some("Projects/xflot".into()),
            false,
            false,
        );
        assert_eq!(created.revision, 1);
        assert_eq!(created.folder, "Projects/xflot");
        let appended = nm.append_to_note(created.id, "Line 2", true, Some(1)).unwrap();
        assert_eq!(appended.body, "Line 1\nLine 2");
        assert_eq!(appended.revision, 2);
        assert!(matches!(
            nm.update_note_with(created.id, None, Some("Overwrite".into()), None, None, None, Some(1)),
            Err("revision_conflict")
        ));
        let hits = nm.search_notes("Line 2", Some("ai"), Some("Projects/xflot"));
        assert_eq!(hits.len(), 1);
    }
}