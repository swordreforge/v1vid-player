//! Read-only audio-test task, report pagination and cancellation IPC.

use serde_json::Value;

use crate::api::dto::{AudioTestAnalyzeRequest, AudioTestQuery, AudioTestScope};
use crate::audio_test::AUDIO_TEST_DEFAULT_PAGE_LIMIT;
use crate::engine::Engine;
use crate::engine::handlers::str_param;
use crate::error::{Error, Result};
use crate::ipc::Reply;

fn parse_index(params: &Value, key: &str, default: usize) -> Result<usize> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => {
            let raw = value.as_u64().ok_or_else(|| {
                Error::Ipc(format!(
                    "library.audio_test.result: {key} must be a non-negative integer"
                ))
            })?;
            usize::try_from(raw)
                .map_err(|_| Error::Ipc(format!("library.audio_test.result: {key} is too large")))
        }
    }
}

impl Engine {
    pub(crate) fn library_audio_test_analyze(&self, params: Value) -> Result<Reply> {
        let request: AudioTestAnalyzeRequest = if params.is_null() {
            AudioTestAnalyzeRequest::default()
        } else {
            serde_json::from_value(params).map_err(|error| {
                Error::Ipc(format!(
                    "library.audio_test.analyze: invalid request: {error}"
                ))
            })?
        };
        if request.paths.iter().any(|path| path.trim().is_empty()) {
            return Err(Error::Ipc(
                "library.audio_test.analyze: paths must not contain an empty path".into(),
            ));
        }
        if request.scope == AudioTestScope::Paths && request.paths.is_empty() {
            return Err(Error::Ipc(
                "library.audio_test.analyze: paths scope requires at least one path".into(),
            ));
        }
        if request.scope != AudioTestScope::Paths && !request.paths.is_empty() {
            return Err(Error::Ipc(
                "library.audio_test.analyze: paths are only accepted with scope=paths".into(),
            ));
        }
        let _operation = self.lock_operations()?;
        self.reject_background_before_audio_test()?;
        if self.audio_test.running() {
            return Err(Error::Other(
                "音频测试任务正在运行，请先等待完成或取消".into(),
            ));
        }
        let roots = self.config_lock()?.music_roots.clone();
        if !self.audio_test.start(self.db.clone(), roots, request) {
            let detail = self
                .audio_test
                .status()
                .last_error
                .unwrap_or_else(|| "无法启动音频测试任务".into());
            return Err(Error::Other(format!("音频测试启动失败：{detail}")));
        }
        Reply::typed(&self.audio_test.status())
    }

    pub(crate) fn library_audio_test_status(&self, params: Value) -> Result<Reply> {
        let job_id = str_param(&params, "job_id");
        Reply::typed(&self.audio_test.status_for(job_id)?)
    }

    pub(crate) fn library_audio_test_result(&self, params: Value) -> Result<Reply> {
        let report_id = str_param(&params, "report_id")
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| Error::Ipc("library.audio_test.result: missing report_id".into()))?;
        let cursor = parse_index(&params, "cursor", 0)?;
        let limit = parse_index(&params, "limit", AUDIO_TEST_DEFAULT_PAGE_LIMIT)?;
        let query: AudioTestQuery = match params.get("query") {
            None | Some(Value::Null) => AudioTestQuery::default(),
            Some(value) => serde_json::from_value(value.clone()).map_err(|error| {
                Error::Ipc(format!("library.audio_test.result: invalid query: {error}"))
            })?,
        };
        Reply::typed(
            &self
                .audio_test
                .result_with_query(report_id, cursor, limit, &query)?,
        )
    }

    pub(crate) fn library_audio_test_detail(&self, params: Value) -> Result<Reply> {
        let report_id = str_param(&params, "report_id")
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| Error::Ipc("library.audio_test.detail: missing report_id".into()))?;
        let entry_id = str_param(&params, "entry_id")
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| Error::Ipc("library.audio_test.detail: missing entry_id".into()))?;
        Reply::typed(&self.audio_test.detail(report_id, entry_id)?)
    }

    pub(crate) fn library_audio_test_cancel(&self, params: Value) -> Result<Reply> {
        let job_id = str_param(&params, "job_id")
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| Error::Ipc("library.audio_test.cancel: missing job_id".into()))?;
        Reply::typed(&self.audio_test.cancel(job_id)?)
    }
}
