//! Top-level page assembly, floating bars and the mini-search overlay.

use iced::widget::image::Handle as ImageHandle;
use iced::widget::{button, column, container, row, slider, stack, text, text_input};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use v1vid_core::model::{
    CrossfeedMode, DsdMode, LoopMode, NoticeLevel, PlaybackStatus, ReplayGainMode,
};

use crate::app::view::drawer::{add_picker, with_drawer};
use crate::app::{App, BarSide, Message, View, WindowMode, format_ms};
use crate::typography::{self, TextScale};

/// Top inset on the form pages so their first row clears the floating top bar.
const FORM_TOP_INSET: f32 = 68.0;

pub(crate) fn view(state: &App) -> Element<'_, Message> {
    let accent = state.accent();
    let muted = state.muted();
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

    // Seven tabs plus the actions fit the 1100 px default. A fifth page tab
    // would push the counts out, so narrow windows reach the EQ page through
    // the settings entry instead.
    if state.window_width >= 980.0 {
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
    tabs = tabs.push(tab(
        "关于",
        View::About,
        state.view,
        accent,
        muted,
        state.text_color(),
        state.text_scale,
    ));

    let mut actions = row![].spacing(8).align_y(Alignment::Center);

    // Only on the wall: an open album is one group already, and switching
    // modes would close it. This is the compact form of the side rail the wall
    // may grow later.
    if state.view == View::Library && state.wall_album.is_none() {
        actions = actions.push(
            button(
                text(format!("分组: {}", state.wall_facet.label()))
                    .font(typography::ui_font())
                    .size(state.px(typography::SUBTITLE)),
            )
            .on_press(Message::CycleWallFacet)
            .padding(8)
            .style(crate::glass::glass(accent, muted, 6.0)),
        );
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

    if state.view == View::Wallpaper {
        // Only the toolbar survives: nothing else is drawn, so the layer stays
        // transparent and the wallpaper below shows through.
        let top = top_bar(state, header, accent);

        return container(top)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Start)
            .padding(Padding {
                top: state.safe_top_inset(),
                ..Padding::default()
            })
            .into();
    }

    // Mini-search: a centered overlay that filters the wall live and hands the
    // window over to the library on submit, matching how a browser search works.
    let search: Element<'_, Message> = if state.search_open {
        let query = state.query.trim().to_lowercase();
        let matches = state.visible_groups().len();

        let summary = if query.is_empty() {
            format!("{} 个专辑", matches)
        } else {
            format!("{matches} 个匹配专辑")
        };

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

    let duration = state.player.duration_ms.max(1) as f32;
    let position = state.display_position();
    let queue_text = if state.player.queue_len > 0 {
        format!(
            "{}/{}",
            state.player.queue_index + 1,
            state.player.queue_len
        )
    } else {
        "0/0".to_string()
    };

    let progress = row![
        text(format_ms(position as u64))
            .font(typography::ui_font())
            .size(state.px(typography::LABEL)),
        slider(0.0..=duration, position, Message::SeekChanged)
            .on_release(Message::SeekCommit)
            .step(0.1_f32)
            .width(Length::Fill),
        text(format_ms(state.player.duration_ms))
            .font(typography::ui_font())
            .size(state.px(typography::LABEL)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let controls = row![
        button(
            text("上一首")
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::Previous)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(if state.player.status == PlaybackStatus::Playing {
                "暂停"
            } else {
                "播放"
            })
            .font(typography::ui_font())
            .size(state.px(typography::TITLE)),
        )
        .on_press(Message::TogglePause)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text("停止")
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::Stop)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text("下一首")
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::Next)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(loop_label(state.player.loop_mode))
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::CycleLoop)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(crossfade_label(state.player.crossfade_ms))
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::CycleCrossfade)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(dsd_label(state.player.dsd_mode))
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::CycleDsd)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(eq_label(state.player.eq_enabled))
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::CycleEq)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(replaygain_label(state.player.replaygain_mode))
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::CycleReplayGain)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(crossfeed_label(state.player.crossfeed))
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::CycleCrossfeed)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(queue_text)
                .font(typography::ui_font())
                .size(state.px(typography::BODY))
        )
        .on_press(Message::ToggleDrawer)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        text(volume_label(state))
            .font(typography::ui_font())
            .size(state.px(typography::BODY)),
        slider(0.0..=1.0, state.player.volume, Message::Volume)
            .on_release(Message::VolumeCommit)
            .step(0.01_f32)
            .width(160),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    if state.view == View::Library && state.wall_album.is_some() {
        // An album page is ordinary content: it keeps the usual padding so the
        // back button and the track list never sit against the window edge or
        // underneath the floating chrome.
        let mut content = column![header, state.library_page()];
        content = content.push(progress).push(controls);

        // The search panel is a layer, not part of the page, so it has to be
        // stacked here too: otherwise the header's button flips `search_open`
        // and changes its own label while nothing is drawn. Searching from an
        // album jumps back to the wall with the filter applied (`Message::Search`),
        // same as from the other pages.
        let mut layers: Vec<Element<'_, Message>> = Vec::new();
        if let Some(watermark) = state.watermark_layer() {
            layers.push(watermark);
        }
        layers.push(
            container(content.spacing(12).padding(Padding {
                top: 16.0 + state.safe_top_inset(),
                right: 16.0,
                bottom: 16.0,
                left: 16.0,
            }))
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        );
        layers.push(search);

        let page = stack(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
        return with_drawer(state, page);
    }

    if state.view == View::Library {
        // The wall fills the window and the chrome floats above it, revealed
        // only while the pointer rests on the top or bottom edge.
        let footer = column![progress, controls].spacing(8).padding(16);

        let top = top_bar(state, header, accent);

        let bottom = floating_bar(
            footer,
            state.bar_hover == Some(BarSide::Bottom),
            BarSide::Bottom,
            false,
            Color::from_rgba(0.0, 0.0, 0.0, 0.42),
            None,
            accent,
            state.bar_hint,
        );

        // `stack` centers its children, so each bar sits in a full-height
        // column that pins it to its own edge while leaving the middle free.
        let top_slot = container(top)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Start)
            .padding(Padding {
                top: state.safe_top_inset(),
                ..Padding::default()
            });
        let bottom_slot = container(bottom)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::End);

        let page = stack([
            container(state.library_page())
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
            top_slot.into(),
            bottom_slot.into(),
            search,
        ])
        .width(Length::Fill)
        .height(Length::Fill)
        .into();
        return with_drawer(state, page);
    }

    if state.view == View::Stage {
        // A full-bleed performance page: the stage canvas over the same frost
        // the player uses, with only the bars floating on top.
        let top = top_bar(state, header, accent);
        let transport = row![
            button(
                text(if state.player.status == PlaybackStatus::Playing {
                    "暂停"
                } else {
                    "播放"
                })
                .font(typography::ui_font())
                .size(state.px(typography::TITLE)),
            )
            .on_press(Message::TogglePause)
            .style(crate::glass::glass(accent, state.text_color(), 6.0)),
            button(
                text("下一首")
                    .font(typography::ui_font())
                    .size(state.px(typography::TITLE))
            )
            .on_press(Message::Next)
            .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let bottom = floating_bar(
            container(column![progress, transport].spacing(8).padding(16)),
            state.bar_hover == Some(BarSide::Bottom),
            BarSide::Bottom,
            false,
            Color::from_rgba(0.0, 0.0, 0.0, 0.42),
            None,
            accent,
            state.bar_hint,
        );

        let top_slot = container(top)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Start)
            .padding(Padding {
                top: state.safe_top_inset(),
                ..Padding::default()
            });
        let bottom_slot = container(bottom)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::End);

        let page = stack([
            state.stage_page(),
            top_slot.into(),
            bottom_slot.into(),
            search,
        ])
        .width(Length::Fill)
        .height(Length::Fill)
        .into();

        return with_drawer(state, page);
    }

    if state.view == View::Player {
        // The lyric panel fills the window; the chrome floats over it exactly
        // like the wall's, so both tabs read the same way.
        let footer = column![progress, controls].spacing(8).padding(16);

        let top = top_bar(state, header, accent);
        let bottom = floating_bar(
            footer,
            state.bar_hover == Some(BarSide::Bottom),
            BarSide::Bottom,
            false,
            Color::from_rgba(0.0, 0.0, 0.0, 0.42),
            None,
            accent,
            state.bar_hint,
        );

        let top_slot = container(top)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Start)
            .padding(Padding {
                top: state.safe_top_inset(),
                ..Padding::default()
            });
        let bottom_slot = container(bottom)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::End);

        let picker: Element<'_, Message> = if state.add_picker_open {
            add_picker(state, state.accent(), state.muted())
        } else {
            iced::widget::space::horizontal()
                .width(Length::Fixed(0.0))
                .into()
        };

        let mut layers: Vec<Element<'_, Message>> = Vec::new();

        if let Some(frost) = state.frost_layer() {
            layers.push(frost);
        }
        if let Some(watermark) = state.watermark_layer() {
            layers.push(watermark);
        }
        layers.push(
            container(state.now_playing())
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
        );

        layers.push(top_slot.into());
        layers.push(bottom_slot.into());
        layers.push(search);
        layers.push(picker);

        let page = stack(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
        return with_drawer(state, page);
    }

    if matches!(
        state.view,
        View::Device | View::Settings | View::Eq | View::About
    ) {
        // These pages are forms rather than full-bleed artwork, so only the top
        // bar floats. The body keeps a top inset equal to the expanded bar,
        // otherwise the labels would slide underneath it on hover.
        let body = match state.view {
            View::Device => state.device_page(),
            View::Eq => state.eq_page(),
            View::Settings => state.settings_page(),
            View::About => state.about_page(),
            _ => unreachable!(),
        };

        let top = top_bar(state, header, accent);

        let top_slot = container(top)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Start)
            .padding(Padding {
                top: state.safe_top_inset(),
                ..Padding::default()
            });

        let mut layers: Vec<Element<'_, Message>> = Vec::new();
        if let Some(frost) = state.frost_layer() {
            layers.push(frost);
        }
        if let Some(watermark) = state.watermark_layer() {
            layers.push(watermark);
        }
        layers.push(
            container(body)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(Padding {
                    top: FORM_TOP_INSET + state.safe_top_inset(),
                    right: 16.0,
                    bottom: 0.0,
                    left: 16.0,
                })
                .into(),
        );
        layers.push(top_slot.into());
        layers.push(search);

        let page = stack(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();

        return with_drawer(state, page);
    }

    unreachable!("every view returns above")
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
    let (label, color) = if state.status_level != NoticeLevel::Info {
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
        (
            format!(
                "{} 首 · {} 专辑",
                state.tracks.len(),
                state.wall_groups.len()
            ),
            muted,
        )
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
fn volume_label(state: &App) -> String {
    if !state.player.dsp_bypassed() {
        return "PCM 音量".to_string();
    }

    // The controls row has no spare width at the 1100 default: adding the
    // device there pushes the slider itself off-screen. Name it only when the
    // window is wide enough to hold both.
    if state.window_width < 1200.0 {
        return "硬件音量".to_string();
    }

    match state.player.output_device.as_deref() {
        Some(device) if !device.is_empty() => format!(
            "硬件音量 · {}",
            shorten(device, 120.0, state.px(typography::LABEL))
        ),
        _ => "硬件音量".to_string(),
    }
}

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
fn shorten(text: &str, max_width: f32, size: f32) -> String {
    let advance = |ch: char| if ch.is_ascii() { size * 0.55 } else { size };
    if text.chars().map(advance).sum::<f32>() <= max_width {
        return text.to_string();
    }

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
    short
}

/// The floating top bar, shared by every page.
///
/// The top bar used to be built five times with different wrappers: the wall
/// and the form pages padded it by 16, the player and stage pages did not, and
/// the wall added a 2 px spacer. Switching pages therefore moved the wordmark
/// 16 px sideways and changed the bar's height. Keeping the wrapper here makes
/// the anchors identical: the wordmark at the left inset and the counts at the
/// right edge.
fn top_bar<'a>(
    state: &App,
    header: impl Into<Element<'a, Message>>,
    accent: Color,
) -> Element<'a, Message> {
    floating_bar(
        container(header).padding(16),
        state.bar_hover == Some(BarSide::Top),
        BarSide::Top,
        true,
        Color::from_rgba(0.0, 0.0, 0.0, 0.42),
        state.bar_frost_handle(),
        accent,
        state.bar_hint,
    )
}

