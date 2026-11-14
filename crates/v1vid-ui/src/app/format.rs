//! Formatting helpers shared by the window shell and album page.

pub(crate) fn format_ms(ms: u64) -> String {
    let total = ms / 1000;
    format!("{:02}:{:02}", total / 60, total % 60)
}
