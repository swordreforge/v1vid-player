//! What the settings page's 「关于」 section reports about this binary.
//!
//! The values are stamped by `build.rs`, which reruns on every build, so the
//! timestamp is when this binary was made rather than when its sources last
//! changed. The commit is the checkout it came from.

use std::sync::OnceLock;

use iced::widget::image::Handle as ImageHandle;

/// Workspace version, i.e. `[workspace.package]` in the root `Cargo.toml`.
pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Short commit of the checkout, `unknown` when the build had no `.git` (a
/// release tarball), with `-dirty` appended when the tree was modified.
pub(crate) const COMMIT: &str = env!("V1VID_GIT_COMMIT");

/// Unix seconds of the build, as a decimal string; `build.rs` owns the value.
const EPOCH: &str = env!("V1VID_BUILD_EPOCH");

/// The 「关于」 page and the tray's tooltip are the only readers, but the
/// section is laid out every frame; `Handle::from_bytes` mints a fresh id per
/// call, which would re-upload the icon on each one.
static ICON: OnceLock<Option<ImageHandle>> = OnceLock::new();

/// The application icon, embedded so it shows even when no icon theme has a
/// `v1vid` entry (the normal state under `cargo run`).
pub(crate) fn icon() -> Option<ImageHandle> {
    ICON.get_or_init(|| {
        Some(ImageHandle::from_bytes(
            include_bytes!("../../../assets/icon/v1vid-128.png").as_slice(),
        ))
    })
    .clone()
}

/// `eb80e26 · 2026-12-14 15:03 UTC`, or just the moment when the build had no
/// checkout to name.
pub(crate) fn build_line() -> String {
    let moment = built();

    if COMMIT == "unknown" {
        moment
    } else {
        format!("{COMMIT} · {moment}")
    }
}

/// The moment this binary was built, in UTC.
///
/// UTC because the local zone needs tzdata, and the build machine's zone is
/// not necessarily the reading machine's; the suffix says which it is. A
/// packaged build usually pins the value with `SOURCE_DATE_EPOCH`.
fn built() -> String {
    match EPOCH.parse::<i64>() {
        Ok(epoch) => format_moment(epoch),
        Err(_) => "未知".to_string(),
    }
}

fn format_moment(epoch: i64) -> String {
    let days = epoch.div_euclid(86_400);
    let rest = epoch.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);

    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rest / 3_600,
        (rest % 3_600) / 60
    )
}

/// Year, month and day of a day count since 1970-01-01, by Howard Hinnant's
/// `civil_from_days`: the inverse of `days_from_civil`, which has no table and
/// no dependency. A 40-line date library would be a dependency for one label.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;

    let day = (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u32;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    } as u32;

    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_epoch_formats_as_a_utc_moment() {
        assert_eq!(format_moment(0), "1970-01-01 00:00 UTC");
    }

    #[test]
    fn a_known_moment_keeps_its_calendar_date() {
        // 2023-11-14T22:13:20Z, the timestamp used by the `time` crates' docs.
        assert_eq!(format_moment(1_700_000_000), "2023-11-14 22:13 UTC");
    }

    #[test]
    fn leap_days_do_not_shift_the_month() {
        // 2024-02-29T12:00:00Z, the day a table-less implementation gets wrong.
        assert_eq!(format_moment(1_709_208_000), "2024-02-29 12:00 UTC");
    }

    #[test]
    fn the_stamped_build_is_a_plausible_moment() {
        let line = build_line();

        assert!(line.ends_with(" UTC"), "{line}");
        // The workspace is younger than 2024; a year before that means the
        // stamp arrived broken rather than the clock being wrong.
        let year: i32 = line
            .rsplit(" · ")
            .next()
            .and_then(|moment| moment.get(..4))
            .and_then(|year| year.parse().ok())
            .unwrap_or_else(|| panic!("no year in {line}"));
        assert!(year >= 2024, "{line}");
    }

    #[test]
    fn the_commit_is_a_hash_or_unknown() {
        assert!(
            COMMIT == "unknown"
                || COMMIT
                    .trim_end_matches("-dirty")
                    .chars()
                    .all(|c| c.is_ascii_hexdigit()),
            "{COMMIT}"
        );
    }

    #[test]
    fn the_embedded_icon_is_a_png() {
        let handle = icon().expect("the committed png must decode");
        assert!(
            matches!(handle, ImageHandle::Bytes(..)),
            "the icon is embedded as encoded bytes"
        );
    }
}
