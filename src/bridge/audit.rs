use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditOutcome {
    Allowed,
    Denied,
    InvalidInput,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditLogEntry {
    pub seq: u64,
    pub epoch_secs: u64,
    pub client_id: String,
    pub tool: String,
    pub outcome: AuditOutcome,
    pub duration_us: u64,
    pub summary: String,
}

pub struct AuditLog {
    entries: VecDeque<AuditLogEntry>,
    max_entries: usize,
    next_seq: u64,
}

impl Default for AuditLog {
    fn default() -> Self {
        Self::new(200)
    }
}

impl AuditLog {
    pub fn new(max_entries: usize) -> Self {
        let cap = max_entries.clamp(16, 1000);
        Self {
            entries: VecDeque::with_capacity(cap),
            max_entries: cap,
            next_seq: 1,
        }
    }

    pub fn set_max_entries(&mut self, max_entries: usize) {
        self.max_entries = max_entries.clamp(16, 1000);
        while self.entries.len() > self.max_entries {
            self.entries.pop_back();
        }
    }

    pub fn record(
        &mut self,
        client_id: &str,
        tool: &str,
        outcome: AuditOutcome,
        duration_us: u64,
        summary: impl Into<String>,
    ) {
        while self.entries.len() >= self.max_entries {
            self.entries.pop_back();
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        let clean_summary: String = summary.into().chars().take(160).collect();
        self.entries.push_front(AuditLogEntry {
            seq,
            epoch_secs: now_epoch(),
            client_id: client_id.to_string(),
            tool: tool.to_string(),
            outcome,
            duration_us,
            summary: clean_summary,
        });
    }

    pub fn recent(&self, limit: usize) -> Vec<AuditLogEntry> {
        self.entries.iter().take(limit.clamp(1, 200)).cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
