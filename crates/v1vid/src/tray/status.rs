//! Pure text mapping for the Windows tray.
//!
//! Kept out of `windows.rs` so the formatting is tested on any host. `szTip`
//! is limited to 128 UTF-16 code units including the NUL, so a long title has
//! to be truncated at a char boundary — slicing the UTF-16 buffer could split
//! a surrogate pair and corrupt the tooltip.

/// Longest tooltip payload in UTF-16 code units, leaving one for the NUL.
const TIP_LIMIT: usize = 127;

/// The tray tooltip: `v1vid · [state ·] title[ — artist]`.
pub fn tooltip(status: &str, title: Option<&str>, artist: Option<&str>) -> String {
    let Some(title) = title.map(str::trim).filter(|title| !title.is_empty()) else {
        return "v1vid".to_string();
    };
    let artist = artist.map(str::trim).filter(|artist| !artist.is_empty());
    let state = match status {
        "playing" => None,
        "paused" => Some("已暂停"),
        _ => Some("已停止"),
    };

    let mut text = String::from("v1vid");
    if let Some(state) = state {
        text.push_str(" · ");
        text.push_str(state);
    }
    text.push_str(" · ");
    text.push_str(title);
    if let Some(artist) = artist {
        text.push_str(" — ");
        text.push_str(artist);
    }
    truncate(&mut text);
    text
}

/// The play/pause item label for the current status.
pub fn action_label(status: &str) -> &'static str {
    if status == "playing" {
        "暂停"
    } else {
        "播放"
    }
}

/// The `player.*` method a tray play/pause click should dispatch.
///
/// `None` when there is no track: `Player::resume` sends `Play` into an empty
/// queue and nothing happens, so the icon would otherwise offer a button that
/// cannot change anything.
pub fn play_pause_method(status: &str, has_track: bool) -> Option<&'static str> {
    if !has_track {
        None
    } else if status == "playing" {
        Some("player.pause")
    } else {
        Some("player.resume")
    }
}

fn truncate(text: &mut String) {
    if text.encode_utf16().count() <= TIP_LIMIT {
        return;
    }

    let budget = TIP_LIMIT - 1;
    let mut used = 0;
    let mut end = 0;
    for (index, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if used + width > budget {
            break;
        }
        used += width;
        end = index + ch.len_utf8();
    }
    text.truncate(end);
    text.push('…');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_without_a_track_is_just_the_name() {
        assert_eq!(tooltip("stopped", None, None), "v1vid");
        assert_eq!(tooltip("playing", Some(""), Some("artist")), "v1vid");
        assert_eq!(tooltip("playing", Some("   "), None), "v1vid");
    }

    #[test]
    fn the_state_word_precedes_the_track() {
        assert_eq!(tooltip("playing", Some("A"), Some("B")), "v1vid · A — B");
        assert_eq!(tooltip("playing", Some("A"), None), "v1vid · A");
        assert_eq!(tooltip("paused", Some("A"), None), "v1vid · 已暂停 · A");
        assert_eq!(
            tooltip("stopped", Some("A"), Some("B")),
            "v1vid · 已停止 · A — B"
        );
    }

    #[test]
    fn the_action_label_follows_the_status() {
        assert_eq!(action_label("playing"), "暂停");
        assert_eq!(action_label("paused"), "播放");
        assert_eq!(action_label("stopped"), "播放");
    }

    #[test]
    fn play_pause_needs_a_track_and_follows_the_status() {
        assert_eq!(play_pause_method("playing", false), None);
        assert_eq!(play_pause_method("stopped", false), None);
        assert_eq!(play_pause_method("playing", true), Some("player.pause"));
        assert_eq!(play_pause_method("paused", true), Some("player.resume"));
        assert_eq!(play_pause_method("stopped", true), Some("player.resume"));
    }

    #[test]
    fn a_long_title_is_truncated_within_the_tooltip_limit() {
        let title = "长".repeat(200);
        let tip = tooltip("playing", Some(&title), Some("artist"));

        assert!(tip.encode_utf16().count() <= TIP_LIMIT);
        assert!(tip.ends_with('…'));
    }

    #[test]
    fn truncation_never_splits_a_surrogate_pair() {
        // The budget runs out right before the first two-unit emoji.
        let title = "a".repeat(117) + "🎵🎵";
        let tip = tooltip("playing", Some(&title), None);

        assert!(tip.encode_utf16().count() <= TIP_LIMIT);
        assert!(tip.ends_with('…'));
        let units = tip.encode_utf16().collect::<Vec<_>>();
        assert!(String::from_utf16(&units).is_ok());
    }
}
