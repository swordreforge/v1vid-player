//! Organize plan/apply/rollback commands.

use super::args::show;
use super::*;

pub(super) fn run(second: Option<&str>, args: &[String]) -> anyhow::Result<()> {
    fn wait_for_status() -> anyhow::Result<v1vid_core::api::OrganizeStatus> {
        let mut last_done = 0usize;
        loop {
            let status = api::library_organize_status().map_err(ctl_err)?;
            if status.done != last_done {
                eprintln!("organize {}/{}", status.done, status.total);
                last_done = status.done;
            }
            if !status.running {
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn show_plan(mode: &str) -> anyhow::Result<v1vid_core::api::OrganizePlan> {
        let plan = api::library_organize_plan_mode(mode).map_err(ctl_err)?;
        show!(plan);
        Ok(plan)
    }

    match second {
        None => {
            let _ = show_plan("album")?;
        }
        Some("plan") => {
            let mode = match args.get(2).map(String::as_str) {
                None | Some("album") => "album",
                Some("file") => "file",
                Some(other) => {
                    return Err(anyhow::anyhow!(
                        "unknown organize plan mode: {other} (expected album or file)"
                    ));
                }
            };
            let _ = show_plan(mode)?;
        }
        Some("status") => {
            let status = api::library_organize_status().map_err(ctl_err)?;
            show!(status);
        }
        Some("apply") => {
            let mode_arg = args.get(2).map(String::as_str);
            let (mode, explicit_token) = match mode_arg {
                Some("file") => ("file", args.get(3).cloned()),
                Some("album") => ("album", args.get(3).cloned()),
                _ => ("album", args.get(2).cloned()),
            };
            let plan = api::library_organize_plan_mode(mode).map_err(ctl_err)?;
            let token = explicit_token.unwrap_or_else(|| plan.token.clone());
            if plan.summary.conflicts > 0 || !plan.space_ok {
                show!(plan);
                return Err(anyhow::anyhow!(
                    "移动计划存在冲突或空间不足，未执行；请根据 plan 输出处理后重试"
                ));
            }
            api::library_organize_apply(&token, true).map_err(ctl_err)?;
            let status = wait_for_status()?;
            show!(status);
            if let Some(error) = status.last_error {
                return Err(anyhow::anyhow!(error));
            }
        }
        Some("rollback") => {
            let id = args.get(2).map(String::as_str);
            api::library_organize_rollback(id).map_err(ctl_err)?;
            let status = wait_for_status()?;
            show!(status);
            if let Some(error) = status.last_error {
                return Err(anyhow::anyhow!(error));
            }
        }
        Some("archive") => {
            let flags = args.get(2..).unwrap_or(&[]);
            let confirmed = flags.iter().any(|value| value == "--confirm");
            if !confirmed {
                return Err(anyhow::anyhow!(
                    "organize archive 需要显式 --confirm（放弃这些旧整理日志的回滚能力，JSON 移入 organize/archive/）"
                ));
            }
            let id = flags
                .iter()
                .find(|value| !value.starts_with("--"))
                .map(String::as_str);
            let result = api::library_organize_archive(id, true).map_err(ctl_err)?;
            show!(result);
        }
        _ => {
            return Err(anyhow::anyhow!(
                "usage: v1vid ctl organize [plan [album|file]|status|apply [album|file] [token]|rollback [id]|archive [id] --confirm]"
            ));
        }
    }
    Ok(())
}
