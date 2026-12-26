//! Top-bar header, mini-search overlay and their small helpers.

use std::borrow::Cow;

use iced::widget::{button, column, container, row, text, text_input};
use iced::{Alignment, Background, Border, Color, Element, Length};

use v1vid_core::model::NoticeLevel;

use crate::app::view::shell::chrome::search_panel_style;
use crate::app::{App, Message, View, WindowMode};
use crate::library::WallFacet;
use crate::typography::{self, TextScale};

pub(super) fn header<'a>(state: &'a App, accent: Color, muted: Color) -> Element<'a, Message> {
    let search_label = if state.search_open {
        "关闭搜索"
    } else {
        "搜索"
    };

    let search_button = button(
        text(search_label)
            .font(typography::ui_font())
            .size(state.px(typography::SUBTITLE)),
    )
    .on_press(Message::ToggleSearch)
    .padding(8)
    .style(crate::glass::glass(accent, muted, 6.0));

    // The daemon makes a repeat scan a no-op, but disabling the button while
    // one runs says so instead of leaving a click with no visible effect.
    let scan_label = if state.scan_running {
        "扫描中…"
    } else {
        "刷新曲库"
    };
    let scan_button = button(
        text(scan_label)
            .font(typography::ui_font())
            .size(state.px(typography::SUBTITLE)),
    )
    .padding(8)
    .style(crate::glass::glass(accent, muted, 6.0));
    let scan_button = if state.scan_running {
        scan_button
    } else {
        scan_button.on_press(Message::Scan)
    };

    let wordmark = button(
        text("v1vid")
            .font(typography::ui_font())
            .size(state.px(typography::DISPLAY))
            .color(accent),
    )
    .on_press(Message::SelectView(View::Library))
    .padding([0, 0])
    .style(nav_style(accent, accent, accent, true));

    let mut tabs = row![
        tab(
            "播放",
            View::Player,
            state.view,
            accent,
            muted,
            state.text_color(),
            state.text_scale,
        ),
        tab(
            "曲库",
            View::Library,
            state.view,
            accent,
            muted,
            state.text_color(),
            state.text_scale,
        ),
        tab(
            "演出",
            View::Stage,
            state.view,
            accent,
            muted,
            state.text_color(),
            state.text_scale,
        ),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    // The tools tab is always reachable. On narrow windows or large text we
    // first drop the low-frequency EQ and About tabs instead of hiding tools:
    // About stays reachable from the settings page, and EQ from its entry.
    let scale = state.text_scale.factor();
    if state.window_width >= 980.0 * scale {
        tabs = tabs.push(tab(
            "均衡",
            View::Eq,
            state.view,
            accent,
            muted,
            state.text_color(),
            state.text_scale,
        ));
    }

    tabs = tabs.push(tab(
        "设备",
        View::Device,
        state.view,
        accent,
        muted,
        state.text_color(),
        state.text_scale,
    ));
    tabs = tabs.push(tab(
        "工具",
        View::Tools,
        state.view,
        accent,
        muted,
        state.text_color(),
        state.text_scale,
    ));

    if state.window_mode == WindowMode::Wallpaper {
        tabs = tabs.push(tab(
            "壁纸",
            View::Wallpaper,
            state.view,
            accent,
            muted,
            state.text_color(),
            state.text_scale,
        ));
    }

    tabs = tabs.push(tab(
        "设置",
        View::Settings,
        state.view,
        accent,
        muted,
        state.text_color(),
        state.text_scale,
    ));
    if state.window_width >= 1040.0 * scale {
        tabs = tabs.push(tab(
            "关于",
            View::About,
            state.view,
            accent,
            muted,
            state.text_color(),
            state.text_scale,
        ));
    }

    let mut actions = row![].spacing(8).align_y(Alignment::Center);

    // Only on the wall: an open album is one group already, and switching
    // modes would close it. This is the compact form of the side rail the wall
    // may grow later.
    if state.view == View::Library && state.wall_album.is_none() {
        let facet_label = match state.wall_facet {
            WallFacet::Album => "分组: 专辑",
            WallFacet::Artist => "分组: 艺术家",
        };
        actions = actions.push(
            button(
                text(facet_label)
                    .font(typography::ui_font())
                    .size(state.px(typography::SUBTITLE)),
            )
            .on_press(Message::CycleWallFacet)
            .padding(8)
            .style(crate::glass::glass(accent, muted, 6.0)),
        );
        let filter_label = format!("筛选: {}", state.vocal_filter.label());
        actions = actions.push(
            button(
                text(filter_label)
                    .font(typography::ui_font())
                    .size(state.px(typography::SUBTITLE)),
            )
            .on_press(Message::CycleVocalFilter)
            .padding(8)
            .style(crate::glass::glass(accent, muted, 6.0)),
        );
        if state.playing_album().is_some() {
            actions = actions.push(
                button(
                    text("定位播放")
                        .font(typography::ui_font())
                        .size(state.px(typography::SUBTITLE)),
                )
                .on_press(Message::LocatePlayingAlbum)
                .padding(8)
                .style(crate::glass::glass(accent, muted, 6.0)),
            );
        }
    }

    actions = actions.push(scan_button).push(search_button);

    // Navigation reads as text with an underline, so the bar has one kind of
    // chip (the actions) and one kind of link, instead of nine equal boxes.
    // The spacer keeps the actions and the counts pinned to the right edge
    // instead of trailing the last tab.
    let header = row![
        row![wordmark, tabs].spacing(18).align_y(Alignment::Center),
        iced::widget::space::horizontal(),
        actions,
        status_tail(state, muted),
    ]
    .spacing(14)
    .align_y(Alignment::Center);
    header.into()
}

