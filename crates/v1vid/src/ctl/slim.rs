//! Read-only library slimming commands.

use super::args::show;
use super::*;

fn parse_options(flags: &[String]) -> anyhow::Result<v1vid_core::api::SlimAnalyzeOptions> {
    let mut options = v1vid_core::api::SlimAnalyzeOptions::default();
    let mut index = 0usize;
    while index < flags.len() {
        match flags[index].as_str() {
            "--fingerprint" => options.fingerprint = true,
            "--no-fingerprint" => options.fingerprint = false,
            "--quality" => {
                let value = flags
                    .get(index + 1)
                    .ok_or_else(|| anyhow::anyhow!("--quality needs lossless or bitrate"))?;
                match value.as_str() {
                    "lossless" | "bitrate" => options.quality_preference = value.clone(),
                    other => {
                        return Err(anyhow::anyhow!(
                            "unknown quality preference: {other} (expected lossless or bitrate)"
                        ));
                    }
                }
                index += 1;
            }
            "--lossless" => options.quality_preference = "lossless".into(),
            "--bitrate" => options.quality_preference = "bitrate".into(),
            other => return Err(anyhow::anyhow!("unknown slim option: {other}")),
        }
        index += 1;
    }
    Ok(options)
}

fn wait_for_status(
    initial: Option<v1vid_core::api::SlimStatus>,
) -> anyhow::Result<v1vid_core::api::SlimStatus> {
    let mut status = match initial {
        Some(status) => status,
        None => api::library_slim_status().map_err(ctl_err)?,
    };
    let mut last_line = String::new();
    loop {
        let line = format!(
            "slim {} · {}/{} · {}",
            status.stage.as_deref().unwrap_or("准备"),
            status.done,
            status.total,
            status.current.as_deref().unwrap_or("—")
        );
        if line != last_line {
            eprintln!("{line}");
            last_line = line;
        }
        if !status.running {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(200));
        status = api::library_slim_status().map_err(ctl_err)?;
    }
}

