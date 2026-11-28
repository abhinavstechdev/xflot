use crate::activity::types::NotificationHistoryEntry;
use crate::core::config::NotificationsConfig;
use crate::core::events::NotificationAccessState;
use std::collections::{BTreeMap, VecDeque};

#[derive(Default)]
pub struct NotifCenterView {
    pub search_query: String,
    pub group_filter: Option<String>,
    pub scroll_offset: usize,
}

impl NotifCenterView {
    pub fn grouped_apps(history: &VecDeque<NotificationHistoryEntry>) -> Vec<(String, usize)> {
        let mut map: BTreeMap<String, usize> = BTreeMap::new();
        for h in history {
            *map.entry(h.app_name.clone()).or_insert(0) += h.grouped_count.max(1) as usize;
        }
        map.into_iter().collect()
    }

    pub fn filtered<'a>(
        &self,
        history: &'a VecDeque<NotificationHistoryEntry>,
        cfg: &NotificationsConfig,
    ) -> Vec<&'a NotificationHistoryEntry> {
        let q = self.search_query.trim().to_ascii_lowercase();
        history
            .iter()
            .filter(|h| {
                if !cfg.is_app_allowed(&h.app_name, &h.app_name) {
                    return false;
                }
                if let Some(ref g) = self.group_filter {
                    if !h.app_name.eq_ignore_ascii_case(g) {
                        return false;
                    }
                }
                q.is_empty()
                    || h.title.to_ascii_lowercase().contains(&q)
                    || h.subtitle.to_ascii_lowercase().contains(&q)
                    || h.app_name.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }
}

pub fn access_banner_summary(st: &NotificationAccessState) -> &'static str {
    match st {
        NotificationAccessState::Allowed => "Windows notifications connected",
        NotificationAccessState::NotRequested => "Click Request Access to read Windows toasts",
        NotificationAccessState::DeniedByUser => "Permission denied in Windows Settings",
        NotificationAccessState::PackageIdentityRequired(_) => {
            "Unpackaged Win32 app — UserNotificationListener needs app identity"
        }
        NotificationAccessState::Unsupported(_) => "Windows Notification Listener unavailable",
    }
}
