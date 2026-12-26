use serde_json::{Value, json};

use crate::api::dto::{OrganizeAction, OrganizeMode};
use crate::engine::handlers::{bool_param, str_param};
use crate::engine::{Engine, wants_rkyv};
use crate::error::{Error, Result};
use crate::ipc::Reply;
use crate::ipc::protocol::{BINARY_FORMAT_ORGANIZE_PLAN_RKYV, BINARY_SCHEMA_ORGANIZE_PLAN};
use crate::model::PlaybackStatus;
use crate::organize;

fn mode_param(params: &Value) -> Result<Option<OrganizeMode>> {
    let Some(value) = params.get("mode") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let Some(text) = value.as_str() else {
        return Err(Error::Ipc(
            "library.organize: mode must be \"file\" or \"album\"".into(),
        ));
    };
    OrganizeMode::parse(text).map(Some).ok_or_else(|| {
        Error::Ipc(format!(
            "library.organize: unknown mode {text:?} (expected file or album)"
        ))
    })
}

fn plan_has_moves(built: &organize::BuiltPlan) -> bool {
    !built.moves.is_empty() || !built.album_moves.is_empty()
}

impl Engine {
    pub(crate) fn library_organize_plan(&self, params: Value) -> Result<Reply> {
        let mode = mode_param(&params)?.unwrap_or(OrganizeMode::File);
        let roots = self.config_lock()?.music_roots.clone();
        let state = self.player.state();
        let built = organize::build_plan_mode(
            &self.db,
            &roots,
            state.status,
            state.track.as_deref(),
            mode,
        )?;
        Reply::typed(&built.public)
    }

    /// Starts the read-only plan on a background worker and returns
    /// immediately; clients poll `library.organize.status` and collect the
    /// compacted plan with `library.organize.plan_result`.
    pub(crate) fn library_organize_plan_start(&self, params: Value) -> Result<Reply> {
        let _operation = self.lock_operations()?;
        if self.organize.running() {
            return Err(Error::Other("文件移动任务正在运行，请先等待完成".into()));
        }
        if self.organize.planning() {
            return Err(Error::Other("整理计划正在生成中，请稍后再试".into()));
        }
        let mode = mode_param(&params)?.unwrap_or(OrganizeMode::File);
        let roots = self.config_lock()?.music_roots.clone();
        let state = self.player.state();
        let current_track = state.track.as_deref().cloned();
        if !self
            .organize
            .start_plan(self.db.clone(), roots, mode, state.status, current_track)
        {
            let detail = self
                .organize
                .status()
                .last_error
                .unwrap_or_else(|| "未知错误".into());
            return Err(Error::Other(format!("整理计划启动失败：{detail}")));
        }
        Ok(Reply::from(json!({
            "started": true,
            "status": self.organize.status(),
        })))
    }

    pub(crate) fn library_organize_plan_result(&self, params: Value) -> Result<Reply> {
        let status = self.organize.status();
        if status.planning {
            return Err(Error::Other("整理计划仍在生成中".into()));
        }
        if let Some(plan) = self.organize.take_plan_result() {
            if wants_rkyv(&params) {
                let payload = plan.to_rkyv()?;
                return Ok(Reply::binary(
                    BINARY_FORMAT_ORGANIZE_PLAN_RKYV,
                    BINARY_SCHEMA_ORGANIZE_PLAN,
                    payload,
                ));
            }
            return Reply::typed(&plan);
        }
        if let Some(error) = status.last_error {
            return Err(Error::Other(error));
        }
        Err(Error::Other("没有可用的整理计划，请先生成计划".into()))
    }

