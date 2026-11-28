use crate::core::events::{SmartActivityEvent, SysNotifyKind};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskPriority {
    High,
    Medium,
    Low,
}

impl TaskPriority {
    pub fn label(&self) -> &'static str {
        match self {
            Self::High => "HIGH",
            Self::Medium => "MED",
            Self::Low => "LOW",
        }
    }

    pub fn next(&self) -> Self {
        match self {
            Self::High => Self::Medium,
            Self::Medium => Self::Low,
            Self::Low => Self::High,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskItem {
    pub id: u64,
    pub title: String,
    pub priority: TaskPriority,
    pub due_hhmm: Option<String>,
    pub completed: bool,
    #[serde(default)]
    pub reminded: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedTasks {
    items: Vec<TaskItem>,
}

pub struct TasksManager {
    pub items: Vec<TaskItem>,
    pub draft_title: String,
    pub draft_priority: TaskPriority,
    pub draft_due_hhmm: Option<String>,
    next_id: u64,
    loaded: bool,
}

impl Default for TasksManager {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            draft_title: String::new(),
            draft_priority: TaskPriority::Medium,
            draft_due_hhmm: None,
            next_id: 1,
            loaded: false,
        }
    }
}

impl TasksManager {
    pub fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let path = tasks_store_path();
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(p) = toml::from_str::<PersistedTasks>(&raw) {
                self.items = p.items;
                self.next_id = self.items.iter().map(|i| i.id + 1).max().unwrap_or(1);
            }
        }
    }

    pub fn save(&self) {
        let path = tasks_store_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let payload = PersistedTasks { items: self.items.clone() };
        if let Ok(txt) = toml::to_string_pretty(&payload) {
            let tmp = path.with_extension("toml.tmp");
            if std::fs::write(&tmp, txt).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn add_task(&mut self, title: &str, pri: TaskPriority, due: Option<String>) -> Option<u64> {
        self.ensure_loaded();
        let t = title.trim();
        if t.is_empty() {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.items.insert(
            0,
            TaskItem {
                id,
                title: t.to_string(),
                priority: pri,
                due_hhmm: due,
                completed: false,
                reminded: false,
            },
        );
        self.save();
        Some(id)
    }

    pub fn commit_draft(&mut self) {
        let t = std::mem::take(&mut self.draft_title);
        let due = self.draft_due_hhmm.take();
        let _ = self.add_task(&t, self.draft_priority, due);
    }

    pub fn toggle_complete(&mut self, id: u64) {
        self.ensure_loaded();
        if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
            it.completed = !it.completed;
        }
        self.save();
    }

    pub fn delete_task(&mut self, id: u64) {
        self.ensure_loaded();
        self.items.retain(|i| i.id != id);
        self.save();
    }

    pub fn stats(&self) -> (usize, usize) {
        let done = self.items.iter().filter(|i| i.completed).count();
        (done, self.items.len())
    }

    pub fn poll_due_reminders(&mut self, now_hhmm: &str) -> Vec<SmartActivityEvent> {
        if !self.loaded {
            self.ensure_loaded();
        }
        let mut due_events = Vec::new();
        let mut any = false;
        for it in &mut self.items {
            if !it.completed && !it.reminded {
                if let Some(ref due) = it.due_hhmm {
                    if due == now_hhmm {
                        it.reminded = true;
                        any = true;
                        let mut ev = SmartActivityEvent::simple(
                            SysNotifyKind::AppToast,
                            format!("task_rem:{}", it.id),
                            "Task Reminder",
                            format!("{} · {}", it.title, it.priority.label()),
                        );
                        ev.app_name = Some("Tasks".into());
                        ev.arrival_time = Some(now_hhmm.to_string());
                        ev.is_sensitive = false;
                        due_events.push(ev);
                    }
                }
            }
        }
        if any {
            self.save();
        }
        due_events
    }
}

fn tasks_store_path() -> PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    appdata.join("xflot").join("tasks.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks_crud_and_live_activity_reminder() {
        let mut tm = TasksManager::default();
        tm.loaded = true;
        let id = tm.add_task("Review PR", TaskPriority::High, Some("09:30".into())).unwrap();
        assert_eq!(tm.stats(), (0, 1));
        let evs = tm.poll_due_reminders("09:30");
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].title, "Task Reminder");
        // Does not repeat once reminded
        assert!(tm.poll_due_reminders("09:30").is_empty());
        tm.toggle_complete(id);
        assert_eq!(tm.stats(), (1, 1));
    }
}
