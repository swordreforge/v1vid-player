//! LETECIEL DAC status and hardware-setting page.

use iced::widget::{button, column, row, scrollable, slider, text};
use iced::{Alignment, Color, Element, Length};

use v1vid_core::dac::{BALANCE_MAX, DacStatus};
use v1vid_core::model::PlaybackStatus;

use crate::app::{App, DacField, Message};
use crate::typography;

impl App {
    pub(crate) fn device_page_owned(&self) -> Element<'static, Message> {
        let accent = self.accent();
        let muted = self.muted();
        let mut rows: Vec<Element<'static, Message>> = vec![
            row![
                text("小尾巴 / DAC")
                    .font(typography::ui_font())
                    .size(self.px(typography::HEADING))
                    .color(accent),
                text("状态 / 设置")
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(muted),
                button(
                    text("刷新")
                        .font(typography::ui_font())
                        .size(self.px(typography::TITLE))
                )
                .on_press(Message::RefreshDevice),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
        ];

        rows.push(
            text("输出设备")
                .font(typography::ui_font())
                .size(self.px(typography::TITLE))
                .color(accent)
                .into(),
        );
        if self.sinks.is_empty() {
            rows.push(
                text("未发现输出设备")
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(muted)
                    .into(),
            );
        } else {
            let choices: Vec<Element<'static, Message>> = self
                .sinks
                .iter()
                .map(|sink| {
                    let mut label = sink.description.clone();
                    if sink.is_preferred {
                        label.insert_str(0, "★ ");
                    }
                    if sink.is_virtual {
                        label.push_str("（虚拟）");
                    }
                    if sink.supports_dsd {
                        label.push_str(" · DSD");
                    }

                    button(
                        text(label)
                            .font(typography::ui_font())
                            .size(self.px(typography::LABEL)),
                    )
                    .on_press(Message::OutputSelect(sink.node_name.clone()))
                    .width(Length::Fill)
                    .padding(6)
                    .style(crate::glass::glass_selected(
                        accent,
                        muted,
                        6.0,
                        sink.is_default,
                    ))
                    .into()
                })
                .collect();

            rows.push(column(choices).spacing(2).into());
        }
        rows.push(
            text("选择会切换系统默认输出并记为首选；首选设备出现时会自动切回。")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
        );

        let Some(status) = self.dac.as_ref() else {
            rows.push(
                text("正在读取设备信息…")
                    .font(typography::ui_font())
                    .size(self.px(typography::SUBTITLE))
                    .color(muted)
                    .into(),
            );
            return scrollable(column(rows).spacing(10))
                .height(Length::Fill)
                .into();
        };

        if !status.detected {
            rows.push(
                text("未检测到支持的 LETECIEL USB DAC（2fc6:f13a/f13b）")
                    .font(typography::ui_font())
                    .size(self.px(typography::SUBTITLE))
                    .color(muted)
                    .into(),
            );
            if let Some(error) = &status.error {
                rows.push(
                    text(error.clone())
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                        .color(Color::from_rgb(0.95, 0.55, 0.45))
                        .into(),
                );
            }
            return scrollable(column(rows).spacing(10))
                .height(Length::Fill)
                .into();
        }

