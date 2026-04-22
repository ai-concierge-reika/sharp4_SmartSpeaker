use std::time::{Duration, Instant};

/// A single timer with label and expiration tracking
pub struct Timer {
    #[allow(dead_code)]
    pub id: u64,
    pub label: String,
    pub duration: Duration,
    pub started_at: Instant,
}

impl Timer {
    /// Remaining time until expiration
    pub fn remaining(&self) -> Duration {
        let elapsed = self.started_at.elapsed();
        self.duration.saturating_sub(elapsed)
    }

    /// Whether this timer has expired
    pub fn is_expired(&self) -> bool {
        self.started_at.elapsed() >= self.duration
    }
}

/// Manages multiple named timers
pub struct TimerManager {
    timers: Vec<Timer>,
    next_id: u64,
}

impl TimerManager {
    pub fn new() -> Self {
        Self {
            timers: Vec::new(),
            next_id: 1,
        }
    }

    /// Add a new timer. Returns the timer ID.
    pub fn set_timer(&mut self, label: String, duration: Duration) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.timers.push(Timer {
            id,
            label,
            duration,
            started_at: Instant::now(),
        });
        id
    }

    /// Check for expired timers. Returns and removes them.
    pub fn check_expired(&mut self) -> Vec<Timer> {
        let mut expired = Vec::new();
        let mut i = 0;
        while i < self.timers.len() {
            if self.timers[i].is_expired() {
                expired.push(self.timers.remove(i));
            } else {
                i += 1;
            }
        }
        expired
    }

    /// List all active (non-expired) timers
    pub fn list_active(&self) -> &[Timer] {
        &self.timers
    }

    /// Cancel a timer by label (first match). Returns true if found and removed.
    pub fn cancel_by_label(&mut self, label: &str) -> bool {
        if let Some(pos) = self.timers.iter().position(|t| t.label == label) {
            self.timers.remove(pos);
            true
        } else {
            false
        }
    }
}

/// Format a Duration into a human-readable Japanese string
pub fn format_duration_ja(d: Duration) -> String {
    let total_secs = d.as_secs();
    let minutes = total_secs / 60;
    let seconds = total_secs % 60;
    if minutes > 0 && seconds > 0 {
        format!("{}分{}秒", minutes, seconds)
    } else if minutes > 0 {
        format!("{}分", minutes)
    } else {
        format!("{}秒", seconds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_set_and_list() {
        let mut mgr = TimerManager::new();
        let id = mgr.set_timer("パスタ".to_string(), Duration::from_secs(180));
        assert_eq!(id, 1);
        assert_eq!(mgr.list_active().len(), 1);
        assert_eq!(mgr.list_active()[0].label, "パスタ");
    }

    #[test]
    fn test_cancel_by_label() {
        let mut mgr = TimerManager::new();
        mgr.set_timer("卵".to_string(), Duration::from_secs(300));
        mgr.set_timer("パスタ".to_string(), Duration::from_secs(180));
        assert!(mgr.cancel_by_label("卵"));
        assert_eq!(mgr.list_active().len(), 1);
        assert_eq!(mgr.list_active()[0].label, "パスタ");
    }

    #[test]
    fn test_cancel_nonexistent() {
        let mut mgr = TimerManager::new();
        assert!(!mgr.cancel_by_label("存在しない"));
    }

    #[test]
    fn test_check_expired() {
        let mut mgr = TimerManager::new();
        // Set a timer that expires immediately
        mgr.set_timer("即座".to_string(), Duration::from_secs(0));
        let expired = mgr.check_expired();
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].label, "即座");
        assert!(mgr.list_active().is_empty());
    }

    #[test]
    fn test_format_duration_ja() {
        assert_eq!(format_duration_ja(Duration::from_secs(180)), "3分");
        assert_eq!(format_duration_ja(Duration::from_secs(90)), "1分30秒");
        assert_eq!(format_duration_ja(Duration::from_secs(45)), "45秒");
    }

    #[test]
    fn test_multiple_ids() {
        let mut mgr = TimerManager::new();
        let id1 = mgr.set_timer("A".to_string(), Duration::from_secs(60));
        let id2 = mgr.set_timer("B".to_string(), Duration::from_secs(120));
        assert_eq!(id1, 1);
        assert_eq!(id2, 2);
    }
}