/// Wraps a bar so it floats over the wall and only appears while hovered.
///
/// The hidden bar keeps a thin strip of colour at the edge, which both hints
/// that something is there and gives the pointer a target to enter.
#[allow(clippy::too_many_arguments)]
fn floating_bar<'a>(
    content: impl Into<Element<'a, Message>>,
    shown: bool,
    side: BarSide,
    top: bool,
    panel: Color,
    backdrop: Option<ImageHandle>,
    accent: Color,
    hint: bool,
) -> Element<'a, Message> {
    let angle = if top { 0.0 } else { std::f32::consts::PI };

    let body: Element<'a, Message> = if shown {
        let panel: Element<'a, Message> = container(content.into())
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Gradient(
                    iced::gradient::Linear::new(angle)
                        .add_stop(0.0, Color::TRANSPARENT)
                        .add_stop(0.35, panel)
                        .add_stop(1.0, panel)
                        .into(),
                )),
                ..container::Style::default()
            })
            .into();

        // The bar's own blur sits under the panel gradient. `push_under` keeps
        // the panel as the stack's base layer, so the image is laid out to the
        // bar's height instead of the page's.
        match backdrop {
            Some(handle) => iced::widget::Stack::new()
                .push(panel)
                .push_under(
                    iced::widget::image(handle)
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .content_fit(iced::ContentFit::Fill)
                        .opacity(0.55_f32),
                )
                .width(Length::Fill)
                .into(),
            None => panel,
        }
    } else {
        // A hairline at the very edge: visible enough to invite a hover, thin
        // enough not to cover the mosaic. It can be switched off, but the strip
        // itself stays because it is the pointer's target for revealing the bar.
        let hint = hint.then_some(Color { a: 0.45, ..accent });

        container("")
            .width(Length::Fill)
            .height(Length::Fixed(3.0))
            .style(move |_| container::Style {
                background: hint.map(Background::Color),
                ..container::Style::default()
            })
            .into()
    };

    iced::widget::mouse_area(
        container(body)
            .width(Length::Fill)
            .height(Length::Shrink)
            .padding([0, 12]),
    )
    .on_enter(Message::BarsEnter(side))
    .on_exit(Message::BarsExit(side))
    .into()
}

