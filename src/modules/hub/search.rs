use crate::core::config::ToolId;
use crate::modules::hub::clipboard::ClipboardManager;
use crate::modules::hub::launcher::AppLauncherManager;
use crate::modules::hub::notes::NotesManager;
use crate::modules::hub::tasks::TasksManager;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub enum SearchHitAction {
    OpenTool(ToolId),
    LaunchPath(String),
    SelectNote(u64),
    ToggleTask(u64),
    CopyText(String),
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub title: String,
    pub subtitle: String,
    pub badge: &'static str,
    pub action: SearchHitAction,
}

#[derive(Default)]
pub struct UniversalSearchState {
    pub query: String,
    pub selected_idx: usize,
    pub last_hits: Vec<SearchHit>,
    cached_files: Vec<(String, String)>,
    files_indexed: bool,
}

impl UniversalSearchState {
    pub fn ensure_file_index(&mut self) {
        if self.files_indexed {
            return;
        }
        self.files_indexed = true;
        if let Some(up) = std::env::var_os("USERPROFILE") {
            let root = PathBuf::from(up);
            for sub in ["Desktop", "Documents", "Downloads"] {
                scan_dir_shallow(&root.join(sub), 0, &mut self.cached_files, 160);
            }
        }
    }

    pub fn release_cache(&mut self) {
        self.cached_files.clear();
        self.last_hits.clear();
        self.files_indexed = false;
    }

    pub fn refresh(
        &mut self,
        enabled_tools: &[ToolId],
        launcher: &mut AppLauncherManager,
        notes: &mut NotesManager,
        tasks: &mut TasksManager,
        clip: &ClipboardManager,
    ) {
        self.last_hits = self.query_results(enabled_tools, launcher, notes, tasks, clip);
    }

    pub fn query_results(
        &mut self,
        enabled_tools: &[ToolId],
        launcher: &mut AppLauncherManager,
        notes: &mut NotesManager,
        tasks: &mut TasksManager,
        clip: &ClipboardManager,
    ) -> Vec<SearchHit> {
        let q = self.query.trim().to_ascii_lowercase();
        let mut hits = Vec::with_capacity(8);

        // 1. Productivity Hub tools
        for &tool in enabled_tools {
            if tool == ToolId::Search {
                continue;
            }
            if q.is_empty() || tool.label().to_ascii_lowercase().contains(&q) {
                hits.push(SearchHit {
                    title: tool.label().to_string(),
                    subtitle: "Open Productivity Module".to_string(),
                    badge: "TOOL",
                    action: SearchHitAction::OpenTool(tool),
                });
            }
            if hits.len() >= 8 {
                return hits;
            }
        }
        if q.is_empty() {
            return hits;
        }

        // 2. Windows Installed Apps & Custom Shortcuts
        launcher.ensure_loaded();
        for app in &launcher.apps {
            if app.name.to_ascii_lowercase().contains(&q) {
                hits.push(SearchHit {
                    title: app.name.clone(),
                    subtitle: if app.is_custom { "Shortcut" } else { "Windows App" }.into(),
                    badge: "APP",
                    action: SearchHitAction::LaunchPath(app.target.clone()),
                });
                if hits.len() >= 8 {
                    return hits;
                }
            }
        }

        // 3. Saved Notes
        notes.ensure_loaded();
        for n in &notes.notes {
            if n.title.to_ascii_lowercase().contains(&q)
                || n.body.to_ascii_lowercase().contains(&q)
            {
                hits.push(SearchHit {
                    title: n.title.clone(),
                    subtitle: "Quick Note".into(),
                    badge: "NOTE",
                    action: SearchHitAction::SelectNote(n.id),
                });
                if hits.len() >= 8 {
                    return hits;
                }
            }
        }

        // 4. Tasks & Reminders
        tasks.ensure_loaded();
        for t in &tasks.items {
            if t.title.to_ascii_lowercase().contains(&q) {
                hits.push(SearchHit {
                    title: t.title.clone(),
                    subtitle: format!("Task · {}", t.priority.label()),
                    badge: "TASK",
                    action: SearchHitAction::ToggleTask(t.id),
                });
                if hits.len() >= 8 {
                    return hits;
                }
            }
        }

        // 5. Clipboard commands/links/entries
        for c in &clip.entries {
            if c.content.to_ascii_lowercase().contains(&q) {
                hits.push(SearchHit {
                    title: c.preview.clone(),
                    subtitle: format!("Clipboard ({})", c.kind.badge()),
                    badge: c.kind.badge(),
                    action: SearchHitAction::CopyText(c.content.clone()),
                });
                if hits.len() >= 8 {
                    return hits;
                }
            }
        }

        // 6. Indexed User Files (Desktop/Documents/Downloads)
        self.ensure_file_index();
        for (name, path) in &self.cached_files {
            if name.to_ascii_lowercase().contains(&q) {
                hits.push(SearchHit {
                    title: name.clone(),
                    subtitle: path.clone(),
                    badge: "FILE",
                    action: SearchHitAction::LaunchPath(path.clone()),
                });
                if hits.len() >= 8 {
                    return hits;
                }
            }
        }

        hits
    }
}

fn scan_dir_shallow(
    dir: &Path,
    depth: u32,
    out: &mut Vec<(String, String)>,
    cap: usize,
) {
    if depth > 1 || out.len() >= cap {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        if out.len() >= cap {
            break;
        }
        let p = ent.path();
        if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
            if !name.starts_with('.') {
                out.push((name.to_string(), p.to_string_lossy().to_string()));
            }
        }
        if p.is_dir() && depth == 0 {
            scan_dir_shallow(&p, depth + 1, out, cap);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn universal_search_finds_tools_notes_and_tasks() {
        let mut us = UniversalSearchState::default();
        let mut launcher = AppLauncherManager::default();
        let mut notes = NotesManager::default();
        notes.create_note();
        for c in "# Architecture Spec".chars() {
            notes.push_char(c);
        }
        let mut tasks = TasksManager::default();
        tasks.add_task("Deploy architecture", crate::modules::hub::tasks::TaskPriority::High, None);
        let clip = ClipboardManager::default();

        us.query = "arch".into();
        let res = us.query_results(&ToolId::default_order(), &mut launcher, &mut notes, &mut tasks, &clip);
        assert!(res.iter().any(|h| h.badge == "NOTE"));
        assert!(res.iter().any(|h| h.badge == "TASK"));
    }
}
