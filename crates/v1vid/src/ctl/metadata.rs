//! Metadata completion commands and option parsing.

use super::args::show;
use super::*;

pub(super) fn run(second: Option<&str>, args: &[String]) -> anyhow::Result<()> {
    fn wait_status() -> anyhow::Result<v1vid_core::api::MetadataStatus> {
        let mut last_done = 0usize;
        loop {
            let status = api::library_metadata_status().map_err(ctl_err)?;
            if status.done != last_done {
                eprintln!("metadata {}/{}", status.done, status.total);
                last_done = status.done;
            }
            if !status.running {
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn parse_sources(value: &str) -> anyhow::Result<Vec<v1vid_core::api::MetadataSource>> {
        let mut sources = Vec::new();
        for name in value.split(',').map(str::trim).filter(|v| !v.is_empty()) {
            let source = v1vid_core::api::MetadataSource::parse(name)
                .ok_or_else(|| anyhow::anyhow!("unknown metadata source: {name}"))?;
            if !sources.contains(&source) {
                sources.push(source);
            }
        }
        Ok(sources)
    }

    fn parse_plan_options(
        flags: &[String],
    ) -> anyhow::Result<v1vid_core::api::MetadataPlanOptions> {
        use v1vid_core::api::{MetadataField, MetadataPlanOptions, MetadataSource};
        let mut options = MetadataPlanOptions::default();
        let mut index = 0usize;
        while index < flags.len() {
            let flag = flags[index].as_str();
            let next_value = |index: usize| -> anyhow::Result<Option<&str>> {
                Ok(flags
                    .get(index + 1)
                    .map(String::as_str)
                    .filter(|value| !value.starts_with("--")))
            };
            match flag {
                "--online" => {
                    let value = next_value(index)?;
                    let (sources, consumed_value) = match value {
                        Some(value)
                            if value.contains(',') || MetadataSource::parse(value).is_some() =>
                        {
                            (parse_sources(value)?, true)
                        }
                        Some(_) => (
                            vec![
                                MetadataSource::Deezer,
                                MetadataSource::Itunes,
                                MetadataSource::Qq,
                            ],
                            false,
                        ),
                        None => (
                            vec![
                                MetadataSource::Deezer,
                                MetadataSource::Itunes,
                                MetadataSource::Qq,
                            ],
                            false,
                        ),
                    };
                    for source in sources {
                        if !options.sources.contains(&source) {
                            options.sources.push(source);
                        }
                    }
                    if consumed_value {
                        index += 1;
                    }
                }
                "--sources" => {
                    let value = flags
                        .get(index + 1)
                        .ok_or_else(|| anyhow::anyhow!("--sources needs a comma list"))?;
                    for source in parse_sources(value)? {
                        if !options.sources.contains(&source) {
                            options.sources.push(source);
                        }
                    }
                    index += 1;
                }
                "--acoustid" => {
                    if !options.sources.contains(&MetadataSource::Acoustid) {
                        options.sources.push(MetadataSource::Acoustid);
                    }
                }
                "--min-score" => {
                    let value = flags
                        .get(index + 1)
                        .ok_or_else(|| anyhow::anyhow!("--min-score needs a number"))?;
                    options.min_score = value
                        .parse::<f32>()
                        .map_err(|error| anyhow::anyhow!("invalid --min-score: {error}"))?;
                    index += 1;
                }
                "--overwrite" => {
                    let value = flags
                        .get(index + 1)
                        .ok_or_else(|| anyhow::anyhow!("--overwrite needs a comma list"))?;
                    for name in value.split(',').map(str::trim).filter(|v| !v.is_empty()) {
                        let field = MetadataField::parse(name)
                            .ok_or_else(|| anyhow::anyhow!("unknown metadata field: {name}"))?;
                        if !options.overwrite.contains(&field) {
                            options.overwrite.push(field);
                        }
                    }
                    index += 1;
                }
                "--sidecar" => options.sidecar = true,
                "--no-embed-cover" => options.embed_cover = false,
                "--only" => {
                    let value = flags
                        .get(index + 1)
                        .ok_or_else(|| anyhow::anyhow!("--only needs a substring"))?;
                    options.only = Some(value.clone());
                    index += 1;
                }
                other => return Err(anyhow::anyhow!("unknown metadata option: {other}")),
            }
            index += 1;
        }
        Ok(options)
    }

    fn run_plan(
        options: &v1vid_core::api::MetadataPlanOptions,
    ) -> anyhow::Result<v1vid_core::api::MetadataPlan> {
        let initial = api::library_metadata_plan_start(options).map_err(ctl_err)?;
        let mut last_line = String::new();
        let mut next = Some(initial);
        loop {
            let status = match next.take() {
                Some(status) => status,
                None => api::library_metadata_status().map_err(ctl_err)?,
            };
            let line = if status.total > 0 {
                let pct = (status.done as f32 / status.total as f32 * 100.0).round() as u32;
                format!(
                    "metadata plan {pct}% · 总进度 {}/{} 个目录 · 阶段 {}/{} · {}",
                    status.done,
                    status.total,
                    status.stage_done,
                    status.stage_total,
                    status.current.as_deref().unwrap_or("—")
                )
            } else {
                format!(
                    "metadata plan · 准备中… · {}",
                    status.current.as_deref().unwrap_or("—")
                )
            };
            if line != last_line {
                eprintln!("{line}");
                last_line = line;
            }
            if !status.planning {
                if let Some(error) = status.last_error {
                    return Err(anyhow::anyhow!(error));
                }
                return api::library_metadata_plan_result().map_err(ctl_err);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    match second {
        None | Some("inventory") => {
            let inventory = api::library_metadata_inventory().map_err(ctl_err)?;
            show!(inventory);
        }
        Some("plan") => {
            let options = parse_plan_options(&args[2..])?;
            let plan = run_plan(&options)?;
            show!(plan);
        }
        Some("status") => {
            let status = api::library_metadata_status().map_err(ctl_err)?;
            show!(status);
        }
        Some("apply") => {
            let explicit_token = args.get(2).cloned();
            let token = if let Some(token) = explicit_token {
                token
            } else {
                let plan = run_plan(&Default::default())?;
                show!(plan);
                plan.token
            };
            api::library_metadata_apply(&token, true).map_err(ctl_err)?;
            let status = wait_status()?;
            show!(status);
            if let Some(error) = status.last_error {
                return Err(anyhow::anyhow!(error));
            }
        }
        Some("rollback") => {
            let id = args.get(2).map(String::as_str);
            api::library_metadata_rollback(id).map_err(ctl_err)?;
            let status = wait_status()?;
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
                    "metadata archive 需要显式 --confirm（放弃这些旧元数据日志的回滚能力，JSON 移入 metadata/archive/）"
                ));
            }
            let id = flags
                .iter()
                .find(|value| !value.starts_with("--"))
                .map(String::as_str);
            let result = api::library_metadata_archive(id, true).map_err(ctl_err)?;
            show!(result);
        }
        _ => {
            return Err(anyhow::anyhow!(
                "usage: v1vid ctl metadata [inventory|plan [options]|apply [token]|status|rollback [id]|archive [id] --confirm]"
            ));
        }
    }
    Ok(())
}
