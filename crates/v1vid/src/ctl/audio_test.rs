//! Read-only audio-test commands.

use super::args::show;
use super::*;

fn parse_usize(value: Option<&String>, name: &str) -> anyhow::Result<usize> {
    let Some(value) = value else {
        return Err(anyhow::anyhow!("missing {name}"));
    };
    value
        .parse::<usize>()
        .map_err(|error| anyhow::anyhow!("invalid {name}: {error}"))
}

fn parse_analyze(flags: &[String]) -> anyhow::Result<v1vid_core::api::AudioTestAnalyzeRequest> {
    let mut request = v1vid_core::api::AudioTestAnalyzeRequest::default();
    let mut scope_flag: Option<v1vid_core::api::AudioTestScope> = None;
    let mut index = 0usize;
    while index < flags.len() {
        match flags[index].as_str() {
            "--high-rate" => scope_flag = Some(v1vid_core::api::AudioTestScope::HighRate),
            "--all" | "--library" => scope_flag = Some(v1vid_core::api::AudioTestScope::Library),
            "--full" => request.mode = v1vid_core::api::AudioTestMode::Full,
            "--quick" => request.mode = v1vid_core::api::AudioTestMode::Quick,
            "--mode" => {
                let value = flags
                    .get(index + 1)
                    .ok_or_else(|| anyhow::anyhow!("--mode needs full or quick"))?;
                match value.as_str() {
                    "full" => request.mode = v1vid_core::api::AudioTestMode::Full,
                    "quick" => request.mode = v1vid_core::api::AudioTestMode::Quick,
                    other => {
                        return Err(anyhow::anyhow!(
                            "unsupported audio-test mode: {other} (expected full or quick)"
                        ));
                    }
                }
                index += 1;
            }
            "--path" => {
                let value = flags
                    .get(index + 1)
                    .ok_or_else(|| anyhow::anyhow!("--path needs a library path"))?;
                request.paths.push(value.clone());
                index += 1;
            }
            other if !other.starts_with('-') => request.paths.push(other.to_string()),
            other => return Err(anyhow::anyhow!("unknown audio-test option: {other}")),
        }
        index += 1;
    }
    match scope_flag {
        Some(scope) => {
            if !request.paths.is_empty() {
                return Err(anyhow::anyhow!(
                    "audio-test paths cannot be combined with --high-rate or --all"
                ));
            }
            request.scope = scope;
        }
        None if request.paths.is_empty() => {
            return Err(anyhow::anyhow!(
                "usage: v1vid ctl audio-test analyze <path>... | --high-rate | --all [--quick|--full]"
            ));
        }
        None => request.scope = v1vid_core::api::AudioTestScope::Paths,
    }
    Ok(request)
}

