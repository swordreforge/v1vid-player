//! Vocal classification commands.

use super::args::show;
use super::*;

pub(super) fn run(second: Option<&str>, args: &[String]) -> anyhow::Result<()> {
    match second {
        None | Some("snapshot") => {
            let snapshot = api::library_vocal_snapshot().map_err(ctl_err)?;
            show!(snapshot);
        }
        Some("status") => {
            let status = api::library_vocal_status().map_err(ctl_err)?;
            show!(status);
        }
        Some("cancel") => {
            let status = api::library_vocal_cancel().map_err(ctl_err)?;
            show!(status);
        }
        Some("set") => {
            let path = args.get(2).ok_or_else(|| {
                anyhow::anyhow!("usage: v1vid ctl vocal set <path> vocal|instrumental|unknown")
            })?;
            let class_value = args.get(3).ok_or_else(|| {
                anyhow::anyhow!("usage: v1vid ctl vocal set <path> vocal|instrumental|unknown")
            })?;
            let class = VocalClass::parse(class_value).ok_or_else(|| {
                anyhow::anyhow!(
                    "unknown vocal class: {class_value} (expected vocal, instrumental or unknown)"
                )
            })?;
            api::library_vocal_set(path, class).map_err(ctl_err)?;
            show!(json!({ "ok": true, "path": path, "class": class.as_str() }));
        }
        Some("analyze") => {
            let force = args.get(2).is_some_and(|value| value == "force");
            api::library_vocal_analyze(force).map_err(ctl_err)?;
            let mut last_done = 0usize;
            loop {
                let status = api::library_vocal_status().map_err(ctl_err)?;
                if status.done != last_done {
                    eprintln!("vocal {}/{}", status.done, status.total);
                    last_done = status.done;
                }
                if !status.running {
                    show!(status);
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        _ => {
            return Err(anyhow::anyhow!(
                "usage: v1vid ctl vocal [snapshot|analyze [force]|status|cancel|set <path> vocal|instrumental|unknown]"
            ));
        }
    }
    Ok(())
}