pub(super) fn search_overlay<'a>(
    state: &'a App,
    accent: Color,
    muted: Color,
) -> Element<'a, Message> {
    let search: Element<'_, Message> = if state.search_open {
        let summary = state.search_summary.as_str();

        let panel = container(
            column![
                text_input("搜索标题 / 艺术家 / 专辑", &state.query)
                    .font(typography::ui_font())
                    .on_input(Message::SearchChanged)
                    .on_submit(Message::Search)
                    .padding(12),
                row![
                    text(summary)
                        .font(typography::ui_font())
                        .size(state.px(typography::LABEL))
                        .color(muted),
                    button(
                        text("在曲库中查看")
                            .font(typography::ui_font())
                            .size(state.px(typography::TITLE))
                    )
                    .on_press(Message::Search)
                    .style(crate::glass::glass_selected(accent, muted, 6.0, true)),
                    button(
                        text("清除")
                            .font(typography::ui_font())
                            .size(state.px(typography::TITLE))
                    )
                    .on_press(Message::ClearSearch)
                    .style(crate::glass::glass(accent, muted, 6.0)),
                    button(
                        text("关闭")
                            .font(typography::ui_font())
                            .size(state.px(typography::TITLE))
                    )
                    .on_press(Message::CloseSearch)
                    .style(crate::glass::glass(accent, muted, 6.0)),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ]
            .spacing(10)
            .padding(14),
        )
        .width(Length::Fixed(460.0))
        .style(search_panel_style(state, accent));

        // While the library is shown behind the panel the scrim has to stay
        // faint, otherwise it hides the very results the jump is about. In
        // wallpaper mode it is fainter still: the wallpaper is the point of that
        // mode, and a dark scrim would black it out.
        let scrim = if state.window_mode == WindowMode::Wallpaper {
            0.10
        } else if state.view == View::Library {
            0.12
        } else {
            0.55
        };

        // Docked under the header instead of dead center, so the middle of the
        // wall stays readable.
        iced::widget::stack([
            container("")
                .width(Length::Fill)
                .height(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, scrim))),
                    ..container::Style::default()
                })
                .into(),
            container(panel)
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .align_y(Alignment::Start)
                .padding([84.0 + state.safe_top_inset(), 0.0])
                .into(),
        ])
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        iced::widget::space::vertical().height(0).into()
    };
    search
}