        if let Some(error) = &status.error {
            rows.push(
                text(format!("厂商状态不可读：{error}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(Color::from_rgb(0.95, 0.55, 0.45))
                    .into(),
            );
            if !status.permission {
                rows.push(
                    text("需要 udev 权限才能读取固件、滤波器、输出、DAC class 等厂商状态。")
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                        .color(muted)
                        .into(),
                );
            }
        }

        let or_dash = |value: &Option<String>| value.clone().unwrap_or_else(|| "—".to_string());
        let usb_id = match (status.vendor_id, status.product_id) {
            (Some(vendor), Some(product)) => format!("{vendor:04x}:{product:04x}"),
            _ => "—".to_string(),
        };

        rows.push(self.info_row("USB ID", usb_id));
        rows.push(self.info_row("厂商", or_dash(&status.manufacturer)));
        rows.push(self.info_row("产品", or_dash(&status.product)));
        rows.push(self.info_row("序列号", or_dash(&status.serial)));
        rows.push(self.info_row("设备版本", or_dash(&status.usb_version)));
        rows.push(self.info_row("固件", or_dash(&status.firmware)));
        rows.push(self.info_row("采样率原值", or_dash(&status.sample_rate)));
        rows.push(self.info_row("数字滤波", or_dash(&status.filter)));
        rows.push(self.info_row("输出", or_dash(&status.output)));
        rows.push(self.info_row("DAC class", or_dash(&status.dac_class)));
        rows.push(self.info_row("HVC", or_dash(&status.hvc)));
        rows.push(self.info_row("LED", or_dash(&status.led)));
        rows.push(self.info_row("厂商音量", or_dash(&status.volume)));
        rows.push(self.info_row("平衡", or_dash(&status.balance)));
        rows.push(
            self.info_row(
                "USB 权限",
                if status.permission {
                    "已允许"
                } else {
                    "受限"
                }
                .to_string(),
            ),
        );

        if status.permission {
            let editable = self.player.status == PlaybackStatus::Stopped;

            rows.push(
                text("硬件设置")
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent)
                    .into(),
            );
            rows.push(
                text(if editable {
                    "写入后立即改变 DAC 硬件状态并回读。"
                } else {
                    "停止播放后才能修改；当前播放中，设置已锁定。"
                })
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
            );

            rows.push(self.choice_row(
                "数字滤波",
                status.filter_code,
                &[
                    ("Fast/LL", 0),
                    ("Fast/PC", 1),
                    ("Slow/LL", 2),
                    ("Slow/PC", 3),
                    ("NOS", 4),
                ],
                DacField::Filter,
                editable,
            ));
            rows.push(self.choice_row(
                "输出",
                status.output_code,
                &[("Low", 0), ("High", 1)],
                DacField::Output,
                editable,
            ));
            rows.push(self.choice_row(
                "DAC class",
                status.dac_class_code,
                &[("AB", 0), ("H", 1)],
                DacField::DacClass,
                editable,
            ));
            rows.push(self.choice_row(
                "HVC",
                status.hvc_code,
                &[("开", 1), ("关", 0)],
                DacField::Hvc,
                editable,
            ));
            rows.push(self.choice_row(
                "LED",
                status.led_code,
                &[("开", 0), ("关", 1), ("关·记忆", 2)],
                DacField::Led,
                editable,
            ));

            let balance = self.balance_drag.unwrap_or_else(|| balance_offset(status));
            let balance_text = format!(
                "{:+}  (L{} R{})",
                balance.round() as i32,
                status.balance_left.unwrap_or(0),
                status.balance_right.unwrap_or(0)
            );

            if editable {
                rows.push(
                    row![
                        text("左右平衡")
                            .font(typography::ui_font())
                            .size(self.px(typography::BODY))
                            .width(Length::Fixed(150.0))
                            .color(muted),
                        text("L")
                            .font(typography::ui_font())
                            .size(self.px(typography::LABEL))
                            .color(muted),
                        slider(
                            -(BALANCE_MAX as f32)..=(BALANCE_MAX as f32),
                            balance,
                            Message::BalanceChanged,
                        )
                        .on_release(Message::BalanceCommit)
                        .step(1.0_f32)
                        .width(220),
                        text("R")
                            .font(typography::ui_font())
                            .size(self.px(typography::LABEL))
                            .color(muted),
                        text(balance_text)
                            .font(typography::ui_font())
                            .size(self.px(typography::LABEL))
                            .color(muted),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .into(),
                );
            } else {
                rows.push(
                    row![
                        text("左右平衡")
                            .font(typography::ui_font())
                            .size(self.px(typography::BODY))
                            .width(Length::Fixed(150.0))
                            .color(muted),
                        text("停止播放后可调")
                            .font(typography::ui_font())
                            .size(self.px(typography::LABEL))
                            .color(muted),
                        text(balance_text)
                            .font(typography::ui_font())
                            .size(self.px(typography::LABEL))
                            .color(muted),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .into(),
                );
            }
        }

        scrollable(column(rows).spacing(10))
            .height(Length::Fill)
            .into()
    }
}

fn balance_offset(status: &DacStatus) -> f32 {
    let left = status.balance_left.unwrap_or(0) as f32;
    let right = status.balance_right.unwrap_or(0) as f32;
    (left - right).clamp(-(BALANCE_MAX as f32), BALANCE_MAX as f32)
}

impl App {
    fn choice_row(
        &self,
        label: &'static str,
        current: Option<u8>,
        options: &'static [(&'static str, u8)],
        field: DacField,
        enabled: bool,
    ) -> Element<'static, Message> {
        let accent = self.accent();
        let muted = self.muted();

        let choices: Vec<Element<'static, Message>> = options
            .iter()
            .map(|(name, value)| {
                let selected = current == Some(*value);
                let mut control = button(
                    text(*name)
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL)),
                )
                .padding(6)
                .style(crate::glass::glass_selected(accent, muted, 5.0, selected));

                if enabled {
                    control = control.on_press(Message::DacSet(field, *value));
                }

                control.into()
            })
            .collect();

        row![
            text(label)
                .font(typography::ui_font())
                .size(self.px(typography::BODY))
                .width(Length::Fixed(150.0))
                .color(muted),
            row(choices).spacing(4),
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .into()
    }

    fn info_row(&self, label: &'static str, value: String) -> Element<'static, Message> {
        row![
            text(label)
                .font(typography::ui_font())
                .size(self.px(typography::BODY))
                .width(Length::Fixed(150.0))
                .color(self.muted()),
            text(value)
                .font(typography::ui_font())
                .size(self.px(typography::SUBTITLE)),
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .into()
    }
}
