//! General settings page.
//!
//! Kept as a form like the device page: the top bar floats and the body sits
//! below its inset, so both non-full-bleed pages read the same way.

use iced::widget::{button, column, row, scrollable, slider, text, text_input};
use iced::{Alignment, Color, Element, Length};

use v1vid_core::model::{AudioMode, DsdForm, DsdMode};

use super::super::{App, FontEntry, Message, TextScale, View, WatermarkMessage, WindowMode};
use crate::library::WallEffect;
use crate::typography;
use crate::watermark::WatermarkKind;

/// Width of one choice in a settings row, wide enough for "跟上次一样".
const OPTION_WIDTH: f32 = 124.0;
/// The font list is filtered by name; showing every match would make the page
/// thousands of pixels tall, so a narrower query is the way to reach the rest.
const FONT_RESULTS: usize = 24;

impl App {
    pub(crate) fn settings_page(&self) -> Element<'_, Message> {
        let accent = self.accent();
        let muted = self.muted();
        let warning = Color::from_rgb(1.0, 0.62, 0.35);

        let mut rows: Vec<Element<'_, Message>> = vec![
            row![
                text("设置")
                    .font(typography::ui_font())
                    .size(self.px(typography::HEADING))
                    .color(accent),
                text("常规")
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(muted),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
            scope("主窗口", accent, self.px(typography::TITLE)),
            label_row(
                "显示模式",
                "普通窗口，或铺在桌面上的壁纸层",
                self.px(typography::BODY),
                self.px(typography::CAPTION),
                muted,
            ),
        ];

        let mut modes = vec![option(
            WindowMode::Window.label(),
            self.window_mode == WindowMode::Window,
            Message::SetWindowMode(WindowMode::Window),
            accent,
            muted,
            self.px(typography::LABEL),
        )];
        // Wallpaper mode needs a wlroots layer-shell surface or the Windows
        // WorkerW host. Other targets would save a preference that never takes
        // effect.
        if cfg!(any(target_os = "linux", windows)) {
            modes.push(option(
                WindowMode::Wallpaper.label(),
                self.window_mode == WindowMode::Wallpaper,
                Message::SetWindowMode(WindowMode::Wallpaper),
                accent,
                muted,
                self.px(typography::LABEL),
            ));
        }
        rows.push(row(modes).spacing(6).into());
        if cfg!(any(target_os = "linux", windows)) {
            rows.push(note(
                "壁纸层铺满当前输出、位于普通窗口和桌面图标之下；切换会重启界面，只影响主窗口。",
                self.px(typography::CAPTION),
                muted,
            ));
        }