fn tab<'a>(
    label: &'a str,
    target: View,
    current: View,
    accent: Color,
    muted: Color,
    text_color: Color,
    scale: TextScale,
) -> Element<'a, Message> {
    let selected = target == current;
    let size = typography::scaled(typography::CALLOUT, scale);

    // The indicator is a 2 px rule under the label, inside the same fixed
    // column, so it is part of the tab's own layout instead of a border on the
    // whole row: `Border` is uniform in iced, and a background would bring the
    // chip back. The transparent rule on unselected tabs keeps the baseline
    // identical when the page changes.
    let underline = container("")
        .width(Length::Fill)
        .height(Length::Fixed(2.0))
        .style(move |_| container::Style {
            background: selected.then_some(Background::Color(accent)),
            border: Border {
                radius: 1.0.into(),
                ..Border::default()
            },
            ..container::Style::default()
        });

    let content = column![
        text(label)
            .font(typography::ui_font())
            .size(size)
            .wrapping(iced::widget::text::Wrapping::None),
        underline,
    ]
    .spacing(4)
    .width(Length::Fixed(40.0))
    .align_x(Alignment::Center);

    button(content)
        .on_press(Message::SelectView(target))
        .padding([4.0, 6.0])
        .style(nav_style(accent, muted, text_color, selected))
        .into()
}

/// Navigation link: transparent at rest, accented while selected.
///
/// The bar used to give every tab a glass chip, which made the selected page
/// compete with every hovered control. Here the only fill in the bar belongs
/// to the actions; the current page is marked by its accent text and underline.
fn nav_style(
    accent: Color,
    muted: Color,
    text_color: Color,
    selected: bool,
) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| button::Style {
        background: None,
        text_color: if selected {
            accent
        } else {
            match status {
                button::Status::Hovered | button::Status::Pressed => text_color,
                button::Status::Disabled => Color { a: 0.5, ..muted },
                button::Status::Active => muted,
            }
        },
        ..button::Style::default()
    }
}

/// Right end of the bar: an alert while one exists, otherwise the library
/// counts.
///
/// Routine confirmations ("输出质量：…", "扫描完成") are deliberately absent;
/// they repeat what the control already shows and would push the counts out of
/// the bar. Warnings and errors take the tail over, because a disconnected
/// sink matters more than the number of tracks.
fn status_tail<'a>(state: &'a App, muted: Color) -> Element<'a, Message> {
    let (label, color): (Cow<'a, str>, Color) = if state.status_level != NoticeLevel::Info {
        (
            shorten(&state.status, 200.0, state.px(typography::LABEL)),
            notice_color(state.status_level, muted),
        )
    } else if let Some(notice) = state.player.output_notice.as_deref() {
        (
            shorten(notice, 200.0, state.px(typography::LABEL)),
            notice_color(state.player.notice_level, muted),
        )
    } else {
        (Cow::Borrowed(state.library_summary.as_str()), muted)
    };

    text(label)
        .font(typography::ui_font())
        .size(state.px(typography::LABEL))
        .color(color)
        .into()
}

/// Label of the volume control. Hardware mode names the sink, because the
/// slider then writes that device's mixer; without the name a leftover mixer
/// from the previous output looks like a dead control.
fn notice_color(level: NoticeLevel, muted: Color) -> Color {
    match level {
        NoticeLevel::Error => Color::from_rgb(0.95, 0.55, 0.45),
        NoticeLevel::Warn => Color::from_rgb(0.96, 0.78, 0.35),
        NoticeLevel::Info => muted,
    }
}

/// Trims a status line to roughly `max_width` pixels.
///
/// The tail shares the bar with the tabs, so a long error has to stop before
/// it reaches the window edge; there is no ellipsis support in the widget, so
/// the cut is made here with a rough CJK/Latin advance estimate.
pub(super) fn shorten<'a>(text: &'a str, max_width: f32, size: f32) -> Cow<'a, str> {
    let advance = |ch: char| if ch.is_ascii() { size * 0.55 } else { size };
    let mut total = 0.0;
    for ch in text.chars() {
        total += advance(ch);
        if total > max_width {
            let mut width = 0.0;
            let mut short = String::new();
            for ch in text.chars() {
                let step = advance(ch);
                if width + step + size > max_width {
                    break;
                }
                short.push(ch);
                width += step;
            }
            short.push('…');
            return Cow::Owned(short);
        }
    }
    Cow::Borrowed(text)
}