    pub(crate) fn library_organize_apply(&self, params: Value) -> Result<Reply> {
        let token = str_param(&params, "token")
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                Error::Ipc("library.organize.apply: missing token (run plan first)".into())
            })?;
        if !bool_param(&params, "confirm").unwrap_or(false) {
            return Err(Error::Ipc(
                "library.organize.apply: confirm=true required".into(),
            ));
        }
        let _operation = self.lock_operations()?;
        if self.organize.running() {
            return Err(Error::Other("文件移动任务正在运行".into()));
        }
        if self.organize.planning() {
            return Err(Error::Other("整理计划正在生成中，请先等待完成".into()));
        }
        self.reject_background_before_organize()?;

        let state = self.player.state();
        if state.status != PlaybackStatus::Stopped {
            return Err(Error::Other("请先停止播放再移动文件".into()));
        }
        let roots = self.config_lock()?.music_roots.clone();
        let requested = mode_param(&params)?;
        let modes: Vec<OrganizeMode> = match requested {
            Some(mode) => vec![mode],
            None => vec![OrganizeMode::Album, OrganizeMode::File],
        };
        let mut matched = None;
        let mut fallback = None;
        for mode in modes {
            let built = organize::build_plan_mode(
                &self.db,
                &roots,
                state.status,
                state.track.as_deref(),
                mode,
            )?;
            if built.public.token == token {
                matched = Some(built);
                break;
            }
            if fallback.is_none() {
                fallback = Some(built);
            }
        }
        let Some(built) = matched else {
            let _ = fallback;
            return Err(Error::Other("移动计划已变化，请重新预览".into()));
        };
        if built.public.summary.conflicts > 0 {
            let detail = built
                .public
                .entries
                .iter()
                .find(|entry| entry.action == OrganizeAction::Conflict)
                .and_then(|entry| entry.reason.as_deref())
                .unwrap_or("存在冲突");
            return Err(Error::Other(format!(
                "计划存在 {} 个冲突，不能移动：{detail}",
                built.public.summary.conflicts
            )));
        }
        if !built.public.space_ok {
            return Err(Error::Other(
                built
                    .public
                    .space_error
                    .clone()
                    .unwrap_or_else(|| "目标空间不足".into()),
            ));
        }
        if !plan_has_moves(&built) {
            return Err(Error::Other("计划中没有可移动的文件".into()));
        }

        let started = self
            .organize
            .start_apply(self.db.clone(), self.player.clone(), built);
        if !started {
            let detail = self
                .organize
                .status()
                .last_error
                .unwrap_or_else(|| "未知错误".into());
            return Err(Error::Other(format!("文件移动任务启动失败：{detail}")));
        }
        Ok(Reply::from(json!({
            "started": true,
            "status": self.organize.status(),
        })))
    }

    /// Moves the album side of one manually classified track into the
    /// category layout. Used right after a manual verdict in the review list;
    /// existing target album directories may be merged into, but existing
    /// files still conflict and playback must be stopped.
    pub(crate) fn library_organize_move_path(&self, params: Value) -> Result<Reply> {
        let path = str_param(&params, "path")
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| Error::Ipc("library.organize.move: missing path".into()))?;
        let _operation = self.lock_operations()?;
        if self.organize.running() {
            return Err(Error::Other("文件移动任务正在运行".into()));
        }
        if self.organize.planning() {
            return Err(Error::Other("整理计划正在生成中，请先等待完成".into()));
        }
        self.reject_background_before_organize()?;
        let state = self.player.state();
        if state.status != PlaybackStatus::Stopped {
            return Err(Error::Other("请先停止播放再移动文件".into()));
        }
        let roots = self.config_lock()?.music_roots.clone();
        let built = organize::build_album_plan_for_path(
            &self.db,
            &roots,
            state.status,
            state.track.as_deref(),
            path,
        )?;
        if built.public.summary.conflicts > 0 {
            let detail = built
                .public
                .entries
                .iter()
                .find(|entry| entry.action == OrganizeAction::Conflict)
                .and_then(|entry| entry.reason.as_deref())
                .unwrap_or("存在冲突");
            return Err(Error::Other(format!(
                "计划存在 {} 个冲突，不能移动：{detail}",
                built.public.summary.conflicts
            )));
        }
        if !built.public.space_ok {
            return Err(Error::Other(
                built
                    .public
                    .space_error
                    .clone()
                    .unwrap_or_else(|| "目标空间不足".into()),
            ));
        }
        if !plan_has_moves(&built) {
            return Ok(Reply::from(json!({
                "started": false,
                "status": self.organize.status(),
            })));
        }
        let started = self
            .organize
            .start_apply(self.db.clone(), self.player.clone(), built);
        if !started {
            let detail = self
                .organize
                .status()
                .last_error
                .unwrap_or_else(|| "未知错误".into());
            return Err(Error::Other(format!("文件移动任务启动失败：{detail}")));
        }
        Ok(Reply::from(json!({
            "started": true,
            "status": self.organize.status(),
        })))
    }

    pub(crate) fn library_organize_status(&self, _params: Value) -> Result<Reply> {
        Reply::typed(&self.organize.status())
    }

    pub(crate) fn library_organize_rollback(&self, params: Value) -> Result<Reply> {
        let _operation = self.lock_operations()?;
        if self.organize.running() {
            return Err(Error::Other("文件移动任务正在运行".into()));
        }
        if self.organize.planning() {
            return Err(Error::Other("整理计划正在生成中，请先等待完成".into()));
        }
        self.reject_background_before_organize()?;
        if self.player.state().status != PlaybackStatus::Stopped {
            return Err(Error::Other("请先停止播放再回滚文件移动".into()));
        }
        let id = str_param(&params, "id").map(str::to_string);
        let started = self
            .organize
            .start_rollback(self.db.clone(), self.player.clone(), id)?;
        Ok(Reply::from(json!({
            "started": started,
            "status": self.organize.status(),
        })))
    }
}