        rows.push(scope("曲库", accent, self.px(typography::TITLE)));
        rows.push(label_row(
            "扫描目录",
            "曲库只索引这些目录下的音频与 CUE",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        if self.music_roots.is_empty() && self.daemon_online {
            rows.push(note(
                "当前没有扫描目录，曲库会保持为空。至少添加一个目录。",
                self.px(typography::CAPTION),
                muted,
            ));
        }
        for root in &self.music_roots {
            rows.push(
                row![
                    text(root)
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                        .width(Length::Fill),
                    button(
                        text("移除")
                            .font(typography::ui_font())
                            .size(self.px(typography::LABEL))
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
                text_input("D:\\Music 或 /home/me/Music", &self.root_draft)
                    .font(typography::ui_font())
                    .on_input(Message::RootDraftChanged)
                    .on_submit(Message::RootAdd)
                    .padding(8)
                    .width(Length::Fill),
                button(
                    text("添加")
                        .font(typography::ui_font())
                        .size(self.px(typography::TITLE))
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
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(label_row(
            "封面严格模式",
            "没有内嵌封面时，不从目录里借 cover.jpg / folder.jpg，直接不显示封面",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            row![
                option(
                    "开启",
                    self.strict_covers,
                    Message::SetStrictCovers(true),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
                option(
                    "关闭",
                    !self.strict_covers,
                    Message::SetStrictCovers(false),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );
        rows.push(note(
            "默认开启。关闭后，缺少内嵌封面的曲目会退回到同目录图片；切换会重新扫描一次曲库。",
            self.px(typography::CAPTION),
            muted,
        ));

        rows.push(label_row(
            "封面墙效果",
            "非悬停瓦片在压暗之上叠加封面自己的颜色；双色映射到强调色与白/黑",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            row![
                option(
                    "关",
                    self.wall_effect == WallEffect::Off,
                    Message::SetWallEffect(WallEffect::Off),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
                option(
                    "着色",
                    self.wall_effect == WallEffect::Tint,
                    Message::SetWallEffect(WallEffect::Tint),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
                option(
                    "双色",
                    self.wall_effect == WallEffect::Duotone,
                    Message::SetWallEffect(WallEffect::Duotone),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );
        rows.push(note(
            "默认关闭。只影响曲库封面墙；拖动、浮动栏或搜索面板打开时不会生效。",
            self.px(typography::CAPTION),
            muted,
        ));

        rows.push(scope("顶栏", accent, self.px(typography::TITLE)));
        rows.push(label_row(
            "悬停提示线",
            "顶栏收起时边缘那条强调色细线",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            row![
                option(
                    "显示",
                    self.bar_hint,
                    Message::SetBarHint(true),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
                option(
                    "隐藏",
                    !self.bar_hint,
                    Message::SetBarHint(false),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
            ]
            .spacing(6)
            .into(),
        );
        rows.push(note(
            "隐藏后那条线不再绘制，但边缘仍保留一块透明区域用于唤出顶栏，否则顶栏无法再展开。",
            self.px(typography::CAPTION),
            muted,
        ));

        if self.window_mode == WindowMode::Wallpaper {
            rows.push(label_row(
                "安全区高度",
                format!("{:.0}px", self.safe_inset),
                self.px(typography::BODY),
                self.px(typography::CAPTION),
                muted,
            ));
            rows.push(
                slider(
                    0.0..=super::super::MAX_SAFE_INSET,
                    self.safe_inset,
                    Message::SetSafeInset,
                )
                .step(1.0_f32)
                .into(),
            );
            rows.push(note(
                "壁纸层铺满整个输出，不缩小可用区，所以顶栏的点击区会压在层上；这里预留的高度要和顶栏实际高度对齐。",
                self.px(typography::CAPTION),
                muted,
            ));
        }

        rows.push(scope("配色", accent, self.px(typography::TITLE)));
        let palette_source = self.idle_palette_source();
        rows.push(label_row(
            "无曲目底色",
            palette_source,
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(note(
            "播放中取当前封面颜色；没有曲目时依次用上次播放的封面、桌面主题色板（Noctalia / niri），最后才是内置色。",
            self.px(typography::CAPTION),
            muted,
        ));

        rows.push(label_row(
            "冷启动默认页面",
            "打开主窗口时停在哪一页",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));

        let mut choices: Vec<Element<'_, Message>> = vec![option(
            "跟上次一样",
            self.default_view.is_none(),
            Message::SetDefaultView(None),
            accent,
            muted,
            self.px(typography::LABEL),
        )];

        let mut views = vec![View::Player, View::Library, View::Stage, View::Device];
        if self.window_mode == WindowMode::Wallpaper {
            views.push(View::Wallpaper);
        }
        views.push(View::Settings);

        for view in views {
            choices.push(option(
                view.label(),
                self.default_view == Some(view),
                Message::SetDefaultView(Some(view)),
                accent,
                muted,
                self.px(typography::LABEL),
            ));
        }

        rows.push(row(choices).spacing(6).into());
        if self.window_mode == WindowMode::Wallpaper {
            rows.push(note(
                "「壁纸」页只留工具栏，桌面壁纸透出来；选它作为冷启动页面，启动即是伪装态。",
                self.px(typography::CAPTION),
                muted,
            ));
        }
        rows.push(
            column![
                note(
                    "「跟上次一样」记住最后停留的页面；固定页面则每次冷启动都从这里开始。",
                    self.px(typography::CAPTION),
                    muted
                ),
                note(
                    "设置写入 ui.json，歌词悬浮层不受影响。",
                    self.px(typography::CAPTION),
                    muted
                ),
            ]
            .spacing(4)
            .into(),
        );

        rows.push(scope("外观", accent, self.px(typography::TITLE)));
        rows.push(label_row(
            "封面模糊",
            "播放页背后铺一张模糊的当前封面",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            row![
                option(
                    "开",
                    self.frost_enabled,
                    Message::SetFrost(true),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
                option(
                    "关",
                    !self.frost_enabled,
                    Message::SetFrost(false),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
            ]
            .spacing(6)
            .into(),
        );
        rows.push(note(
            "关闭后不再绘制封面底图，窗口只保留半透明底色，桌面壁纸直接透出来。",
            self.px(typography::CAPTION),
            muted,
        ));
        let bar_blur = self.bar_blur_pending.unwrap_or(self.bar_blur);
        rows.push(label_row(
            "顶栏模糊",
            if bar_blur == 0 {
                "关 · 松开滑条后应用".to_string()
            } else {
                format!("{bar_blur}px · 松开滑条后应用")
            },
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            slider(
                0.0..=super::super::MAX_BAR_BLUR as f32,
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
            self.px(typography::CAPTION),
            muted,
        ));

        rows.push(scope("音质", accent, self.px(typography::TITLE)));
        rows.push(label_row(
            "输出质量",
            "固定 48 kHz、跟随曲目采样率，或跟随并旁路 DSP",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            row![
                option(
                    "固定 48 kHz",
                    self.player.audio_mode == AudioMode::Fixed48,
                    Message::SetAudioMode(AudioMode::Fixed48),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
                option(
                    "跟随",
                    self.player.audio_mode == AudioMode::Follow,
                    Message::SetAudioMode(AudioMode::Follow),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
                option(
                    "bit-perfect",
                    self.player.audio_mode == AudioMode::Bitperfect,
                    Message::SetAudioMode(AudioMode::Bitperfect),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
            ]
            .spacing(6)
            .into(),
        );
        rows.push(note(
            "跟随会把系统输出频率切到当前曲目的采样率（全局生效，切歌瞬间可能有一下中断；切不动时回落到设备支持的值）。bit-perfect 另外关闭软件音量、EQ、crossfeed、ReplayGain 和交叉淡化，音量改用 DAC 的硬件音量。",
            self.px(typography::CAPTION),
            muted,
        ));

        rows.push(label_row(
            "DSD 输出",
            "原生 DSD、DoP，或转成 PCM",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        let mut dsd_options = vec![option(
            "自动",
            self.player.dsd_mode == DsdMode::Auto,
            Message::SetDsdMode(DsdMode::Auto),
            accent,
            muted,
            self.px(typography::LABEL),
        )];
        if cfg!(windows) {
            dsd_options.push(option(
                "DoP",
                self.player.dsd_mode == DsdMode::Dop,
                Message::SetDsdMode(DsdMode::Dop),
                accent,
                muted,
                self.px(typography::LABEL),
            ));
        } else {
            dsd_options.push(option(
                "原生",
                self.player.dsd_mode == DsdMode::Native,
                Message::SetDsdMode(DsdMode::Native),
                accent,
                muted,
                self.px(typography::LABEL),
            ));
        }
        dsd_options.push(option(
            "PCM",
            self.player.dsd_mode == DsdMode::Pcm,
            Message::SetDsdMode(DsdMode::Pcm),
            accent,
            muted,
            self.px(typography::LABEL),
        ));
        rows.push(row(dsd_options).spacing(6).into());
        rows.push(note(
            if cfg!(windows) {
                "DoP 把 DSD 打包进 24-bit PCM 送给 DAC，需要 DAC 支持 DoP；不支持时会回落到 PCM 并提示。自动与 PCM 都走软件 FIR。DoP 会关闭软件音量、EQ 和响度补偿。"
            } else {
                "原生 DSD 走独占 passthrough，需要输出端支持；自动在不可用时回落到 PCM，「原生」则直接报错。原生 DSD 会关闭软件音量、EQ 和响度补偿。"
            },
            self.px(typography::CAPTION),
            muted,
        ));

        // A DAC's advertised DSD range is not a capability: PipeWire repeats
        // what ALSA claims, which is often wider than the hardware plays. The
        // ceiling is what decides, and `auto` and `native` share it.
        rows.push(label_row(
            "native DSD 上限",
            "高于上限的文件不再进 passthrough，改为 PCM",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        let ceilings = v1vid_core::model::DSD_MAX_CHOICES
            .iter()
            .map(|&max| {
                option(
                    dsd_max_label(max),
                    self.player.dsd_max == max,
                    Message::SetDsdMax(max),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                )
            })
            .collect::<Vec<_>>();
        rows.push(row(ceilings).spacing(6).into());
        rows.push(note(
            format!(
                "当前：{}。设备广播的是范围而不是能力表，超过上限时直通往往只剩噪音，所以默认停在 DSD256。",
                dsd_form_label(self.player.dsd_form)
            ),
            self.px(typography::CAPTION),
            // The converted form is never plain native, so it is painted like a
            // selected option instead of the muted explanation text.
            if self.player.dsd_form == DsdForm::Converted {
                accent
            } else {
                muted
            },
        ));

        rows.push(label_row(
            "超上限时降率直通",
            "转换版：重调制到 DSD256，实测高频有噪",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            row![
                option(
                    "开",
                    self.player.dsd_convert,
                    Message::SetDsdConvert(true),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
                option(
                    "关",
                    !self.player.dsd_convert,
                    Message::SetDsdConvert(false),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
            ]
            .spacing(6)
            .into(),
        );
        rows.push(note(
            "开：DSD512/1024 先抽到 176.4 kHz 再重调制回 DSD256，DAC 收到的是真实 1-bit 流，但不再是文件原始码流；全频段达不到 PCM 的静度（1 kHz ≈ −95 dBFS，19 kHz 满幅 ≈ −69 dBFS），所以默认关。关：直接转 PCM。",
            self.px(typography::CAPTION),
            muted,
        ));

        rows.push(label_row(
            "响度补偿",
            "音量降低时按 ISO 226 等响曲线补低频和高频",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            row![
                option(
                    "开",
                    self.player.loudness_enabled,
                    Message::SetLoudness(true),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
                option(
                    "关",
                    !self.player.loudness_enabled,
                    Message::SetLoudness(false),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
            ]
            .spacing(6)
            .into(),
        );
        rows.push(note(
            "只提升低/高频，音量 1.0 时不动；bit-perfect 与 native DSD 自动旁路。",
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(label_row(
            "强度",
            format!(
                "{:.0}% · 松开滑条后应用",
                self.player.loudness_amount * 100.0
            ),
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            row![
                slider(
                    0.0..=1.0,
                    self.player.loudness_amount,
                    Message::LoudnessAmount,
                )
                .on_release(Message::LoudnessAmountCommit)
                .step(0.01_f32)
                .width(Length::Fill),
                text(format!("{:.0}%", self.player.loudness_amount * 100.0))
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(muted),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        );
        rows.push(note(
            "40% 音量时低频最多约 +4 dB，听感较弱；0.2 以下才接近完整的等响补偿。拖动时只更新界面，松手后才改 DSP，避免连续写 config.json。",
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(label_row(
            "均衡编辑",
            "响应曲线、ISO 226 参考与 16 段列表",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            button(
                text("打开均衡编辑")
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE)),
            )
            .on_press(Message::SelectView(View::Eq))
            .padding([6, 12])
            .style(crate::glass::glass(accent, muted, 6.0))
            .into(),
        );

        rows.push(scope("滚动", accent, self.px(typography::TITLE)));
        rows.push(label_row(
            "滚动手势",
            "触摸板两指滑动的方向",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            row![
                option(
                    "传统",
                    !self.natural_scroll,
                    Message::SetNaturalScroll(false),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
                option(
                    "自然（反向）",
                    self.natural_scroll,
                    Message::SetNaturalScroll(true),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
            ]
            .spacing(6)
            .into(),
        );
        rows.push(note(
            "反向只作用于封面墙平移和歌词浏览；列表滚动跟随系统设置。",
            self.px(typography::CAPTION),
            muted,
        ));

        rows.push(scope("字体", accent, self.px(typography::TITLE)));
        rows.push(
            row![
                text("界面字体")
                    .font(typography::ui_font())
                    .size(self.px(typography::BODY)),
                text(self.font_family.as_deref().unwrap_or("跟随系统默认"))
                    .size(self.px(typography::SUBTITLE))
                    .font(
                        self.font_family
                            .as_deref()
                            .map(|name| self.font_for(name))
                            .unwrap_or(iced::Font::DEFAULT)
                    )
                    .color(muted),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        );
        rows.push(
            row![option(
                "跟随系统",
                self.font_family.is_none(),
                Message::SelectFont(None),
                accent,
                muted,
                self.px(typography::LABEL),
            ),]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );

        rows.push(scope("主题", accent, self.px(typography::TITLE)));
        rows.push(label_row(
            "界面主题",
            "只改 UI 的颜色与表面材质，不碰场景 shader 与壁纸层",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));

        let current = match (self.ui_theme_name(), self.ui_theme_source()) {
            (Some(name), Some(source)) => format!("{name} · {source}"),
            _ => "默认（封面取色）".to_string(),
        };
        rows.push(
            row![
                text(current)
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(muted)
                    .width(Length::Fill),
                button(
                    text("重新扫描")
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                )
                .on_press(Message::ReloadUiThemes)
                .padding(6)
                .style(crate::glass::glass(accent, muted, 6.0)),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        );

        let mut themes: Vec<Element<'_, Message>> = vec![choice(
            "默认（封面取色）",
            self.ui_theme_file().is_none(),
            Message::SelectUiTheme(None),
            accent,
            muted,
            self.px(typography::LABEL),
            Length::Fill,
        )];
        for name in self.ui_theme_files() {
            themes.push(choice(
                name.as_str(),
                self.ui_theme_file() == Some(name.as_str()),
                Message::SelectUiTheme(Some(name.clone())),
                accent,
                muted,
                self.px(typography::LABEL),
                Length::Fill,
            ));
        }
        rows.push(column(themes).spacing(2).into());
        rows.push(note(
            format!(
                "主题文件放在 {}；未知字段和更高版本会被拒绝，当前主题保持生效。",
                v1vid_core::paths::data_dir().join("themes").display()
            ),
            self.px(typography::CAPTION),
            muted,
        ));
        if let Some(error) = self.ui_theme_error() {
            rows.push(note(
                format!("主题未加载：{error}"),
                self.px(typography::CAPTION),
                warning,
            ));
        }

        rows.push(scope("水印", accent, self.px(typography::TITLE)));
        rows.push(label_row(
            "显示",
            "窗口背景上的文字或图像；壁纸层与舞台不绘制",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            row![
                option(
                    "关",
                    !self.watermark_draft.enabled,
                    Message::Watermark(WatermarkMessage::Enabled(false)),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
                option(
                    "开",
                    self.watermark_draft.enabled,
                    Message::Watermark(WatermarkMessage::Enabled(true)),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
            ]
            .spacing(6)
            .into(),
        );
        rows.push(label_row(
            "类型",
            "文字按字体绘制；图像按窗口宽的百分比缩放",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            row![
                option(
                    WatermarkKind::Text.label(),
                    self.watermark_draft.kind == WatermarkKind::Text,
                    Message::Watermark(WatermarkMessage::Kind(WatermarkKind::Text)),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
                option(
                    WatermarkKind::Image.label(),
                    self.watermark_draft.kind == WatermarkKind::Image,
                    Message::Watermark(WatermarkMessage::Kind(WatermarkKind::Image)),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
            ]
            .spacing(6)
            .into(),
        );

        rows.push(label_row(
            "内容",
            "单值按原样；分组用 ; 分隔，引号包住整项可保留分号",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            row![
                option(
                    "单值",
                    !self.watermark_draft.group,
                    Message::Watermark(WatermarkMessage::Group(false)),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
                option(
                    "分组",
                    self.watermark_draft.group,
                    Message::Watermark(WatermarkMessage::Group(true)),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
            ]
            .spacing(6)
            .into(),
        );
        rows.push(note(
            "分组只在重复模式生效，单个模式取第一项。只有 ASCII ; 会分割；全角 ；、Windows 路径的反斜杠都按原样保留。最多 64 条文字或 16 张图像。",
            self.px(typography::CAPTION),
            muted,
        ));

        if self.watermark_draft.kind == WatermarkKind::Text {
            rows.push(
                text_input("水印文字（分组时用 ; 分隔）", &self.watermark_draft.text)
                    .font(typography::ui_font())
                    .on_input(|text| Message::Watermark(WatermarkMessage::Text(text)))
                    .on_submit(Message::Watermark(WatermarkMessage::Commit))
                    .padding(8)
                    .into(),
            );
            rows.push(
                text_input(
                    "字体族（留空跟随界面）",
                    self.watermark_draft.font.as_deref().unwrap_or(""),
                )
                .font(typography::ui_font())
                .on_input(|font| Message::Watermark(WatermarkMessage::Font(font)))
                .on_submit(Message::Watermark(WatermarkMessage::Commit))
                .padding(8)
                .into(),
            );
            rows.push(
                text_input(
                    "颜色（#rrggbb，留空跟随主题文字色）",
                    self.watermark_draft.color.as_deref().unwrap_or(""),
                )
                .font(typography::ui_font())
                .on_input(|color| Message::Watermark(WatermarkMessage::Color(color)))
                .on_submit(Message::Watermark(WatermarkMessage::Commit))
                .padding(8)
                .into(),
            );
            rows.push(slide_row(
                "字号",
                format!("{:.0}px", self.watermark_draft.size),
                8.0..=240.0,
                self.watermark_draft.size,
                1.0,
                |size| Message::Watermark(WatermarkMessage::Size(size)),
                Message::Watermark(WatermarkMessage::Commit),
                self.px(typography::BODY),
                self.px(typography::CAPTION),
                muted,
            ));
        } else {
            rows.push(
                text_input(
                    "图像路径（分组时用 ; 分隔）",
                    self.watermark_draft.image.as_deref().unwrap_or(""),
                )
                .font(typography::ui_font())
                .on_input(|path| Message::Watermark(WatermarkMessage::Image(path)))
                .on_submit(Message::Watermark(WatermarkMessage::Commit))
                .padding(8)
                .into(),
            );
            rows.push(slide_row(
                "图像宽度",
                format!("{:.0}% 窗口宽", self.watermark_draft.image_scale * 100.0),
                0.05..=1.0,
                self.watermark_draft.image_scale,
                0.01,
                |scale| Message::Watermark(WatermarkMessage::Scale(scale)),
                Message::Watermark(WatermarkMessage::Commit),
                self.px(typography::BODY),
                self.px(typography::CAPTION),
                muted,
            ));
        }
        if let Some(notice) = self.watermark_notice() {
            rows.push(note(
                notice.to_string(),
                self.px(typography::CAPTION),
                warning,
            ));
        }

        rows.push(slide_row(
            "不透明度",
            format!("{:.0}%", self.watermark_draft.opacity * 100.0),
            0.0..=0.6,
            self.watermark_draft.opacity,
            0.01,
            |opacity| Message::Watermark(WatermarkMessage::Opacity(opacity)),
            Message::Watermark(WatermarkMessage::Commit),
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(slide_row(
            "倾斜角度",
            format!("{:.0}°", self.watermark_draft.angle),
            -90.0..=90.0,
            self.watermark_draft.angle,
            1.0,
            |angle| Message::Watermark(WatermarkMessage::Angle(angle)),
            Message::Watermark(WatermarkMessage::Commit),
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(slide_row(
            "水平间距",
            format!("{:.0}px", self.watermark_draft.spacing[0]),
            40.0..=800.0,
            self.watermark_draft.spacing[0],
            1.0,
            |spacing| Message::Watermark(WatermarkMessage::SpacingX(spacing)),
            Message::Watermark(WatermarkMessage::Commit),
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(slide_row(
            "垂直间距",
            format!("{:.0}px", self.watermark_draft.spacing[1]),
            40.0..=800.0,
            self.watermark_draft.spacing[1],
            1.0,
            |spacing| Message::Watermark(WatermarkMessage::SpacingY(spacing)),
            Message::Watermark(WatermarkMessage::Commit),
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(label_row(
            "排布",
            "单个按位置放置；重复按间距铺满窗口",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            row![
                option(
                    "单个",
                    !self.watermark_draft.repeat,
                    Message::Watermark(WatermarkMessage::Repeat(false)),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
                option(
                    "重复",
                    self.watermark_draft.repeat,
                    Message::Watermark(WatermarkMessage::Repeat(true)),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
            ]
            .spacing(6)
            .into(),
        );
        rows.push(slide_row(
            "水平位置",
            format!("{:.0}%", self.watermark_draft.position[0] * 100.0),
            0.0..=1.0,
            self.watermark_draft.position[0],
            0.01,
            |position| Message::Watermark(WatermarkMessage::PositionX(position)),
            Message::Watermark(WatermarkMessage::Commit),
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(slide_row(
            "垂直位置",
            format!("{:.0}%", self.watermark_draft.position[1] * 100.0),
            0.0..=1.0,
            self.watermark_draft.position[1],
            0.01,
            |position| Message::Watermark(WatermarkMessage::PositionY(position)),
            Message::Watermark(WatermarkMessage::Commit),
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(note(
            "滑条松开后应用；重复模式下位置是网格相位。水印只画在普通窗口的背景上，壁纸模式保持透明穿透，舞台继续由 shader 绘制。",
            self.px(typography::CAPTION),
            muted,
        ));

        rows.push(scope("歌词", accent, self.px(typography::TITLE)));
        rows.push(label_row(
            "兜底服务",
            "内置歌词源找不到时，再问一个 Meting 兼容地址",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            row![
                text_input("https://example.com/meting/", &self.meting_url)
                    .font(typography::ui_font())
                    .on_input(Message::MetingUrlChanged)
                    .on_submit(Message::MetingUrlCommit)
                    .padding(8)
                    .width(Length::Fill),
                button(
                    text("保存")
                        .font(typography::ui_font())
                        .size(self.px(typography::TITLE))
                )
                .on_press(Message::MetingUrlCommit)
                .padding(8)
                .style(crate::glass::glass(accent, muted, 6.0)),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );
        rows.push(note(
            "留空即关闭。留空后本地与内置源仍然照常使用，只是不再多问一层；             自部署时填自己的地址，公共实例可能随时失效。",
            self.px(typography::CAPTION),
            muted,
        ));

        rows.push(
            text_input("搜索已安装字体", &self.font_query)
                .font(typography::ui_font())
                .on_input(Message::FontQueryChanged)
                .padding(8)
                .into(),
        );

        if !self.fonts_loaded {
            rows.push(note(
                "正在读取已安装字体…",
                self.px(typography::CAPTION),
                muted,
            ));
        } else if self.font_families.is_empty() {
            rows.push(note(
                "没有读取到已安装字体（需要 fontconfig 的 fc-list）",
                self.px(typography::CAPTION),
                muted,
            ));
        } else if self.font_query.trim().is_empty() {
            rows.push(note(
                format!(
                    "输入名称筛选，共 {} 个已安装字体；选择后立即应用到主窗口与歌词层",
                    self.font_families.len()
                ),
                self.px(typography::CAPTION),
                muted,
            ));
        } else {
            let matches = typography::matches(&self.font_families, &self.font_query, FONT_RESULTS);

            if matches.is_empty() {
                rows.push(note("没有匹配的字体", self.px(typography::CAPTION), muted));
            } else {
                let choices: Vec<Element<'_, Message>> = matches
                    .iter()
                    .map(|entry| {
                        font_choice(
                            entry,
                            self.font_family.as_deref() == Some(entry.name.as_str()),
                            Message::SelectFont(Some(entry.name.clone())),
                            accent,
                            muted,
                            self.px(typography::SUBTITLE),
                        )
                    })
                    .collect();

                rows.push(column(choices).spacing(2).into());
                rows.push(note(
                    format!(
                        "显示前 {FONT_RESULTS} 个匹配，字体名按该字体渲染；没有拉丁字形的族会显示方块"
                    ),
                    self.px(typography::CAPTION),
                    muted,
                ));
            }
        }

        rows.push(label_row(
            "字号",
            "主窗口与歌词层的基础字号",
            self.px(typography::BODY),
            self.px(typography::CAPTION),
            muted,
        ));
        rows.push(
            row![
                option(
                    TextScale::Small.label(),
                    self.text_scale == TextScale::Small,
                    Message::SelectTextScale(TextScale::Small),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
                option(
                    TextScale::Standard.label(),
                    self.text_scale == TextScale::Standard,
                    Message::SelectTextScale(TextScale::Standard),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
                option(
                    TextScale::Large.label(),
                    self.text_scale == TextScale::Large,
                    Message::SelectTextScale(TextScale::Large),
                    accent,
                    muted,
                    self.px(typography::LABEL),
                ),
            ]
            .spacing(6)
            .into(),
        );
        rows.push(note(
            "字号立即生效；「小 / 标准 / 大」分别为 90% / 100% / 115%。",
            self.px(typography::CAPTION),
            muted,
        ));

        scrollable(column(rows).spacing(10))
            .height(Length::Fill)
            .into()
    }
}

/// Label + slider + value, the shape every numeric watermark control uses.
/// The value is committed by the caller's `on_release`, so the canvas is not
/// rebuilt for every intermediate position.
#[allow(clippy::too_many_arguments)]
fn slide_row<'a>(
    label: &'a str,
    value: String,
    range: std::ops::RangeInclusive<f32>,
    current: f32,
    step: f32,
    on_input: impl Fn(f32) -> Message + 'a,
    on_release: Message,
    label_size: f32,
    hint_size: f32,
    muted: Color,
) -> Element<'a, Message> {
    column![
        label_row(label, value, label_size, hint_size, muted),
        slider(range, current, on_input)
            .on_release(on_release)
            .step(step)
            .width(Length::Fill),
    ]
    .spacing(4)
    .into()
}

fn scope(title: &str, accent: Color, size: f32) -> Element<'_, Message> {
    text(title)
        .font(typography::ui_font())
        .size(size)
        .color(accent)
        .into()
}

/// One label per form; the converted form never reads as plain native.
fn dsd_form_label(form: DsdForm) -> &'static str {
    match form {
        DsdForm::Native => "原生 DSD",
        DsdForm::Converted => "原生 DSD（转换版）",
        DsdForm::Pcm => "PCM",
    }
}

fn dsd_max_label(max: u32) -> &'static str {
    match max {
        64 => "DSD64",
        128 => "DSD128",
        256 => "DSD256",
        512 => "DSD512",
        _ => "DSD1024",
    }
}

fn label_row<'a>(
    label: &'a str,
    hint: impl iced::widget::text::IntoFragment<'a>,
    label_size: f32,
    hint_size: f32,
    muted: Color,
) -> Element<'a, Message> {
    row![
        text(label).font(typography::ui_font()).size(label_size),
        text(hint)
            .font(typography::ui_font())
            .size(hint_size)
            .color(muted),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

fn note<'a>(
    message: impl iced::widget::text::IntoFragment<'a>,
    size: f32,
    muted: Color,
) -> Element<'a, Message> {
    text(message)
        .font(typography::ui_font())
        .size(size)
        .color(muted)
        .into()
}

fn option<'a>(
    label: &'a str,
    selected: bool,
    message: Message,
    accent: Color,
    muted: Color,
    size: f32,
) -> Element<'a, Message> {
    choice(
        label,
        selected,
        message,
        accent,
        muted,
        size,
        Length::Fixed(OPTION_WIDTH),
    )
}

/// One search result, rendered in the family it names. A family without Latin
/// glyphs shows tofu for its own name; that is the honest coverage signal and is
/// not something the picker should hide behind a fallback font.
fn font_choice<'a>(
    entry: &'a FontEntry,
    selected: bool,
    message: Message,
    accent: Color,
    muted: Color,
    size: f32,
) -> Element<'a, Message> {
    button(
        row![
            text(entry.name.as_str())
                .size(size)
                .font(entry.font)
                .width(Length::Fill)
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .on_press(message)
    .width(Length::Fill)
    .padding(8)
    .style(crate::glass::glass_selected(accent, muted, 6.0, selected))
    .into()
}

fn choice<'a>(
    label: &'a str,
    selected: bool,
    message: Message,
    accent: Color,
    muted: Color,
    size: f32,
    width: Length,
) -> Element<'a, Message> {
    button(text(label).font(typography::ui_font()).size(size))
        .on_press(message)
        .width(width)
        .padding(8)
        .style(crate::glass::glass_selected(accent, muted, 6.0, selected))
        .into()
}
