use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeEventKind {
    NoteChanged,
    TaskChanged,
    FocusChanged,
    MediaChanged,
    AppearanceChanged,
    NotificationEvent,
    WidgetChanged,
    AgentActivityChanged,
    WidgetActionTriggered,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeDomainEvent {
    pub seq: u64,
    pub epoch_secs: u64,
    pub kind: BridgeEventKind,
    pub action: String,
    pub payload: Value,
}

pub struct BridgeEventHub {
    events: VecDeque<BridgeDomainEvent>,
    max_events: usize,
    next_seq: u64,
}

impl Default for BridgeEventHub {
    fn default() -> Self {
        Self::new(256)
    }
}

impl BridgeEventHub {
    pub fn new(max_events: usize) -> Self {
        let cap = max_events.clamp(32, 2048);
        Self {
            events: VecDeque::with_capacity(cap),
            max_events: cap,
            next_seq: 1,
        }
    }

    pub fn set_max_events(&mut self, max_events: usize) {
        self.max_events = max_events.clamp(32, 2048);
        while self.events.len() > self.max_events {
            self.events.pop_front();
        }
    }

    pub fn emit(&mut self, kind: BridgeEventKind, action: impl Into<String>, payload: Value) -> u64 {
        while self.events.len() >= self.max_events {
            self.events.pop_front();
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.events.push_back(BridgeDomainEvent {
            seq,
            epoch_secs: now_epoch(),
            kind,
            action: action.into(),
            payload,
        });
        seq
    }

    pub fn latest_seq(&self) -> u64 {
        self.next_seq.saturating_sub(1)
    }

    pub fn poll_since(&self, since_seq: u64, limit: usize) -> Vec<BridgeDomainEvent> {
        self.events
            .iter()
            .filter(|e| e.seq > since_seq)
            .take(limit.clamp(1, 200))
            .cloned()
            .collect()
    }
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
