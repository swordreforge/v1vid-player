//! Window, library-root and top-bar settings.

use iced::widget::{button, row, slider, text, text_input};
use iced::{Alignment, Color, Element, Length};

use crate::app::view::settings::form::{label_row, note, option, scope};
use crate::app::{App, Message, WindowMode};
use crate::library::WallEffect;
use crate::typography;

pub(super) fn push(
    state: &App,
    accent: Color,
    muted: Color,
    rows: &mut Vec<Element<'static, Message>>,
) {
    rows.push(scope("主窗口", accent, state.px(typography::TITLE)));
    rows.push(label_row(
        "显示模式",
        "普通窗口，或铺在桌面上的壁纸层",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));

    let mut modes = vec![option(
        WindowMode::Window.label(),
        state.window_mode == WindowMode::Window,
        Message::SetWindowMode(WindowMode::Window),
        accent,
        muted,
        state.px(typography::LABEL),
    )];
    // Wallpaper mode needs a wlroots layer-shell surface or the Windows
    // WorkerW host. Other targets would save a preference that never takes
    // effect.
    if cfg!(any(target_os = "linux", windows)) {
        modes.push(option(
            WindowMode::Wallpaper.label(),
            state.window_mode == WindowMode::Wallpaper,
            Message::SetWindowMode(WindowMode::Wallpaper),
            accent,
            muted,
            state.px(typography::LABEL),
        ));
    }
    rows.push(row(modes).spacing(6).into());
    if cfg!(any(target_os = "linux", windows)) {
        rows.push(note(
            "壁纸层铺满当前输出、位于普通窗口和桌面图标之下；切换会重启界面，只影响主窗口。",
            state.px(typography::CAPTION),
            muted,
        ));
    }

    rows.push(scope("曲库", accent, state.px(typography::TITLE)));
    rows.push(label_row(
        "扫描目录",
        "曲库只索引这些目录下的音频与 CUE",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    if state.music_roots.is_empty() && state.daemon_online {
        rows.push(note(
            "当前没有扫描目录，曲库会保持为空。至少添加一个目录。",
            state.px(typography::CAPTION),
            muted,
        ));
    }
    for root in &state.music_roots {
        rows.push(
            row![
                text(root.clone())
                    .font(typography::ui_font())
                    .size(state.px(typography::LABEL))
                    .width(Length::Fill),
                button(
                    text("移除")
                        .font(typography::ui_font())
                        .size(state.px(typography::LABEL))
                )
                .on_press(Message::RootRemove(root.clone()))
                .padding(6)
                .style(crate::glass::glass(accent, muted, 6.0)),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        );
    }
    rows.push(
        row![
            text_input("D:\\Music 或 /home/me/Music", &state.root_draft)
                .font(typography::ui_font())
                .on_input(Message::RootDraftChanged)
                .on_submit(Message::RootAdd)
                .padding(8)
                .width(Length::Fill),
            button(
                text("添加")
                    .font(typography::ui_font())
                    .size(state.px(typography::TITLE))
            )
            .on_press(Message::RootAdd)
            .padding(8)
            .style(crate::glass::glass(accent, muted, 6.0)),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into(),
    );
    rows.push(note(
        "添加后立即扫描。移除只停止后续扫描，已经入库的曲目仍然保留；路径必须是一个存在的目录。",
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(label_row(
        "封面严格模式",
        "没有内嵌封面时，不从目录里借 cover.jpg / folder.jpg，直接不显示封面",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            option(
                "开启",
                state.strict_covers,
                Message::SetStrictCovers(true),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                "关闭",
                !state.strict_covers,
                Message::SetStrictCovers(false),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into(),
    );
    rows.push(note(
        "默认开启。关闭后，缺少内嵌封面的曲目会退回到同目录图片；切换会重新扫描一次曲库。",
        state.px(typography::CAPTION),
        muted,
    ));

    rows.push(label_row(
        "封面墙效果",
        "非悬停瓦片在压暗之上叠加封面自己的颜色；双色映射到强调色与白/黑",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            option(
                "关",
                state.wall_effect == WallEffect::Off,
                Message::SetWallEffect(WallEffect::Off),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                "着色",
                state.wall_effect == WallEffect::Tint,
                Message::SetWallEffect(WallEffect::Tint),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                "双色",
                state.wall_effect == WallEffect::Duotone,
                Message::SetWallEffect(WallEffect::Duotone),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into(),
    );
    rows.push(note(
        "默认关闭。只影响曲库封面墙；拖动、浮动栏或搜索面板打开时不会生效。",
        state.px(typography::CAPTION),
        muted,
    ));

    rows.push(scope("顶栏", accent, state.px(typography::TITLE)));
    rows.push(label_row(
        "悬停提示线",
        "顶栏收起时边缘那条强调色细线",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            option(
                "显示",
                state.bar_hint,
                Message::SetBarHint(true),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                "隐藏",
                !state.bar_hint,
                Message::SetBarHint(false),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
        ]
        .spacing(6)
        .into(),
    );
    rows.push(note(
        "隐藏后那条线不再绘制，但边缘仍保留一块透明区域用于唤出顶栏，否则顶栏无法再展开。",
        state.px(typography::CAPTION),
        muted,
    ));

    if state.window_mode == WindowMode::Wallpaper {
        rows.push(label_row(
            "安全区高度",
            format!("{:.0}px", state.safe_inset),
            state.px(typography::BODY),
            state.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            slider(
                0.0..=crate::app::MAX_SAFE_INSET,
                state.safe_inset,
                Message::SetSafeInset,
            )
            .step(1.0_f32)
            .into(),
        );
        rows.push(note(
                "壁纸层铺满整个输出，不缩小可用区，所以顶栏的点击区会压在层上；这里预留的高度要和顶栏实际高度对齐。",
                state.px(typography::CAPTION),
                muted,
            ));
    }
}
