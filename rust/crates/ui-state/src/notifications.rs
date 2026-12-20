//! Pure GPUI-free bounded toast notification state for the desktop shell.

pub const MAX_VISIBLE_TOASTS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

impl ToastLevel {
    pub const fn label(self) -> &'static str {
        match self {
            ToastLevel::Info => "Info",
            ToastLevel::Success => "Success",
            ToastLevel::Warning => "Warning",
            ToastLevel::Error => "Error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastItem {
    pub id: u64,
    pub level: ToastLevel,
    pub message: String,
    pub created_unix: i64,
    pub expires_unix: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationUiEvent {
    DismissToast(u64),
    ClearAll,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotificationState {
    next_id: u64,
    toasts: Vec<ToastItem>,
}

impl NotificationState {
    /// Adds a toast notification, skipping blank messages and evicting the oldest entries
    /// so at most `MAX_VISIBLE_TOASTS` remain visible.
    pub fn push(
        &mut self,
        level: ToastLevel,
        message: impl Into<String>,
        now_unix: i64,
        ttl_secs: i64,
    ) -> Option<u64> {
        let message = message.into();
        let trimmed = message.trim();
        if trimmed.is_empty() {
            return None;
        }

        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        if self.toasts.len() >= MAX_VISIBLE_TOASTS {
            let overflow = self.toasts.len() + 1 - MAX_VISIBLE_TOASTS;
            self.toasts.drain(0..overflow);
        }

        let expires_unix = now_unix.saturating_add(ttl_secs.max(0));
        self.toasts.push(ToastItem {
            id,
            level,
            message: trimmed.to_owned(),
            created_unix: now_unix,
            expires_unix,
        });
        Some(id)
    }

    pub fn dismiss(&mut self, id: u64) -> bool {
        let before = self.toasts.len();
        self.toasts.retain(|toast| toast.id != id);
        self.toasts.len() != before
    }

    pub fn prune_expired(&mut self, now_unix: i64) -> usize {
        let before = self.toasts.len();
        self.toasts.retain(|toast| toast.expires_unix > now_unix);
        before - self.toasts.len()
    }

    pub fn clear(&mut self) -> bool {
        if self.toasts.is_empty() {
            return false;
        }
        self.toasts.clear();
        true
    }

    pub fn visible(&self) -> &[ToastItem] {
        &self.toasts
    }

    pub fn apply_event(&mut self, event: NotificationUiEvent) -> bool {
        match event {
            NotificationUiEvent::DismissToast(id) => self.dismiss(id),
            NotificationUiEvent::ClearAll => self.clear(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_VISIBLE_TOASTS, NotificationState, NotificationUiEvent, ToastLevel};

    /// Risk: unbounded toast queues cover the workspace or evict newer alerts ahead of older ones.
    #[test]
    fn push_enforces_max_visible_limit_by_evicting_oldest() {
        let mut state = NotificationState::default();
        let mut ids = Vec::new();
        for idx in 1..=6 {
            let id = state
                .push(ToastLevel::Info, format!("Event {idx}"), 100 + idx, 30)
                .expect("non-empty message should be queued");
            ids.push(id);
        }

        assert_eq!(ids, vec![1, 2, 3, 4, 5, 6]);
        assert_eq!(state.visible().len(), MAX_VISIBLE_TOASTS);
        let visible_ids: Vec<u64> = state.visible().iter().map(|toast| toast.id).collect();
        assert_eq!(visible_ids, vec![3, 4, 5, 6]);
        assert_eq!(state.visible()[0].message, "Event 3");
        assert_eq!(state.visible()[3].message, "Event 6");
    }

    /// Risk: expired notifications remain stuck on screen or live notifications disappear early.
    #[test]
    fn prune_expired_removes_only_toasts_at_or_past_expiry() {
        let mut state = NotificationState::default();
        state.push(ToastLevel::Info, "Expired earlier", 100, 5);
        state.push(ToastLevel::Warning, "Expires now", 100, 10);
        state.push(ToastLevel::Error, "Negative ttl", 110, -5);
        state.push(ToastLevel::Success, "Still live", 105, 10);

        assert_eq!(state.prune_expired(104), 0);
        assert_eq!(state.visible().len(), 4);

        assert_eq!(state.prune_expired(110), 3);
        assert_eq!(state.prune_expired(110), 0);
        let remaining: Vec<&str> = state
            .visible()
            .iter()
            .map(|toast| toast.message.as_str())
            .collect();
        assert_eq!(remaining, vec!["Still live"]);
    }

    /// Risk: blank messages consume visible toast slots, allocate IDs, or evict valid alerts.
    #[test]
    fn push_rejects_blank_messages_without_consuming_capacity_or_ids() {
        let mut state = NotificationState::default();
        assert_eq!(state.push(ToastLevel::Info, "", 100, 10), None);
        assert_eq!(state.push(ToastLevel::Error, "  \t\n ", 100, 10), None);
        assert!(state.visible().is_empty());

        for idx in 1..=MAX_VISIBLE_TOASTS {
            let id = state.push(ToastLevel::Info, format!("  Alert {idx}  "), 100, 30);
            assert_eq!(id, Some(idx as u64));
        }
        assert_eq!(state.visible()[0].message, "Alert 1");

        assert_eq!(state.push(ToastLevel::Warning, "   ", 101, 30), None);
        assert_eq!(state.visible().len(), MAX_VISIBLE_TOASTS);
        assert_eq!(state.visible()[0].id, 1);
    }

    /// Risk: dismiss or clear actions fail to remove the target toast or report spurious state changes.
    #[test]
    fn dismiss_and_clear_via_apply_event_report_actual_changes() {
        let mut state = NotificationState::default();
        let first = state.push(ToastLevel::Success, "Saved", 100, 15).unwrap();
        let second = state
            .push(ToastLevel::Error, "Sync failed", 101, 15)
            .unwrap();

        assert!(!state.apply_event(NotificationUiEvent::DismissToast(999)));
        assert!(state.apply_event(NotificationUiEvent::DismissToast(first)));
        assert!(!state.apply_event(NotificationUiEvent::DismissToast(first)));

        let remaining: Vec<u64> = state.visible().iter().map(|toast| toast.id).collect();
        assert_eq!(remaining, vec![second]);

        assert!(state.apply_event(NotificationUiEvent::ClearAll));
        assert!(state.visible().is_empty());
        assert!(!state.apply_event(NotificationUiEvent::ClearAll));
    }
}
