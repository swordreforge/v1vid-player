//! Library analysis commands.

use super::args::show;
use super::*;

pub(super) fn analyze(second: Option<&str>) -> anyhow::Result<()> {
    if second == Some("status") {
        let status = api::library_analyze_status().map_err(ctl_err)?;
        show!(status);
        return Ok(());
    }

    let force = second == Some("force");
    api::library_analyze(force).map_err(ctl_err)?;
    let mut last_done = 0usize;

    loop {
        let status = api::library_analyze_status().map_err(ctl_err)?;

        if status.done != last_done {
            eprintln!("analyze {}/{}", status.done, status.total);
            last_done = status.done;
        }

        if !status.running {
            show!(status);
            break;
        }

        std::thread::sleep(Duration::from_millis(250));
    }

    Ok(())
}
