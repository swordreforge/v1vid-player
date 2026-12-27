//! User-initiated library slimming analysis, plan, apply and rollback IPC.

use serde_json::{Value, json};

use crate::api::dto::{SlimAnalyzeOptions, SlimPlanRequest, SlimPurgeRequest};
use crate::engine::Engine;
use crate::engine::handlers::{bool_param, str_param};
use crate::error::{Error, Result};
use crate::ipc::Reply;
use crate::model::PlaybackStatus;
use crate::slim::parse_quality_preference;

impl Engine {
    pub(crate) fn library_slim_analyze(&self, params: Value) -> Result<Reply> {
        let _operation = self.lock_operations()?;
        if self.slim.running() {
            return Err(Error::Other(
                "曲库瘦身任务正在运行，请先等待完成或取消".into(),
            ));
        }
        self.reject_background_before_slim()?;
        let options: SlimAnalyzeOptions =
            if params.is_null() || params.as_object().is_some_and(serde_json::Map::is_empty) {
                SlimAnalyzeOptions::default()
            } else {
                serde_json::from_value(params).map_err(|error| {
                    Error::Ipc(format!("library.slim.analyze: invalid options: {error}"))
                })?
            };
        if parse_quality_preference(&options.quality_preference).is_none() {
            return Err(Error::Ipc(format!(
                "library.slim.analyze: unknown quality_preference {:?} (expected lossless or bitrate)",
                options.quality_preference
            )));
        }
        if !self.slim.start(self.db.clone(), options) {
            let detail = self
                .slim
                .status()
                .last_error
                .unwrap_or_else(|| "未知错误".into());
            return Err(Error::Other(format!("曲库瘦身分析启动失败：{detail}")));
        }
        Ok(Reply::from(json!({
            "started": true,
            "status": self.slim.status(),
        })))
    }

    pub(crate) fn library_slim_status(&self, _params: Value) -> Result<Reply> {
        Reply::typed(&self.slim.status())
    }

    pub(crate) fn library_slim_result(&self, _params: Value) -> Result<Reply> {
        let status = self.slim.status();
        if status.running {
            return Err(Error::Other("曲库瘦身任务仍在运行中".into()));
        }
        if let Some(result) = self.slim.result() {
            return Reply::typed(&result);
        }
        if status.cancelled {
            return Err(Error::Other("曲库瘦身分析已取消，请重新开始分析".into()));
        }
        if let Some(error) = status.last_error {
            return Err(Error::Other(error));
        }
        Err(Error::Other(
            "没有可用的曲库瘦身分析结果，请先运行分析".into(),
        ))
    }

    pub(crate) fn library_slim_cancel(&self, _params: Value) -> Result<Reply> {
        if self.slim.status().operation.as_deref() == Some("purge") {
            return Err(Error::Other("清空隔离区不可取消".into()));
        }
        Reply::typed(&self.slim.request_cancel())
    }

    pub(crate) fn library_slim_plan(&self, params: Value) -> Result<Reply> {
        let _operation = self.lock_operations()?;
        if self.slim.running() {
            return Err(Error::Other(
                "曲库瘦身任务正在运行，请先等待完成或取消".into(),
            ));
        }
        self.reject_background_before_slim()?;
        let request: SlimPlanRequest =
            if params.is_null() || params.as_object().is_some_and(serde_json::Map::is_empty) {
                SlimPlanRequest::default()
            } else {
                serde_json::from_value(params).map_err(|error| {
                    Error::Ipc(format!("library.slim.plan: invalid request: {error}"))
                })?
            };
        let roots = self.config_lock()?.music_roots.clone();
        let plan = self.slim.plan(&self.db, &roots, &request)?;
        Reply::typed(&plan)
    }

