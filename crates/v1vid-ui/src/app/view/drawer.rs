//! Queue drawer: playlist picker, sliding panel, queue and playlist lists.

use std::time::Instant;

use iced::widget::{button, column, container, row, scrollable, stack, text, text_input};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use v1vid_core::api::LibraryRow;

use crate::app::{App, DrawerTab, Message, PlaylistSummary, WindowMode};
use crate::typography::{self, TextScale};

/// Width of the queue drawer. Fixed so the slide distance does not depend on
/// the window size.
const DRAWER_WIDTH: f32 = 340.0;
const REFERENCE_ERROR: Color = Color::from_rgb(1.0, 0.62, 0.35);

/// Centered picker for adding the current song to a playlist. Lists every
/// playlist, and creates a new one from the input at the bottom.
pub(crate) fn add_picker<'a>(state: &'a App, accent: Color, muted: Color) -> Element<'a, Message> {
    let rows = state.playlists.iter().map(|list| {
        button(
            row![
                text(&list.name)
                    .font(typography::ui_font())
                    .size(state.px(typography::SUBTITLE))
                    .width(Length::Fill),
                text(format!("{} 首", list.count))
                    .font(typography::ui_font())
                    .size(state.px(typography::LABEL))
                    .color(muted),
            ]
            .align_y(Alignment::Center),
        )
        .on_press(Message::AddCurrentTo(list.id))
        .width(Length::Fill)
        .padding(8)
        .into()
    });

    let panel = column![
        row![
            text("加入歌单")
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
                .color(accent),
            iced::widget::space::horizontal(),
            button(
                text("关闭")
                    .font(typography::ui_font())
                    .size(state.px(typography::BODY))
            )
            .on_press(Message::CloseAddPicker)
            .padding(6),
        ]
        .align_y(Alignment::Center),
        scrollable(column(rows).spacing(4).width(Length::Fill)).height(Length::Fixed(280.0)),
        row![
            text_input("新建歌单名称", &state.new_list_name)
                .font(typography::ui_font())
                .on_input(Message::NewListNameChanged)
                .on_submit(Message::CreateListAndAddCurrent)
                .padding(8),
            button(
                text("新建并加入")
                    .font(typography::ui_font())
                    .size(state.px(typography::BODY))
            )
            .on_press(Message::CreateListAndAddCurrent)
            .padding(8),
        ]
        .spacing(8),
    ]
    .spacing(12)
    .padding(18)
    .width(Length::Fixed(360.0));

    let card = container(panel).style(move |_| container::Style {
        background: Some(Background::Color(state.background())),
        border: Border {
            radius: 10.0.into(),
            color: Color { a: 0.4, ..accent },
            width: 1.0,
        },
        ..container::Style::default()
    });

    container(card)
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .into()
}

/// Lays the drawer over a page: a scrim that fades in, plus the panel sliding
/// in from the right edge. Both are driven by the same animation.
pub(crate) fn with_drawer<'a>(state: &'a App, page: Element<'a, Message>) -> Element<'a, Message> {
    let now = Instant::now();
    let progress: f32 = state.drawer.interpolate(0.0, 1.0, now);

    if progress <= 0.0 {
        return page;
    }

    // In wallpaper mode the page is transparent so the wallpaper shows through;
    // a half-black scrim would swallow it and the drawer would look like it
    // blacked out the desktop. A faint one still separates the panel.
    let scrim_alpha = if state.window_mode == WindowMode::Wallpaper {
        0.10
    } else {
        0.5
    };

    let scrim = container("")
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(Color::from_rgba(
                0.0,
                0.0,
                0.0,
                scrim_alpha * progress,
            ))),
            ..container::Style::default()
        });

    // The panel's left edge starts at the window's right edge and moves left as
    // the animation runs. Anything past the right edge is outside the window.
    let spacer = (state.window_width - DRAWER_WIDTH * progress).max(0.0);
    let panel = row![
        iced::widget::space::horizontal().width(Length::Fixed(spacer)),
        drawer_panel(state, state.accent(), state.muted()),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    let scrim_click = iced::widget::mouse_area(scrim).on_press(Message::CloseDrawer);

    stack([page, scrim_click.into(), panel.into()])
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn drawer_panel<'a>(state: &'a App, accent: Color, muted: Color) -> Element<'a, Message> {
    let tabs = row![
        drawer_tab_button(
            "播放队列",
            DrawerTab::Queue,
            state.drawer_tab,
            accent,
            muted,
            state.text_scale,
        ),
        drawer_tab_button(
            "歌单",
            DrawerTab::Playlists,
            state.drawer_tab,
            accent,
            muted,
            state.text_scale,
        ),
        iced::widget::space::horizontal(),
        button(
            text("关闭")
                .font(typography::ui_font())
                .size(state.px(typography::BODY))
        )
        .on_press(Message::CloseDrawer)
        .padding(6),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let body: Element<'a, Message> = match state.drawer_tab {
        DrawerTab::Queue => queue_list(state, accent, muted),
        DrawerTab::Playlists => match &state.open_playlist {
            Some(list) => playlist_detail(state, list, accent, muted),
            None => playlist_list(state, muted),
        },
    };

    let panel = column![tabs, body].spacing(12).padding(Padding {
        top: 16.0 + state.safe_top_inset(),
        right: 16.0,
        bottom: 16.0,
        left: 16.0,
    });

    let (base, panel_alpha) = state.panel_fill();

    container(panel)
        .width(Length::Fixed(DRAWER_WIDTH))
        .height(Length::Fill)
        .style(crate::glass::glass_panel(base, accent, 0.0, panel_alpha))
        .into()
}

