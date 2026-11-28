use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Idle,
    Thinking,
    Researching,
    Coding,
    Building,
    Testing,
    WaitingForApproval,
    Completed,
    Failed,
    Disconnected,
}

impl AgentStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Thinking => "Thinking",
            Self::Researching => "Researching",
            Self::Coding => "Coding",
            Self::Building => "Building",
            Self::Testing => "Testing",
            Self::WaitingForApproval => "Approval Needed",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Disconnected => "Disconnected",
        }
    }

    pub fn is_live_in_island(&self) -> bool {
        matches!(
            self,
            Self::Thinking
                | Self::Researching
                | Self::Coding
                | Self::Building
                | Self::Testing
                | Self::WaitingForApproval
                | Self::Completed
                | Self::Failed
        )
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Disconnected)
    }

    pub fn accent_rgb(&self) -> [u8; 3] {
        match self {
            Self::Idle => [148, 163, 184],
            Self::Thinking => [168, 85, 247],
            Self::Researching => [56, 189, 248],
            Self::Coding => [79, 140, 255],
            Self::Building => [251, 191, 36],
            Self::Testing => [45, 212, 191],
            Self::WaitingForApproval => [245, 158, 11],
            Self::Completed => [52, 211, 153],
            Self::Failed => [244, 63, 94],
            Self::Disconnected => [100, 116, 139],
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "idle" => Some(Self::Idle),
            "thinking" => Some(Self::Thinking),
            "researching" => Some(Self::Researching),
            "coding" => Some(Self::Coding),
            "building" => Some(Self::Building),
            "testing" => Some(Self::Testing),
            "waiting_for_approval" | "waitingforapproval" | "approval" => Some(Self::WaitingForApproval),
            "completed" | "done" => Some(Self::Completed),
            "failed" | "error" => Some(Self::Failed),
            "disconnected" => Some(Self::Disconnected),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentApprovalRequest {
    pub request_id: String,
    pub title: String,
    pub detail: String,
    #[serde(default)]
    pub decision: Option<String>, // "approved" | "rejected"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSession {
    pub ui_id: u64,
    pub session_id: String,
    pub client_id: String,
    pub agent_name: String,
    pub project_name: String,
    pub current_task: String,
    pub current_stage: String,
    /// Only populated when explicitly provided by the agent; never fabricated.
    pub progress_pct: Option<f32>,
    pub completed_steps: Vec<String>,
    pub elapsed_secs: u64,
    /// Only populated when explicitly provided by the agent; never fabricated.
    pub eta_secs: Option<u64>,
    pub status: AgentStatus,
    pub approval_request: Option<AgentApprovalRequest>,
    pub supported_actions: Vec<String>,
    pub summary: Option<String>,
    pub error_message: Option<String>,
    pub started_epoch: u64,
    pub updated_epoch: u64,
    #[serde(skip)]
    pub started_at: Option<Instant>,
    #[serde(skip)]
    pub last_heartbeat: Option<Instant>,
    #[serde(skip)]
    pub finished_at: Option<Instant>,
}

pub struct AgentSessionManager {
    pub sessions: Vec<AgentSession>,
    next_ui_id: u64,
    pub subview_widgets: bool,
}

impl Default for AgentSessionManager {
    fn default() -> Self {
        Self {
            sessions: Vec::new(),
            next_ui_id: 1,
            subview_widgets: false,
        }
    }
}

impl AgentSessionManager {
    pub fn register(
        &mut self,
        client_id: &str,
        session_id: Option<String>,
        agent_name: String,
        project_name: String,
        current_task: String,
        current_stage: String,
        supported_actions: Vec<String>,
    ) -> AgentSession {
        let now_inst = Instant::now();
        let now_ep = now_epoch();
        let sid = session_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{}-{}", client_id, now_ep));

        if let Some(existing) = self.sessions.iter_mut().find(|s| s.session_id == sid) {
            existing.client_id = client_id.to_string();
            existing.agent_name = agent_name;
            existing.project_name = project_name;
            existing.current_task = current_task;
            existing.current_stage = current_stage;
            existing.supported_actions = supported_actions;
            existing.status = AgentStatus::Idle;
            existing.updated_epoch = now_ep;
            existing.last_heartbeat = Some(now_inst);
            existing.finished_at = None;
            existing.error_message = None;
            return existing.clone();
        }

        // Bound maximum tracked sessions to avoid unbounded growth
        if self.sessions.len() >= 24 {
            if let Some(pos) = self.sessions.iter().position(|s| s.status.is_terminal()) {
                self.sessions.remove(pos);
            } else {
                self.sessions.remove(0);
            }
        }

        let ui_id = self.next_ui_id;
        self.next_ui_id += 1;
        let sess = AgentSession {
            ui_id,
            session_id: sid,
            client_id: client_id.to_string(),
            agent_name,
            project_name,
            current_task,
            current_stage,
            progress_pct: None,
            completed_steps: Vec::new(),
            elapsed_secs: 0,
            eta_secs: None,
            status: AgentStatus::Idle,
            approval_request: None,
            supported_actions,
            summary: None,
            error_message: None,
            started_epoch: now_ep,
            updated_epoch: now_ep,
            started_at: Some(now_inst),
            last_heartbeat: Some(now_inst),
            finished_at: None,
        };
        self.sessions.insert(0, sess.clone());
        sess
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_activity(
        &mut self,
        session_id: &str,
        status: Option<AgentStatus>,
        current_task: Option<String>,
        current_stage: Option<String>,
        progress_pct: Option<f32>,
        eta_secs: Option<u64>,
        completed_steps: Option<Vec<String>>,
        add_step: Option<String>,
        approval_request: Option<Option<AgentApprovalRequest>>,
        supported_actions: Option<Vec<String>>,
    ) -> Result<AgentSession, &'static str> {
        let now_inst = Instant::now();
        let now_ep = now_epoch();
        let Some(s) = self.sessions.iter_mut().find(|s| s.session_id == session_id) else {
            return Err("session_not_found");
        };
        if let Some(st) = status {
            s.status = st;
            if !st.is_terminal() {
                s.finished_at = None;
            }
        }
        if let Some(t) = current_task {
            s.current_task = t;
        }
        if let Some(st) = current_stage {
            s.current_stage = st;
        }
        if let Some(p) = progress_pct {
            s.progress_pct = Some(p.clamp(0.0, 100.0));
        }
        if let Some(eta) = eta_secs {
            s.eta_secs = Some(eta);
        }
        if let Some(steps) = completed_steps {
            s.completed_steps = steps.into_iter().take(64).collect();
        }
        if let Some(step) = add_step {
            let trimmed = step.trim().to_string();
            if !trimmed.is_empty() && s.completed_steps.len() < 64 {
                s.completed_steps.push(trimmed);
            }
        }
        if let Some(req) = approval_request {
            s.approval_request = req;
            if s.approval_request.is_some() {
                s.status = AgentStatus::WaitingForApproval;
            }
        }
        if let Some(acts) = supported_actions {
            s.supported_actions = acts;
        }
        s.elapsed_secs = s
            .started_at
            .map(|st| now_inst.saturating_duration_since(st).as_secs())
            .unwrap_or(now_ep.saturating_sub(s.started_epoch));
        s.updated_epoch = now_ep;
        s.last_heartbeat = Some(now_inst);
        Ok(s.clone())
    }

    pub fn complete_activity(
        &mut self,
        session_id: &str,
        summary: Option<String>,
        progress_pct: Option<f32>,
    ) -> Result<AgentSession, &'static str> {
        let now_inst = Instant::now();
        let now_ep = now_epoch();
        let Some(s) = self.sessions.iter_mut().find(|s| s.session_id == session_id) else {
            return Err("session_not_found");
        };
        s.status = AgentStatus::Completed;
        if let Some(p) = progress_pct {
            s.progress_pct = Some(p.clamp(0.0, 100.0));
        }
        s.eta_secs = None;
        s.approval_request = None;
        s.summary = summary;
        s.elapsed_secs = s
            .started_at
            .map(|st| now_inst.saturating_duration_since(st).as_secs())
            .unwrap_or(now_ep.saturating_sub(s.started_epoch));
        s.updated_epoch = now_ep;
        s.last_heartbeat = Some(now_inst);
        s.finished_at = Some(now_inst);
        Ok(s.clone())
    }

    pub fn fail_activity(
        &mut self,
        session_id: &str,
        error: String,
    ) -> Result<AgentSession, &'static str> {
        let now_inst = Instant::now();
        let now_ep = now_epoch();
        let Some(s) = self.sessions.iter_mut().find(|s| s.session_id == session_id) else {
            return Err("session_not_found");
        };
        s.status = AgentStatus::Failed;
        s.eta_secs = None;
        s.error_message = Some(error);
        s.elapsed_secs = s
            .started_at
            .map(|st| now_inst.saturating_duration_since(st).as_secs())
            .unwrap_or(now_ep.saturating_sub(s.started_epoch));
        s.updated_epoch = now_ep;
        s.last_heartbeat = Some(now_inst);
        s.finished_at = Some(now_inst);
        Ok(s.clone())
    }

    pub fn heartbeat(&mut self, session_id: &str) -> Result<AgentSession, &'static str> {
        let now_inst = Instant::now();
        let now_ep = now_epoch();
        let Some(s) = self.sessions.iter_mut().find(|s| s.session_id == session_id) else {
            return Err("session_not_found");
        };
        if s.status == AgentStatus::Disconnected {
            s.status = AgentStatus::Idle;
        }
        s.elapsed_secs = s
            .started_at
            .map(|st| now_inst.saturating_duration_since(st).as_secs())
            .unwrap_or(now_ep.saturating_sub(s.started_epoch));
        s.updated_epoch = now_ep;
        s.last_heartbeat = Some(now_inst);
        Ok(s.clone())
    }

    pub fn unregister(&mut self, session_id: &str) -> bool {
        let before = self.sessions.len();
        self.sessions.retain(|s| s.session_id != session_id);
        self.sessions.len() != before
    }

    pub fn disconnect_client(&mut self, client_id: &str) -> usize {
        let mut count = 0;
        let now_inst = Instant::now();
        for s in &mut self.sessions {
            if s.client_id.eq_ignore_ascii_case(client_id) && !s.status.is_terminal() {
                s.status = AgentStatus::Disconnected;
                s.finished_at = Some(now_inst);
                count += 1;
            }
        }
        count
    }

    pub fn resolve_approval(&mut self, ui_id: u64, approved: bool) -> Option<AgentSession> {
        let s = self.sessions.iter_mut().find(|s| s.ui_id == ui_id)?;
        if let Some(ref mut req) = s.approval_request {
            req.decision = Some(if approved { "approved".into() } else { "rejected".into() });
        }
        if s.status == AgentStatus::WaitingForApproval {
            s.status = if approved { AgentStatus::Thinking } else { AgentStatus::Idle };
        }
        s.updated_epoch = now_epoch();
        Some(s.clone())
    }

    pub fn dismiss_by_ui_id(&mut self, ui_id: u64) -> bool {
        let before = self.sessions.len();
        self.sessions.retain(|s| s.ui_id != ui_id);
        self.sessions.len() != before
    }

    /// Marks stale sessions Disconnected and auto-dismisses finished sessions after `completed_dismiss_secs`.
    pub fn tick_maintenance(&mut self, stale_timeout_secs: u64, completed_dismiss_secs: u64) -> bool {
        let now_inst = Instant::now();
        let now_ep = now_epoch();
        let stale_dur = Duration::from_secs(stale_timeout_secs.max(5));
        let dismiss_dur = Duration::from_secs(completed_dismiss_secs.max(1));
        let mut changed = false;

        for s in &mut self.sessions {
            if !s.status.is_terminal() && s.status != AgentStatus::Idle {
                s.elapsed_secs = s
                    .started_at
                    .map(|st| now_inst.saturating_duration_since(st).as_secs())
                    .unwrap_or(now_ep.saturating_sub(s.started_epoch));
            }
            if !s.status.is_terminal() {
                if let Some(hb) = s.last_heartbeat {
                    if now_inst.saturating_duration_since(hb) > stale_dur {
                        s.status = AgentStatus::Disconnected;
                        s.finished_at = Some(now_inst);
                        changed = true;
                    }
                }
            }
        }

        let before = self.sessions.len();
        self.sessions.retain(|s| {
            if matches!(s.status, AgentStatus::Completed | AgentStatus::Failed) {
                if let Some(fin) = s.finished_at {
                    return now_inst.saturating_duration_since(fin) < dismiss_dur;
                }
            }
            true
        });
        if self.sessions.len() != before {
            changed = true;
        }
        changed
    }

    pub fn active_island_sessions(&self) -> Vec<&AgentSession> {
        self.sessions
            .iter()
            .filter(|s| s.status.is_live_in_island())
            .collect()
    }

    pub fn has_compact_activity(&self) -> bool {
        self.sessions.iter().any(|s| s.status.is_live_in_island())
    }

    pub fn needs_approval(&self) -> bool {
        self.sessions
            .iter()
            .any(|s| s.status == AgentStatus::WaitingForApproval)
    }

    pub fn primary_session(&self) -> Option<&AgentSession> {
        self.sessions
            .iter()
            .find(|s| s.status == AgentStatus::WaitingForApproval)
            .or_else(|| self.sessions.iter().find(|s| s.status.is_live_in_island()))
            .or_else(|| self.sessions.first())
    }
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_session_lifecycle_never_invents_progress_and_marks_stale() {
        let mut mgr = AgentSessionManager::default();
        let reg = mgr.register(
            "claude-code",
            Some("sess-1".into()),
            "Claude Code".into(),
            "xflot".into(),
            "Implementing AI Bridge".into(),
            "Coding".into(),
            vec!["approve".into()],
        );
        assert_eq!(reg.progress_pct, None);
        assert_eq!(reg.eta_secs, None);

        let upd = mgr
            .update_activity(
                "sess-1",
                Some(AgentStatus::Coding),
                None,
                Some("Writing IPC".into()),
                None,
                None,
                None,
                Some("Created protocol.rs".into()),
                None,
                None,
            )
            .unwrap();
        assert_eq!(upd.progress_pct, None);
        assert_eq!(upd.completed_steps.len(), 1);
        assert!(mgr.has_compact_activity());

        // Simulate stale heartbeat -> Disconnected
        mgr.sessions[0].last_heartbeat = Some(Instant::now() - Duration::from_secs(120));
        assert!(mgr.tick_maintenance(45, 8));
        assert_eq!(mgr.sessions[0].status, AgentStatus::Disconnected);
        assert!(!mgr.has_compact_activity());
    }
}
