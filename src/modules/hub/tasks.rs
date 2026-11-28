use crate::core::events::{SmartActivityEvent, SysNotifyKind};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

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

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "high" | "urgent" | "p0" | "p1" => Some(Self::High),
            "medium" | "med" | "normal" | "p2" => Some(Self::Medium),
            "low" | "p3" => Some(Self::Low),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubtaskItem {
    pub id: u64,
    pub title: String,
    pub completed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskItem {
    pub id: u64,
    pub title: String,
    pub priority: TaskPriority,
    pub due_hhmm: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub subtasks: Vec<SubtaskItem>,
    pub completed: bool,
    #[serde(default)]
    pub reminded: bool,
    #[serde(default)]
    pub order_index: u64,
    #[serde(default)]
    pub created_epoch: u64,
    #[serde(default)]
    pub updated_epoch: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedTasks {
    items: Vec<TaskItem>,
    #[serde(default)]
    projects: Vec<String>,
}

pub struct TasksManager {
    pub items: Vec<TaskItem>,
    pub projects: Vec<String>,
    pub draft_title: String,
    pub draft_priority: TaskPriority,
    pub draft_due_hhmm: Option<String>,
    pub editing_task_id: Option<u64>,
    pub editing_task_text: String,
    next_id: u64,
    next_subtask_id: u64,
    loaded: bool,
}

impl Default for TasksManager {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            projects: Vec::new(),
            draft_title: String::new(),
            draft_priority: TaskPriority::Medium,
            draft_due_hhmm: None,
            editing_task_id: None,
            editing_task_text: String::new(),
            next_id: 1,
            next_subtask_id: 1,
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
                self.projects = p.projects;
                self.next_id = self.items.iter().map(|i| i.id + 1).max().unwrap_or(1);
                let max_sub = self
                    .items
                    .iter()
                    .flat_map(|i| i.subtasks.iter().map(|s| s.id + 1))
                    .max()
                    .unwrap_or(1);
                self.next_subtask_id = max_sub;
            }
        }
    }

    pub fn save(&self) {
        let path = tasks_store_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let payload = PersistedTasks {
            items: self.items.clone(),
            projects: self.projects.clone(),
        };
        if let Ok(txt) = toml::to_string_pretty(&payload) {
            let tmp = path.with_extension("toml.tmp");
            if std::fs::write(&tmp, txt).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn add_task(&mut self, title: &str, pri: TaskPriority, due: Option<String>) -> Option<u64> {
        self.create_task_full(title, pri, due, None, None, Vec::new())
            .map(|t| t.id)
    }

    pub fn create_task_full(
        &mut self,
        title: &str,
        pri: TaskPriority,
        due_hhmm: Option<String>,
        due_date: Option<String>,
        project: Option<String>,
        subtask_titles: Vec<String>,
    ) -> Option<TaskItem> {
        self.ensure_loaded();
        let t = title.trim();
        if t.is_empty() {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        let now = now_epoch();
        let clean_proj = project.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
        if let Some(ref p) = clean_proj {
            if !self.projects.iter().any(|x| x.eq_ignore_ascii_case(p)) {
                self.projects.push(p.clone());
            }
        }
        let mut subtasks = Vec::new();
        for st in subtask_titles {
            let st_trim = st.trim();
            if !st_trim.is_empty() {
                let sid = self.next_subtask_id;
                self.next_subtask_id += 1;
                subtasks.push(SubtaskItem {
                    id: sid,
                    title: st_trim.to_string(),
                    completed: false,
                });
            }
        }
        let item = TaskItem {
            id,
            title: t.to_string(),
            priority: pri,
            due_hhmm: due_hhmm.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            due_date: due_date.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            project: clean_proj,
            subtasks,
            completed: false,
            reminded: false,
            order_index: id,
            created_epoch: now,
            updated_epoch: now,
        };
        self.items.insert(0, item.clone());
        self.save();
        Some(item)
    }

    pub fn create_project(&mut self, name: &str) -> Result<String, &'static str> {
        self.ensure_loaded();
        let clean = name.trim();
        if clean.is_empty() {
            return Err("empty_project_name");
        }
        if !self.projects.iter().any(|p| p.eq_ignore_ascii_case(clean)) {
            self.projects.push(clean.to_string());
            self.save();
        }
        Ok(clean.to_string())
    }

    pub fn update_task_full(
        &mut self,
        id: u64,
        title: Option<String>,
        priority: Option<TaskPriority>,
        due_hhmm: Option<Option<String>>,
        due_date: Option<Option<String>>,
        project: Option<Option<String>>,
        completed: Option<bool>,
        subtasks: Option<Vec<SubtaskItem>>,
    ) -> Result<TaskItem, &'static str> {
        self.ensure_loaded();
        if self.editing_task_id == Some(id) {
            return Err("task_being_edited_by_user");
        }
        let Some(pos) = self.items.iter().position(|i| i.id == id) else {
            return Err("task_not_found");
        };
        let mut new_proj_to_add: Option<String> = None;
        {
            let it = &mut self.items[pos];
            if let Some(t) = title {
                let tr = t.trim();
                if tr.is_empty() {
                    return Err("empty_title");
                }
                it.title = tr.to_string();
            }
            if let Some(p) = priority {
                it.priority = p;
            }
            if let Some(dh) = due_hhmm {
                it.due_hhmm = dh.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                it.reminded = false;
            }
            if let Some(dd) = due_date {
                it.due_date = dd.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            }
            if let Some(pr) = project {
                let clean = pr.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                if let Some(ref p) = clean {
                    new_proj_to_add = Some(p.clone());
                }
                it.project = clean;
            }
            if let Some(c) = completed {
                it.completed = c;
            }
            if let Some(subs) = subtasks {
                it.subtasks = subs;
            }
            it.updated_epoch = now_epoch();
        }
        if let Some(p) = new_proj_to_add {
            if !self.projects.iter().any(|x| x.eq_ignore_ascii_case(&p)) {
                self.projects.push(p);
            }
        }
        let cloned = self.items[pos].clone();
        self.save();
        Ok(cloned)
    }

    pub fn set_completed(&mut self, id: u64, completed: bool) -> Result<TaskItem, &'static str> {
        self.update_task_full(id, None, None, None, None, None, Some(completed), None)
    }

    pub fn set_priority(&mut self, id: u64, priority: TaskPriority) -> Result<TaskItem, &'static str> {
        self.update_task_full(id, None, Some(priority), None, None, None, None, None)
    }

    pub fn set_due_date(
        &mut self,
        id: u64,
        due_date: Option<String>,
        due_hhmm: Option<String>,
    ) -> Result<TaskItem, &'static str> {
        self.update_task_full(
            id,
            None,
            None,
            Some(due_hhmm),
            Some(due_date),
            None,
            None,
            None,
        )
    }

    pub fn reorder_tasks(&mut self, ordered_ids: &[u64]) -> Result<Vec<TaskItem>, &'static str> {
        self.ensure_loaded();
        if ordered_ids.is_empty() {
            return Err("empty_order");
        }
        let mut reordered = Vec::with_capacity(self.items.len());
        for &id in ordered_ids {
            if let Some(pos) = self.items.iter().position(|i| i.id == id) {
                reordered.push(self.items.remove(pos));
            }
        }
        reordered.append(&mut self.items);
        for (idx, item) in reordered.iter_mut().enumerate() {
            item.order_index = idx as u64;
        }
        self.items = reordered;
        self.save();
        Ok(self.items.clone())
    }

    pub fn add_subtask(&mut self, task_id: u64, title: &str) -> Result<TaskItem, &'static str> {
        self.ensure_loaded();
        let tr = title.trim();
        if tr.is_empty() {
            return Err("empty_subtask_title");
        }
        let sid = self.next_subtask_id;
        self.next_subtask_id += 1;
        let Some(it) = self.items.iter_mut().find(|i| i.id == task_id) else {
            return Err("task_not_found");
        };
        it.subtasks.push(SubtaskItem {
            id: sid,
            title: tr.to_string(),
            completed: false,
        });
        it.updated_epoch = now_epoch();
        let cloned = it.clone();
        self.save();
        Ok(cloned)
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
            it.updated_epoch = now_epoch();
        }
        self.save();
    }

    pub fn delete_task(&mut self, id: u64) {
        self.ensure_loaded();
        self.items.retain(|i| i.id != id);
        if self.editing_task_id == Some(id) {
            self.editing_task_id = None;
            self.editing_task_text.clear();
        }
        self.save();
    }

    pub fn delete_task_checked(&mut self, id: u64) -> bool {
        self.ensure_loaded();
        let before = self.items.len();
        self.items.retain(|i| i.id != id);
        if self.items.len() == before {
            return false;
        }
        if self.editing_task_id == Some(id) {
            self.editing_task_id = None;
            self.editing_task_text.clear();
        }
        self.save();
        true
    }

    pub fn start_edit_task(&mut self, id: u64) -> bool {
        self.ensure_loaded();
        if let Some(it) = self.items.iter().find(|i| i.id == id) {
            self.editing_task_id = Some(id);
            self.editing_task_text = it.title.clone();
            true
        } else {
            false
        }
    }

    pub fn commit_edit_task(&mut self) -> bool {
        let Some(id) = self.editing_task_id.take() else {
            return false;
        };
        let txt = self.editing_task_text.trim().to_string();
        self.editing_task_text.clear();
        if txt.is_empty() {
            return false;
        }
        if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
            it.title = txt;
            it.updated_epoch = now_epoch();
        }
        self.save();
        true
    }

    pub fn cancel_edit_task(&mut self) {
        self.editing_task_id = None;
        self.editing_task_text.clear();
    }

    pub fn cycle_task_priority(&mut self, id: u64) {
        self.ensure_loaded();
        if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
            it.priority = it.priority.next();
            it.updated_epoch = now_epoch();
        }
        self.save();
    }

    pub fn cycle_draft_due(&mut self) {
        self.draft_due_hhmm = match self.draft_due_hhmm.as_deref() {
            None => Some("09:00".to_string()),
            Some("09:00") => Some("13:00".to_string()),
            Some("13:00") => Some("17:00".to_string()),
            Some("17:00") => Some("20:00".to_string()),
            _ => None,
        };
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

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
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
        assert!(tm.poll_due_reminders("09:30").is_empty());
        tm.toggle_complete(id);
        assert_eq!(tm.stats(), (1, 1));
    }

    #[test]
    fn tasks_projects_subtasks_and_reorder() {
        let mut tm = TasksManager::default();
        tm.loaded = true;
        let t1 = tm
            .create_task_full(
                "Study algorithms",
                TaskPriority::High,
                Some("14:00".into()),
                Some("2026-12-01".into()),
                Some("CS101".into()),
                vec!["Read chapter 3".into(), "Solve 5 problems".into()],
            )
            .unwrap();
        let t2 = tm
            .create_task_full("Write tests", TaskPriority::Medium, None, None, Some("CS101".into()), vec![])
            .unwrap();
        assert_eq!(t1.subtasks.len(), 2);
        assert_eq!(tm.projects, vec!["CS101".to_string()]);
        let reordered = tm.reorder_tasks(&[t1.id, t2.id]).unwrap();
        assert_eq!(reordered[0].id, t1.id);
        assert_eq!(reordered[1].id, t2.id);
    }
}