fn drawer_tab_button<'a>(
    label: &'a str,
    target: DrawerTab,
    current: DrawerTab,
    accent: Color,
    muted: Color,
    scale: TextScale,
) -> Element<'a, Message> {
    let selected = target == current;

    button(
        text(label)
            .font(typography::ui_font())
            .size(typography::scaled(typography::SUBTITLE, scale)),
    )
    .on_press(Message::DrawerTabSelected(target))
    .padding(8)
    .style(crate::glass::glass_selected(accent, muted, 6.0, selected))
    .into()
}

fn queue_list<'a>(state: &'a App, accent: Color, muted: Color) -> Element<'a, Message> {
    if state.queue.is_empty() {
        return container(
            text("队列为空")
                .font(typography::ui_font())
                .size(state.px(typography::SUBTITLE))
                .color(muted),
        )
        .padding(8)
        .into();
    }

    let current = state.player.queue_index;
    let rows = state.queue.rows().enumerate().map(|(index, track)| {
        let is_current = index == current;
        let number = format!("{:>3}", index + 1);
        let invalid_reference = !crate::library::reference_playable_row(&track);
        let mut row_button = button(
            column![
                row![
                    text(number)
                        .font(typography::ui_font())
                        .size(state.px(typography::SUBTITLE))
                        .color(if is_current {
                            accent
                        } else {
                            state.text_color()
                        }),
                    text(track.title())
                        .font(typography::ui_font())
                        .size(state.px(typography::SUBTITLE))
                        .color(if is_current {
                            accent
                        } else {
                            state.text_color()
                        }),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                track_meta(state, track, muted),
            ]
            .spacing(2),
        )
        .width(Length::Fill)
        .padding(8)
        .style(crate::glass::glass_row(
            accent,
            state.text_color(),
            is_current,
        ));
        if !invalid_reference {
            row_button = row_button.on_press(Message::JumpQueue(index));
        }
        row_button.into()
    });

    column![
        button(
            text("保存为歌单")
                .font(typography::ui_font())
                .size(state.px(typography::BODY))
        )
        .on_press(Message::SaveQueueAsPlaylist)
        .padding(6),
        scrollable(column(rows).spacing(2).width(Length::Fill)).height(Length::Fill),
    ]
    .spacing(12)
    .height(Length::Fill)
    .into()
}

fn playlist_list<'a>(state: &'a App, muted: Color) -> Element<'a, Message> {
    let rows = state.playlists.iter().map(|list| {
        row![
            button(
                row![
                    text(&list.name)
                        .font(typography::ui_font())
                        .size(state.px(typography::SUBTITLE))
                        .width(Length::Fill),
                    text(format!("{} 首", list.count))
                        .font(typography::ui_font())
                        .size(state.px(typography::LABEL))
                        .color(muted),
                ]
                .align_y(Alignment::Center),
            )
            .on_press(Message::OpenPlaylist(list.id))
            .width(Length::Fill)
            .padding(8),
            button(
                text("删除")
                    .font(typography::ui_font())
                    .size(state.px(typography::LABEL))
            )
            .on_press(Message::DeletePlaylist(list.id))
            .padding(6),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into()
    });

    let list: Element<'a, Message> = if state.playlists.is_empty() {
        text("还没有歌单")
            .font(typography::ui_font())
            .size(state.px(typography::SUBTITLE))
            .color(muted)
            .into()
    } else {
        scrollable(column(rows).spacing(4).width(Length::Fill))
            .height(Length::Fill)
            .into()
    };

    // Creating a playlist happens in place, at the top of the same list, so the
    // drawer never opens a second dialog for it.
    let creator: Element<'a, Message> = if state.drawer_new_open {
        row![
            text_input("歌单名称", &state.drawer_new_name)
                .font(typography::ui_font())
                .on_input(Message::DrawerNewNameChanged)
                .on_submit(Message::ConfirmDrawerNewList)
                .padding(8)
                .size(state.px(typography::BODY))
                .width(Length::Fill),
            button(
                text("确认")
                    .font(typography::ui_font())
                    .size(state.px(typography::LABEL))
            )
            .on_press(Message::ConfirmDrawerNewList)
            .padding(6),
            button(
                text("取消")
                    .font(typography::ui_font())
                    .size(state.px(typography::LABEL))
            )
            .on_press(Message::CancelDrawerNewList)
            .padding(6),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into()
    } else {
        button(
            text("＋ 新建歌单")
                .font(typography::ui_font())
                .size(state.px(typography::BODY)),
        )
        .on_press(Message::OpenDrawerNewList)
        .width(Length::Fill)
        .padding(8)
        .into()
    };

    column![creator, list]
        .spacing(8)
        .height(Length::Fill)
        .into()
}