pub(super) fn run(second: Option<&str>, args: &[String]) -> anyhow::Result<()> {
    match second {
        None | Some("analyze") => {
            let flags = args.get(2..).unwrap_or(&[]);
            let options = parse_options(flags)?;
            let initial = api::library_slim_analyze(&options).map_err(ctl_err)?;
            let status = wait_for_status(Some(initial))?;
            if status.cancelled {
                return Err(anyhow::anyhow!("曲库瘦身分析已取消"));
            }
            if let Some(error) = status.last_error {
                return Err(anyhow::anyhow!(error));
            }
            let result = api::library_slim_result().map_err(ctl_err)?;
            show!(result);
        }
        Some("status") => {
            let status = api::library_slim_status().map_err(ctl_err)?;
            show!(status);
        }
        Some("result") | Some("report") => {
            let result = api::library_slim_result().map_err(ctl_err)?;
            show!(result);
        }
        Some("cancel") => {
            let status = api::library_slim_cancel().map_err(ctl_err)?;
            show!(status);
        }
        Some("plan") => {
            let mut removals = Vec::new();
            let mut pending_remove: Option<String> = None;
            let mut current: Option<v1vid_core::api::SlimRemoval> = None;
            let mut index = 2usize;
            while index < args.len() {
                match args[index].as_str() {
                    "--remove" => {
                        if pending_remove.is_some() {
                            return Err(anyhow::anyhow!("--remove 缺少对应的 --keeper"));
                        }
                        if let Some(group) = current.take() {
                            removals.push(group);
                        }
                        let value = args.get(index + 1).ok_or_else(|| {
                            anyhow::anyhow!(
                                "usage: slim plan --remove <path> --keeper <path> [--preserve-album-entry]"
                            )
                        })?;
                        pending_remove = Some(value.clone());
                        index += 1;
                    }
                    "--keeper" => {
                        if current.is_some() {
                            return Err(anyhow::anyhow!("--keeper 前需要 --remove <path>"));
                        }
                        let remove = pending_remove
                            .take()
                            .ok_or_else(|| anyhow::anyhow!("--keeper 前需要 --remove <path>"))?;
                        let keeper = args.get(index + 1).ok_or_else(|| {
                            anyhow::anyhow!(
                                "usage: slim plan --remove <path> --keeper <path> [--preserve-album-entry]"
                            )
                        })?;
                        current = Some(v1vid_core::api::SlimRemoval {
                            remove,
                            keeper: keeper.clone(),
                            preserve_album_entry: false,
                        });
                        index += 1;
                    }
                    "--preserve-album-entry" => {
                        let group = current.as_mut().ok_or_else(|| {
                            anyhow::anyhow!(
                                "--preserve-album-entry 需跟在 --remove <path> --keeper <path> 之后"
                            )
                        })?;
                        group.preserve_album_entry = true;
                    }
                    other => {
                        return Err(anyhow::anyhow!("unknown slim plan option: {other}"));
                    }
                }
                index += 1;
            }
            if pending_remove.is_some() {
                return Err(anyhow::anyhow!("--remove 缺少对应的 --keeper"));
            }
            if let Some(group) = current.take() {
                removals.push(group);
            }
            if removals.is_empty() {
                return Err(anyhow::anyhow!(
                    "usage: v1vid ctl slim plan --remove <path> --keeper <path> [--preserve-album-entry] [...]"
                ));
            }
            let request = v1vid_core::api::SlimPlanRequest { removals };
            let plan = api::library_slim_plan(&request).map_err(ctl_err)?;
            show!(plan);
            if plan.summary.conflicts > 0 {
                return Err(anyhow::anyhow!(
                    "计划存在 {} 个冲突，未生成可应用 token；请根据输出处理后重新计划",
                    plan.summary.conflicts
                ));
            }
        }
        Some("apply") => {
            let token = args
                .get(2)
                .filter(|value| !value.starts_with("--"))
                .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl slim apply <token> --confirm"))?;
            let confirmed = args.iter().skip(2).any(|value| value == "--confirm");
            if !confirmed {
                return Err(anyhow::anyhow!(
                    "apply 需要显式 --confirm（会先预览计划并确认 token）"
                ));
            }
            let initial = api::library_slim_apply(token, true).map_err(ctl_err)?;
            let status = wait_for_status(Some(initial))?;
            show!(status);
            if let Some(error) = status.last_error {
                return Err(anyhow::anyhow!(error));
            }
        }
        Some("rollback") => {
            let id = args.get(2).map(String::as_str);
            let initial = api::library_slim_rollback(id).map_err(ctl_err)?;
            let status = wait_for_status(Some(initial))?;
            show!(status);
            if let Some(error) = status.last_error {
                return Err(anyhow::anyhow!(error));
            }
        }
        Some("quarantine") => {
            let flags = args.get(2..).unwrap_or(&[]);
            let action = flags.first().map(String::as_str);
            match action {
                None | Some("list") => {
                    let list = api::library_slim_quarantine_list().map_err(ctl_err)?;
                    show!(list);
                }
                Some("plan") => {
                    let mut request = v1vid_core::api::SlimPurgeRequest::default();
                    let mut index = 1usize;
                    while index < flags.len() {
                        match flags[index].as_str() {
                            "--all" => request.all = true,
                            "--id" => {
                                let value = flags
                                    .get(index + 1)
                                    .ok_or_else(|| anyhow::anyhow!("--id needs a journal id"))?;
                                request.ids.push(value.clone());
                                index += 1;
                            }
                            other => {
                                return Err(anyhow::anyhow!(
                                    "unknown slim quarantine plan option: {other}"
                                ));
                            }
                        }
                        index += 1;
                    }
                    let plan = api::library_slim_quarantine_plan(&request).map_err(ctl_err)?;
                    show!(plan);
                    if plan.summary.conflicts > 0 {
                        return Err(anyhow::anyhow!(
                            "清空计划存在 {} 个冲突，未生成可应用 token；请处理后重新生成计划",
                            plan.summary.conflicts
                        ));
                    }
                }
                Some("purge") => {
                    let token = flags
                        .get(1)
                        .filter(|value| !value.starts_with("--"))
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "usage: v1vid ctl slim quarantine purge <token> --confirm"
                            )
                        })?;
                    let confirmed = flags.iter().any(|value| value == "--confirm");
                    if !confirmed {
                        return Err(anyhow::anyhow!(
                            "quarantine purge 需要显式 --confirm（永久删除隔离文件，不可回滚）"
                        ));
                    }
                    let initial =
                        api::library_slim_quarantine_purge(token, true).map_err(ctl_err)?;
                    let status = wait_for_status(Some(initial))?;
                    show!(status);
                    if let Some(error) = status.last_error {
                        return Err(anyhow::anyhow!(error));
                    }
                }
                Some(other) => {
                    return Err(anyhow::anyhow!(
                        "unknown slim quarantine action: {other} (expected list|plan|purge)"
                    ));
                }
            }
        }
        _ => {
            return Err(anyhow::anyhow!(
                "usage: v1vid ctl slim [analyze [--no-fingerprint] [--quality lossless|bitrate]|status|result|cancel|plan --remove <path> --keeper <path> [...]|apply <token> --confirm|rollback [id]|quarantine [list|plan (--all|--id <id>...)|purge <token> --confirm]]"
            ));
        }
    }
    Ok(())
}
