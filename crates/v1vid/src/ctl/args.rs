//! Shared CLI output and argument parsing helpers.

pub(super) fn ctl_err(error: v1vid_core::Error) -> anyhow::Error {
    anyhow::anyhow!(error.to_string())
}

pub(super) fn parse_usize_arg(value: Option<&String>, name: &str) -> anyhow::Result<usize> {
    value
        .ok_or_else(|| anyhow::anyhow!("missing {name}"))?
        .parse()
        .map_err(|error| anyhow::anyhow!("invalid {name}: {error}"))
}

pub(super) fn parse_f32_arg(value: Option<&String>, name: &str) -> anyhow::Result<f32> {
    value
        .ok_or_else(|| anyhow::anyhow!("missing {name}"))?
        .parse()
        .map_err(|error| anyhow::anyhow!("invalid {name}: {error}"))
}

macro_rules! show {
    ($value:expr) => {
        println!("{}", serde_json::to_string_pretty(&$value)?);
    };
}
pub(super) use show;
