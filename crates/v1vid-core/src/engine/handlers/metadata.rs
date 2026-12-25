use serde_json::{Value, json};

use crate::api::dto::MetadataPlanOptions;
use crate::engine::Engine;
use crate::engine::handlers::{bool_param, str_param};
use crate::error::{Error, Result};
use crate::ipc::Reply;
use crate::metadata::plan::{build_plan, inventory};
use crate::metadata::providers::OnlineClient;
use crate::model::PlaybackStatus;
use crate::paths;
use crate::scan::ScanOptions;

fn scan_options(engine: &Engine) -> Result<ScanOptions> {
    Ok(ScanOptions {
        strict_covers: engine.config_lock()?.strict_covers,
    })
}

impl Engine {
    fn metadata_roots(&self) -> Result<Vec<std::path::PathBuf>> {
        Ok(self.config_lock()?.music_roots.clone())
    }

    pub(crate) fn library_metadata_inventory(&self, _params: Value) -> Result<Reply> {
        let roots = self.metadata_roots()?;
        Reply::typed(&inventory(&self.db, &roots, None)?)
    }

    pub(crate) fn library_metadata_plan(&self, params: Value) -> Result<Reply> {
        if self.metadata.running() {
            return Err(Error::Other("元数据补全任务正在运行，请先等待完成".into()));
        }
        self.reject_background_before_metadata()?;
        let options: MetadataPlanOptions =
            if params.is_null() || params.as_object().is_some_and(serde_json::Map::is_empty) {
                MetadataPlanOptions::default()
            } else {
                serde_json::from_value(params).map_err(|error| {
                    Error::Ipc(format!("library.metadata.plan: invalid options: {error}"))
                })?
            };
        let roots = self.metadata_roots()?;
        let client = OnlineClient::new(paths::metadata_cache_dir());
        let built = build_plan(&self.db, &roots, &options, Some(&client))?;
        let public = built.public.clone();
        self.metadata.store_plan(built);
        Reply::typed(&public)
    }

    pub(crate) fn library_metadata_apply(&self, params: Value) -> Result<Reply> {
        let token = str_param(&params, "token")
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                Error::Ipc("library.metadata.apply: missing token (run plan first)".into())
            })?;
        if !bool_param(&params, "confirm").unwrap_or(false) {
            return Err(Error::Ipc(
                "library.metadata.apply: confirm=true required".into(),
            ));
        }
        let _operation = self.lock_operations()?;
        self.reject_while_organize_running()?;
        self.reject_background_before_metadata()?;
        let state = self.player.state();
        if state.status != PlaybackStatus::Stopped {
            return Err(Error::Other("请先停止播放再写入元数据".into()));
        }
        let plan = self
            .metadata
            .plan_for_token(token)
            .ok_or_else(|| Error::Other("元数据补全计划已过期或不存在，请重新预览".into()))?;
        if plan.folders.is_empty() {
            return Err(Error::Other(
                "计划中没有可补全的字段或封面，无需写入".into(),
            ));
        }
        let options = scan_options(self)?;
        let started = self.metadata.start_apply(self.db.clone(), plan, options);
        if !started {
            let detail = self
                .metadata
                .status()
                .last_error
                .unwrap_or_else(|| "未知错误".into());
            return Err(Error::Other(format!("元数据补全任务启动失败：{detail}")));
        }
        self.metadata.clear_plan();
        Ok(Reply::from(json!({
            "started": true,
            "status": self.metadata.status(),
        })))
    }

    pub(crate) fn library_metadata_status(&self, _params: Value) -> Result<Reply> {
        Reply::typed(&self.metadata.status())
    }

    pub(crate) fn library_metadata_rollback(&self, params: Value) -> Result<Reply> {
        let _operation = self.lock_operations()?;
        self.reject_while_organize_running()?;
        self.reject_background_before_metadata()?;
        if self.player.state().status != PlaybackStatus::Stopped {
            return Err(Error::Other("请先停止播放再回滚元数据写入".into()));
        }
        let id = str_param(&params, "id")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let options = scan_options(self)?;
        let started = self.metadata.start_rollback(self.db.clone(), id, options)?;
        if !started {
            let detail = self
                .metadata
                .status()
                .last_error
                .unwrap_or_else(|| "元数据回滚任务正在运行".into());
            return Err(Error::Other(format!("元数据回滚启动失败：{detail}")));
        }
        Ok(Reply::from(json!({
            "started": true,
            "status": self.metadata.status(),
        })))
    }
}