fn loop_label(mode: LoopMode) -> &'static str {
    match mode {
        LoopMode::Off => "循环: 关",
        LoopMode::All => "循环: 列表",
        LoopMode::One => "循环: 单曲",
    }
}

fn crossfade_label(crossfade_ms: u64) -> String {
    match crossfade_ms {
        0 => "淡化: 关".to_string(),
        2000 => "淡化: 2s".to_string(),
        5000 => "淡化: 5s".to_string(),
        value => format!("淡化: {:.1}s", value as f32 / 1000.0),
    }
}

fn dsd_label(mode: DsdMode) -> &'static str {
    match mode {
        DsdMode::Auto => "DSD: 自动",
        DsdMode::Pcm => "DSD: PCM",
        DsdMode::Native => "DSD: 原生",
        DsdMode::Dop => "DSD: DoP",
    }
}

fn eq_label(enabled: bool) -> &'static str {
    if enabled { "EQ: 开" } else { "EQ: 关" }
}

fn replaygain_label(mode: ReplayGainMode) -> &'static str {
    match mode {
        ReplayGainMode::Off => "RG: 关",
        ReplayGainMode::Track => "RG: 曲目",
        ReplayGainMode::Album => "RG: 专辑",
    }
}

fn crossfeed_label(mode: CrossfeedMode) -> &'static str {
    match mode {
        CrossfeedMode::Off => "CF: 关",
        CrossfeedMode::Weak => "CF: 弱",
        CrossfeedMode::Strong => "CF: 强",
    }
}

/// Style of the mini-search panel, sharing the queue drawer's fill so the two
/// floating panels read as the same material.
fn search_panel_style(
    state: &App,
    accent: Color,
) -> impl Fn(&iced::Theme) -> iced::widget::container::Style + '_ {
    let (base, alpha) = state.panel_fill();

    move |_| iced::widget::container::Style {
        background: Some(Background::Color(Color { a: alpha, ..base })),
        border: Border {
            radius: 12.0.into(),
            color: Color { a: 0.4, ..accent },
            width: 1.0,
        },
        ..iced::widget::container::Style::default()
    }
}