/// Artist and cached quality badge on one line without per-frame `format!`;
/// reference rows append their reference/invalid badge and reason.
fn track_meta<'a>(state: &'a App, track: LibraryRow<'a>, muted: Color) -> Element<'a, Message> {
    let mut parts: Vec<Element<'a, Message>> = vec![
        text(track.artist_or_album_artist())
            .font(typography::ui_font())
            .size(state.px(typography::LABEL))
            .color(muted)
            .into(),
        text(" · ")
            .font(typography::ui_font())
            .size(state.px(typography::LABEL))
            .color(muted)
            .into(),
        text(state.quality_label(&track))
            .font(typography::ui_font())
            .size(state.px(typography::LABEL))
            .color(muted)
            .into(),
    ];
    if let Some(status) = crate::library::reference_status_label(
        track.reference_state(),
        track.reference_invalid_code(),
    ) {
        let invalid = !crate::library::reference_playable_row(&track);
        parts.push(
            text(" · ")
                .font(typography::ui_font())
                .size(state.px(typography::LABEL))
                .color(muted)
                .into(),
        );
        parts.push(
            text(status)
                .font(typography::ui_font())
                .size(state.px(typography::LABEL))
                .color(if invalid { REFERENCE_ERROR } else { muted })
                .into(),
        );
    }
    row(parts).spacing(0).align_y(Alignment::Center).into()
}

fn playlist_detail<'a>(
    state: &'a App,
    list: &'a PlaylistSummary,
    accent: Color,
    muted: Color,
) -> Element<'a, Message> {
    let rows = state
        .open_playlist_entries
        .rows()
        .enumerate()
        .map(|(index, entry)| {
            let track_row = entry.track();
            let title = match track_row {
                Some(track) => track.title(),
                None => entry.path(),
            };
            let subtitle: Element<'_, Message> = match track_row {
                Some(track) => track_meta(state, track, muted),
                None => text("文件缺失")
                    .font(typography::ui_font())
                    .size(state.px(typography::LABEL))
                    .color(muted)
                    .into(),
            };
            let playable = track_row
                .is_some_and(|track| !(track.is_reference() && !track.is_reference_active()));
            let mut row_button = button(
                column![
                    text(title)
                        .font(typography::ui_font())
                        .size(state.px(typography::SUBTITLE)),
                    subtitle,
                ]
                .spacing(2),
            )
            .width(Length::Fill)
            .padding(8)
            .style(crate::glass::glass_row(
                accent,
                if playable { Color::WHITE } else { muted },
                false,
            ));
            if playable {
                row_button = row_button.on_press(Message::PlayPlaylist(list.id, index));
            }

            let path = entry.path().to_owned();
            row![
                row_button,
                button(crate::icons::trash(muted, 15.0))
                    .on_press(Message::RemovePlaylistItem(list.id, path))
                    .padding(6)
                    .style(crate::glass::glass_plain(muted, 6.0)),
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into()
        });

    column![
        row![
            button(
                text("返回")
                    .font(typography::ui_font())
                    .size(state.px(typography::BODY))
            )
            .on_press(Message::ClosePlaylist)
            .padding(6),
            text(&list.name)
                .font(typography::ui_font())
                .size(state.px(typography::CALLOUT))
                .color(accent),
            iced::widget::space::horizontal(),
            button(
                text("播放")
                    .font(typography::ui_font())
                    .size(state.px(typography::BODY))
            )
            .on_press(Message::PlayPlaylist(list.id, 0))
            .padding(6),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        scrollable(column(rows).spacing(2).width(Length::Fill)).height(Length::Fill),
    ]
    .spacing(12)
    .height(Length::Fill)
    .into()
}
