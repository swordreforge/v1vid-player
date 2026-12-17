//! Formatting helpers shared by the window shell and album page.

use std::fmt::Write as _;

pub(crate) fn format_ms_into(out: &mut String, ms: u64) {
    let total = ms / 1000;
    let _ = write!(out, "{:02}:{:02}", total / 60, total % 60);
}

pub(crate) fn format_ms(ms: u64) -> String {
    let mut out = String::with_capacity(8);
    format_ms_into(&mut out, ms);
    out
}

/// Cached transport text for the toolbar: time labels and queue counters only
/// change when the player state or seek position changes, not on every redraw.
pub(crate) struct TransportLabels {
    position_ms: u64,
    duration_ms: u64,
    queue_index: usize,
    queue_len: usize,
    position: String,
    duration: String,
    queue: String,
}

impl Default for TransportLabels {
    fn default() -> Self {
        Self {
            position_ms: 0,
            duration_ms: 0,
            queue_index: 0,
            queue_len: 0,
            position: format_ms(0),
            duration: format_ms(0),
            queue: "0/0".to_string(),
        }
    }
}

impl TransportLabels {
    pub(crate) fn update(
        &mut self,
        position_ms: u64,
        duration_ms: u64,
        queue_index: usize,
        queue_len: usize,
    ) {
        if self.position_ms != position_ms {
            self.position_ms = position_ms;
            self.position.clear();
            format_ms_into(&mut self.position, position_ms);
        }
        if self.duration_ms != duration_ms {
            self.duration_ms = duration_ms;
            self.duration.clear();
            format_ms_into(&mut self.duration, duration_ms);
        }
        if self.queue_index != queue_index || self.queue_len != queue_len {
            self.queue_index = queue_index;
            self.queue_len = queue_len;
            self.queue.clear();
            if queue_len == 0 {
                self.queue.push_str("0/0");
            } else {
                let _ = write!(self.queue, "{}/{}", queue_index + 1, queue_len);
            }
        }
    }

    pub(crate) fn position(&self) -> &str {
        &self.position
    }

    pub(crate) fn duration(&self) -> &str {
        &self.duration
    }

    pub(crate) fn queue(&self) -> &str {
        &self.queue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_labels_update_only_to_the_new_values() {
        let mut labels = TransportLabels::default();
        assert_eq!(labels.position(), "00:00");
        assert_eq!(labels.queue(), "0/0");

        labels.update(61_000, 125_000, 2, 10);
        assert_eq!(labels.position(), "01:01");
        assert_eq!(labels.duration(), "02:05");
        assert_eq!(labels.queue(), "3/10");

        labels.update(61_000, 125_000, 2, 0);
        assert_eq!(labels.queue(), "0/0");
    }
}