    pub(crate) fn library_slim_apply(&self, params: Value) -> Result<Reply> {
        let token = str_param(&params, "token")
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                Error::Ipc("library.slim.apply: missing token (run plan first)".into())
            })?;
        if !bool_param(&params, "confirm").unwrap_or(false) {
            return Err(Error::Ipc(
                "library.slim.apply: confirm=true required".into(),
            ));
        }
        let _operation = self.lock_operations()?;
        if self.slim.running() {
            return Err(Error::Other("曲库瘦身任务正在运行".into()));
        }
        self.reject_background_before_slim()?;
        if self.player.state().status != PlaybackStatus::Stopped {
            return Err(Error::Other("请先停止播放再移出文件".into()));
        }
        let roots = self.config_lock()?.music_roots.clone();
        let plan = self.slim.take_plan_for_token(token).ok_or_else(|| {
            Error::Other("曲库瘦身计划已过期或 token 不匹配，请重新生成计划".into())
        })?;
        if !self.slim.start_apply(
            self.db.clone(),
            self.player.clone(),
            roots,
            plan,
            token.to_string(),
        ) {
            let detail = self
                .slim
                .status()
                .last_error
                .unwrap_or_else(|| "曲库瘦身任务正在运行".into());
            return Err(Error::Other(format!("曲库瘦身移出启动失败：{detail}")));
        }
        Ok(Reply::from(json!({
            "started": true,
            "status": self.slim.status(),
        })))
    }

    pub(crate) fn library_slim_rollback(&self, params: Value) -> Result<Reply> {
        let _operation = self.lock_operations()?;
        if self.slim.running() {
            return Err(Error::Other("曲库瘦身任务正在运行".into()));
        }
        self.reject_background_before_slim()?;
        if self.player.state().status != PlaybackStatus::Stopped {
            return Err(Error::Other("请先停止播放再回滚曲库瘦身".into()));
        }
        let id = str_param(&params, "id")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let started = self
            .slim
            .start_rollback(self.db.clone(), self.player.clone(), id)?;
        Ok(Reply::from(json!({
            "started": started,
            "status": self.slim.status(),
        })))
    }

    pub(crate) fn library_slim_quarantine_list(&self, _params: Value) -> Result<Reply> {
        Reply::typed(&self.slim.quarantine_list())
    }

    pub(crate) fn library_slim_quarantine_plan(&self, params: Value) -> Result<Reply> {
        let _operation = self.lock_operations()?;
        if self.slim.running() {
            return Err(Error::Other(
                "曲库瘦身任务正在运行，请先等待完成或取消".into(),
            ));
        }
        self.reject_background_before_slim()?;
        let request: SlimPurgeRequest =
            if params.is_null() || params.as_object().is_some_and(serde_json::Map::is_empty) {
                SlimPurgeRequest::default()
            } else {
                serde_json::from_value(params).map_err(|error| {
                    Error::Ipc(format!(
                        "library.slim.quarantine.plan: invalid request: {error}"
                    ))
                })?
            };
        let plan = self.slim.purge_plan(&request)?;
        Reply::typed(&plan)
    }

    pub(crate) fn library_slim_quarantine_purge(&self, params: Value) -> Result<Reply> {
        let token = str_param(&params, "token")
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                Error::Ipc(
                    "library.slim.quarantine.purge: missing token (run quarantine.plan first)"
                        .into(),
                )
            })?;
        if !bool_param(&params, "confirm").unwrap_or(false) {
            return Err(Error::Ipc(
                "library.slim.quarantine.purge: confirm=true required".into(),
            ));
        }
        let _operation = self.lock_operations()?;
        if self.slim.running() {
            return Err(Error::Other("曲库瘦身任务正在运行".into()));
        }
        self.reject_background_before_slim()?;
        if self.player.state().status != PlaybackStatus::Stopped {
            return Err(Error::Other("请先停止播放再清空隔离区".into()));
        }
        let plan = self.slim.take_purge_plan_for_token(token).ok_or_else(|| {
            Error::Other("清空隔离区计划已过期或 token 不匹配，请重新生成清空计划".into())
        })?;
        if !self.slim.start_purge(plan, token.to_string()) {
            let detail = self
                .slim
                .status()
                .last_error
                .unwrap_or_else(|| "曲库瘦身任务正在运行".into());
            return Err(Error::Other(format!("清空隔离区启动失败：{detail}")));
        }
        Ok(Reply::from(json!({
            "started": true,
            "status": self.slim.status(),
        })))
    }
}
