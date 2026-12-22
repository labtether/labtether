//! Short messages in the corner of the window.

pub const MAX_VISIBLE_TOASTS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

impl ToastLevel {
    /// Warnings and errors stay until a person closes them.
    pub const fn stays(self) -> bool {
        matches!(self, Self::Warning | Self::Error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastItem {
    pub id: u64,
    pub level: ToastLevel,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotificationState {
    next_id: u64,
    toasts: Vec<ToastItem>,
}

impl NotificationState {
    /// Adds a message. When the stack is full, the oldest one that would leave by itself goes
    /// first, so an error is not pushed out by news.
    pub fn push(&mut self, level: ToastLevel, message: impl Into<String>) -> Option<u64> {
        let message = message.into().trim().to_owned();
        if message.is_empty() {
            return None;
        }
        if self.toasts.len() >= MAX_VISIBLE_TOASTS {
            let oldest = self.toasts.iter().position(|toast| !toast.level.stays());
            self.toasts.remove(oldest.unwrap_or(0));
        }
        self.next_id += 1;
        self.toasts.push(ToastItem {
            id: self.next_id,
            level,
            message,
        });
        Some(self.next_id)
    }

    pub fn dismiss(&mut self, id: u64) -> bool {
        let before = self.toasts.len();
        self.toasts.retain(|toast| toast.id != id);
        self.toasts.len() != before
    }

    pub fn visible(&self) -> &[ToastItem] {
        &self.toasts
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_VISIBLE_TOASTS, NotificationState, ToastLevel};

    /// Risk: a run of news pushes an error out of sight before a person has read it, or the
    /// stack grows until it covers the page.
    #[test]
    fn a_full_stack_drops_news_before_errors() {
        let mut state = NotificationState::default();
        assert_eq!(state.push(ToastLevel::Info, "  "), None);
        let failed = state.push(ToastLevel::Error, "Could not acknowledge pbs01.");
        for index in 0..6 {
            state.push(ToastLevel::Success, format!("News {index}"));
        }
        assert_eq!(state.visible().len(), MAX_VISIBLE_TOASTS);
        assert_eq!(Some(state.visible()[0].id), failed);
        assert_eq!(state.visible()[3].message, "News 5");
        assert!(state.dismiss(failed.unwrap()) && !state.dismiss(failed.unwrap()));
    }
}