fn wait_for_status(
    initial: Option<v1vid_core::api::AudioTestStatus>,
) -> anyhow::Result<v1vid_core::api::AudioTestStatus> {
    let mut status = match initial {
        Some(status) => status,
        None => api::library_audio_test_status(None).map_err(ctl_err)?,
    };
    let job_id = status.job_id.clone();
    let mut last_line = String::new();
    loop {
        let line = format!(
            "audio-test {} · {}/{} · ok={} err={} · {}",
            status.stage.as_deref().unwrap_or("准备"),
            status.done,
            status.total,
            status.analyzed,
            status.errors,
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
        status = api::library_audio_test_status(job_id.as_deref()).map_err(ctl_err)?;
    }
}

fn current_report_id() -> anyhow::Result<String> {
    let status = api::library_audio_test_status(None).map_err(ctl_err)?;
    status
        .report_id
        .filter(|id| !id.is_empty())
        .ok_or_else(|| anyhow::anyhow!("没有可用的音频测试报告，请先运行 analyze"))
}

pub(super) fn run(second: Option<&str>, args: &[String]) -> anyhow::Result<()> {
    match second {
        None | Some("status") => {
            let job_id = args.get(2).map(String::as_str);
            let status = api::library_audio_test_status(job_id).map_err(ctl_err)?;
            show!(status);
        }
        Some("analyze") => {
            let request = parse_analyze(args.get(2..).unwrap_or(&[]))?;
            let initial = api::library_audio_test_analyze(&request).map_err(ctl_err)?;
            let status = wait_for_status(Some(initial))?;
            if status.cancelled {
                return Err(anyhow::anyhow!("音频测试已取消"));
            }
            if let Some(error) = status.last_error {
                return Err(anyhow::anyhow!(error));
            }
            let report_id = status
                .report_id
                .ok_or_else(|| anyhow::anyhow!("音频测试完成但没有报告 ID"))?;
            let page = api::library_audio_test_result(
                &report_id,
                0,
                v1vid_core::audio_test::AUDIO_TEST_DEFAULT_PAGE_LIMIT,
            )
            .map_err(ctl_err)?;
            let next = page.next_cursor;
            show!(page);
            if let Some(next_cursor) = next {
                eprintln!(
                    "更多结果: v1vid ctl audio-test result --report-id {report_id} --cursor {next_cursor} --limit {}",
                    v1vid_core::audio_test::AUDIO_TEST_MAX_PAGE_LIMIT
                );
            }
        }
        Some("result") => {
            let mut report_id: Option<String> = None;
            let mut cursor = 0usize;
            let mut limit = v1vid_core::audio_test::AUDIO_TEST_DEFAULT_PAGE_LIMIT;
            let mut index = 2usize;
            while index < args.len() {
                match args[index].as_str() {
                    "--report-id" => {
                        report_id = Some(
                            args.get(index + 1)
                                .ok_or_else(|| anyhow::anyhow!("--report-id needs a value"))?
                                .clone(),
                        );
                        index += 1;
                    }
                    "--cursor" => {
                        cursor = parse_usize(args.get(index + 1), "--cursor")?;
                        index += 1;
                    }
                    "--limit" => {
                        limit = parse_usize(args.get(index + 1), "--limit")?;
                        index += 1;
                    }
                    other if !other.starts_with('-') && report_id.is_none() => {
                        report_id = Some(other.to_string());
                    }
                    other => {
                        return Err(anyhow::anyhow!("unknown audio-test result option: {other}"));
                    }
                }
                index += 1;
            }
            let report_id = match report_id {
                Some(id) => id,
                None => current_report_id()?,
            };
            let page =
                api::library_audio_test_result(&report_id, cursor, limit).map_err(ctl_err)?;
            show!(page);
        }
        Some("detail") | Some("entry") => {
            let mut report_id: Option<String> = None;
            let mut entry_id: Option<String> = None;
            let mut index = 2usize;
            while index < args.len() {
                match args[index].as_str() {
                    "--report-id" => {
                        report_id = Some(
                            args.get(index + 1)
                                .ok_or_else(|| anyhow::anyhow!("--report-id needs a value"))?
                                .clone(),
                        );
                        index += 1;
                    }
                    "--entry-id" => {
                        entry_id = Some(
                            args.get(index + 1)
                                .ok_or_else(|| anyhow::anyhow!("--entry-id needs a value"))?
                                .clone(),
                        );
                        index += 1;
                    }
                    other if !other.starts_with('-') && entry_id.is_none() => {
                        entry_id = Some(other.to_string());
                    }
                    other => {
                        return Err(anyhow::anyhow!("unknown audio-test detail option: {other}"));
                    }
                }
                index += 1;
            }
            let entry_id = entry_id.ok_or_else(|| {
                anyhow::anyhow!("usage: v1vid ctl audio-test detail <entry-id> [--report-id <id>]")
            })?;
            let report_id = match report_id {
                Some(id) => id,
                None => current_report_id()?,
            };
            let entry = api::library_audio_test_detail(&report_id, &entry_id).map_err(ctl_err)?;
            show!(entry);
        }
        Some("cancel") => {
            let job_id = match args.get(2) {
                Some(job_id) => job_id.clone(),
                None => {
                    let status = api::library_audio_test_status(None).map_err(ctl_err)?;
                    status
                        .job_id
                        .ok_or_else(|| anyhow::anyhow!("没有可取消的音频测试任务"))?
                }
            };
            let status = api::library_audio_test_cancel(&job_id).map_err(ctl_err)?;
            show!(status);
        }
        _ => {
            return Err(anyhow::anyhow!(
                "usage: v1vid ctl audio-test [analyze <path>...|--high-rate|--all [--quick|--full]|status [job-id]|result [--report-id id] [--cursor n] [--limit n]|detail <entry-id> [--report-id id]|cancel [job-id]]"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analyze_parses_quick_and_full_modes() {
        let quick = parse_analyze(&["/music/a.flac".into(), "--quick".into()]).unwrap();
        assert_eq!(quick.mode, v1vid_core::api::AudioTestMode::Quick);
        assert_eq!(quick.paths, vec!["/music/a.flac".to_string()]);
        let full = parse_analyze(&["--high-rate".into(), "--mode".into(), "full".into()]).unwrap();
        assert_eq!(full.mode, v1vid_core::api::AudioTestMode::Full);
        assert_eq!(full.scope, v1vid_core::api::AudioTestScope::HighRate);
        assert!(parse_analyze(&["--mode".into(), "bogus".into()]).is_err());
    }
}
