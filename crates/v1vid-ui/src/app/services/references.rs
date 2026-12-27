//! Explicit album-reference removal from the album detail page.

use iced::Task;

use v1vid_core::api::{self, ReferenceRemoveResult};
use v1vid_core::model::NoticeLevel;

use crate::app::{App, Message};
use crate::background;

fn reference_removed_message(path: &str, result: &ReferenceRemoveResult) -> String {
    let manifest = if result.manifest_deleted {
        "清单已无条目并删除"
    } else if result.manifest_updated {
        "清单条目已移除"
    } else {
        "清单无需修改"
    };
    format!("已移除专辑引用：{path}（{manifest}；未删除任何音频文件）")
}

impl App {
    /// First click arms the row; second click confirms and calls
    /// `library.refs.remove`. Only the manifest entry and virtual row are
    /// removed; keeper/physical files are never touched.
    pub(crate) fn request_remove_reference(&mut self, path: String) -> Task<Message> {
        if self.reference_remove_in_flight {
            return Task::none();
        }
        if self.reference_remove_armed.as_deref() != Some(path.as_str()) {
            self.reference_remove_armed = Some(path.clone());
            self.set_status_level(
                NoticeLevel::Warn,
                format!(
                    "再次点击「确认移除引用」：仅删除清单条目与虚拟曲目，不删除任何音频文件：{path}"
                ),
            );
            return Task::none();
        }
        self.reference_remove_armed = None;
        self.reference_remove_in_flight = true;
        background::task(
            move || {
                let target = path.clone();
                let result = api::library_refs_remove(None, Some(&target), true)
                    .map_err(|error| error.to_string());
                (target, result)
            },
            |(path, result)| Message::ReferenceRemoved { path, result },
        )
    }

    pub(crate) fn apply_reference_removed(
        &mut self,
        path: String,
        result: Result<ReferenceRemoveResult, String>,
    ) -> Task<Message> {
        self.reference_remove_in_flight = false;
        self.reference_remove_armed = None;
        match result {
            Ok(result) => {
                self.set_status(reference_removed_message(&path, &result));
                self.refresh_library()
            }
            Err(error) => {
                self.note_error("移除专辑引用失败", error);
                Task::none()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removal_arms_first_then_confirms_and_disarms_on_result() {
        let mut app = App::default();
        let path = "/music/Album/02.flac".to_string();
        let _ = app.request_remove_reference(path.clone());
        assert_eq!(app.reference_remove_armed.as_deref(), Some(path.as_str()));
        assert!(app.status.contains("不删除任何音频文件"), "{}", app.status);

        let _ = app.apply_reference_removed(path.clone(), Err("清单损坏".into()));
        assert_eq!(app.reference_remove_armed, None);
        assert!(!app.reference_remove_in_flight);
        assert!(app.status.contains("清单损坏"), "{}", app.status);
    }

    #[test]
    fn removal_status_distinguishes_manifest_update_and_delete() {
        let base = ReferenceRemoveResult {
            id: "01".repeat(16),
            path: "/music/Album/02.flac".into(),
            keeper: "/music/Other/01.flac".into(),
            manifest: "/music/Album/.v1vid-album-refs.bin".into(),
            manifest_updated: false,
            manifest_deleted: false,
            revision: 2,
        };
        assert!(reference_removed_message("p", &base).contains("清单无需修改"));
        let updated = ReferenceRemoveResult {
            manifest_updated: true,
            ..base.clone()
        };
        assert!(reference_removed_message("p", &updated).contains("清单条目已移除"));
        let deleted = ReferenceRemoveResult {
            manifest_deleted: true,
            ..base
        };
        assert!(reference_removed_message("p", &deleted).contains("清单已无条目并删除"));
        assert!(reference_removed_message("p", &deleted).contains("未删除任何音频文件"));
    }
}
