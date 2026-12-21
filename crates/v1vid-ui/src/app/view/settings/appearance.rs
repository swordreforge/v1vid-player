//! Color-source and appearance settings.

use iced::widget::{column, row, slider};
use iced::{Color, Element, Length};

use crate::app::view::settings::form::{label_row, note, option, scope};
use crate::app::{App, Message, View, WindowMode};
use crate::typography;

pub(super) fn push(
    state: &App,
    accent: Color,
    muted: Color,
    rows: &mut Vec<Element<'static, Message>>,
) {
    rows.push(scope("配色", accent, state.px(typography::TITLE)));
    let palette_source = state.idle_palette_source();
    rows.push(label_row(
        "无曲目底色",
        palette_source,
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(note(
            "播放中取当前封面颜色；没有曲目时依次用上次播放的封面、桌面主题色板（Noctalia / niri），最后才是内置色。",
            state.px(typography::CAPTION),
            muted,
        ));

    rows.push(label_row(
        "冷启动默认页面",
        "打开主窗口时停在哪一页",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));

    let mut choices: Vec<Element<'static, Message>> = vec![option(
        "跟上次一样",
        state.default_view.is_none(),
        Message::SetDefaultView(None),
        accent,
        muted,
        state.px(typography::LABEL),
    )];

    let mut views = vec![View::Player, View::Library, View::Stage, View::Device];
    if state.window_mode == WindowMode::Wallpaper {
        views.push(View::Wallpaper);
    }
    views.push(View::Settings);

    for view in views {
        choices.push(option(
            view.label(),
            state.default_view == Some(view),
            Message::SetDefaultView(Some(view)),
            accent,
            muted,
            state.px(typography::LABEL),
        ));
    }

    rows.push(row(choices).spacing(6).into());
    if state.window_mode == WindowMode::Wallpaper {
        rows.push(note(
            "「壁纸」页只留工具栏，桌面壁纸透出来；选它作为冷启动页面，启动即是伪装态。",
            state.px(typography::CAPTION),
            muted,
        ));
    }
    rows.push(
        column![
            note(
                "「跟上次一样」记住最后停留的页面；固定页面则每次冷启动都从这里开始。",
                state.px(typography::CAPTION),
                muted
            ),
            note(
                "设置写入 ui.json，歌词悬浮层不受影响。",
                state.px(typography::CAPTION),
                muted
            ),
        ]
        .spacing(4)
        .into(),
    );

    rows.push(scope("外观", accent, state.px(typography::TITLE)));
    rows.push(label_row(
        "封面模糊",
        "播放页背后铺一张模糊的当前封面",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            option(
                "开",
                state.frost_enabled,
                Message::SetFrost(true),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                "关",
                !state.frost_enabled,
                Message::SetFrost(false),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
        ]
        .spacing(6)
        .into(),
    );
    rows.push(note(
        "关闭后不再绘制封面底图，窗口只保留半透明底色，桌面壁纸直接透出来。",
        state.px(typography::CAPTION),
        muted,
    ));
    let bar_blur = state.bar_blur_pending.unwrap_or(state.bar_blur);
    rows.push(label_row(
        "顶栏模糊",
        if bar_blur == 0 {
            "关 · 松开滑条后应用".to_string()
        } else {
            format!("{bar_blur}px · 松开滑条后应用")
        },
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        slider(
            0.0..=crate::app::MAX_BAR_BLUR as f32,
            bar_blur as f32,
            Message::BarBlur,
        )
        .on_release(Message::BarBlurCommit)
        .step(1.0_f32)
        .width(Length::Fill)
        .into(),
    );
    rows.push(note(
            "顶栏单独一层模糊：0 关闭，默认与窗口相同。数值越大顶栏越糊，和页面那层用的是同一种高斯滤镜。",
            state.px(typography::CAPTION),
            muted,
        ));
}
