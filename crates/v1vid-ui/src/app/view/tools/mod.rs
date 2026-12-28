//! 「工具」 page: user-initiated local tasks.
//!
//! Cards are built as plain form rows inside the shared scrollable. Only
//! implemented tools appear; anything that starts work is a button here and
//! never runs on entry.

use iced::widget::{button, column, container, progress_bar, row, scrollable, text};
use iced::{Alignment, Color, Element, Length};

use v1vid_core::api::{
    MetadataAction, MetadataFilePlan, MetadataInventory, MetadataJournalSummary, MetadataPlan,
    MetadataSource, OrganizeAction, OrganizeJournalSummary, SlimEntry, SlimGroup,
    SlimJournalSummary, SlimKind, SlimQuarantineOperation, SlimStatus, VocalClass,
};
use v1vid_core::model::PlaybackStatus;

use crate::app::{App, Message, ToolsTab};
use crate::typography;

const WARNING: Color = Color::from_rgb(0.95, 0.55, 0.45);
const ERROR_TEXT: Color = Color::from_rgb(1.0, 0.62, 0.35);

mod audio_test;
mod audio_test_chart;
mod labels;
mod manual;
mod metadata;
mod organize;
mod slim;
#[cfg(test)]
mod tests;
mod vocal;

use labels::*;

impl App {
    pub(crate) fn tools_page_owned(&self) -> Element<'static, Message> {
        let accent = self.accent();
        let muted = self.muted();
        let text_color = self.text_color();

        let mut rows: Vec<Element<'static, Message>> = vec![
            row![
                text("工具")
                    .font(typography::ui_font())
                    .size(self.px(typography::HEADING))
                    .color(accent),
                text("用户发起")
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(muted),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
            row![self.tools_tab_button(ToolsTab::Overview, accent, muted, text_color)]
                .push(self.tools_tab_button(ToolsTab::Manual, accent, muted, text_color))
                .push(self.tools_tab_button(ToolsTab::Metadata, accent, muted, text_color))
                .push(self.tools_tab_button(ToolsTab::Slim, accent, muted, text_color))
                .push(self.tools_tab_button(ToolsTab::AudioTest, accent, muted, text_color))
                .spacing(8)
                .align_y(Alignment::Center)
                .into(),
        ];

        if self.tools_tab == ToolsTab::Manual {
            rows.extend(self.tools_manual_rows(accent, muted));
            return scrollable(column(rows).spacing(10))
                .height(Length::Fill)
                .into();
        }
        if self.tools_tab == ToolsTab::Metadata {
            rows.push(self.metadata_tool_panel(accent, muted));
            return scrollable(column(rows).spacing(10))
                .height(Length::Fill)
                .into();
        }
        if self.tools_tab == ToolsTab::Slim {
            rows.push(self.slim_tool_panel(accent, muted));
            return scrollable(column(rows).spacing(10))
                .height(Length::Fill)
                .into();
        }
        if self.tools_tab == ToolsTab::AudioTest {
            rows.push(self.audio_test_tool_panel(accent, muted));
            return scrollable(column(rows).spacing(10))
                .height(Length::Fill)
                .into();
        }

        let vocal_unavailable = self.vocal_supported == Some(false);
        let organize_unavailable = self.organize_supported == Some(false);
        if vocal_unavailable && organize_unavailable {
            rows.push(
                container(
                    text("当前 daemon 不支持工具（请更新或重启 daemon）")
                        .font(typography::ui_font())
                        .size(self.px(typography::SUBTITLE))
                        .color(ERROR_TEXT),
                )
                .padding(16)
                .style(crate::glass::glass_panel(
                    self.background(),
                    accent,
                    12.0,
                    0.72,
                ))
                .into(),
            );
        } else {
            if !vocal_unavailable {
                rows.push(self.vocal_tool_card(accent, muted));
            }
            if organize_unavailable {
                rows.push(
                    container(
                        text("当前 daemon 不支持按分类整理文件（请更新或重启 daemon）")
                            .font(typography::ui_font())
                            .size(self.px(typography::SUBTITLE))
                            .color(ERROR_TEXT),
                    )
                    .padding(16)
                    .style(crate::glass::glass_panel(
                        self.background(),
                        accent,
                        12.0,
                        0.72,
                    ))
                    .into(),
                );
            } else {
                rows.push(self.organize_tool_card(accent, muted));
            }
        }

        scrollable(column(rows).spacing(10))
            .height(Length::Fill)
            .into()
    }

    fn tools_tab_button(
        &self,
        tab: ToolsTab,
        accent: Color,
        muted: Color,
        text_color: Color,
    ) -> Element<'static, Message> {
        let selected = self.tools_tab == tab;
        let label = if tab == ToolsTab::Manual {
            format!("{} ({})", tab.label(), self.vocal_derived.pending)
        } else {
            tab.label().to_string()
        };
        let button = button(
            text(label)
                .font(typography::ui_font())
                .size(self.px(typography::SUBTITLE))
                .color(if selected { text_color } else { muted }),
        )
        .on_press(Message::ToolsTabSelected(tab))
        .padding([5, 12])
        .style(crate::glass::glass_selected(
            accent, text_color, 6.0, selected,
        ));
        button.into()
    }
}
