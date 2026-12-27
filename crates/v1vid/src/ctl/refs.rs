//! Album-reference diagnostics and explicit removal commands.

use super::args::show;
use super::*;

#[derive(Debug, PartialEq, Eq)]
enum RemoveTarget {
    Id(String),
    Path(String),
}

#[derive(Debug, PartialEq, Eq)]
struct RemoveArgs {
    target: RemoveTarget,
    confirm: bool,
}

fn select_target(current: &mut Option<RemoveTarget>, next: RemoveTarget) -> anyhow::Result<()> {
    if current.is_some() {
        return Err(anyhow::anyhow!(
            "refs remove 只需要一个目标（引用 id 或虚拟路径）"
        ));
    }
    *current = Some(next);
    Ok(())
}

fn parse_remove_args(args: &[String]) -> anyhow::Result<RemoveArgs> {
    let mut target: Option<RemoveTarget> = None;
    let mut confirm = false;
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--confirm" => confirm = true,
            "--id" => {
                let value = args
                    .get(index + 1)
                    .filter(|value| !value.starts_with("--"))
                    .ok_or_else(|| anyhow::anyhow!("--id 需要引用 id"))?;
                select_target(&mut target, RemoveTarget::Id(value.clone()))?;
                index += 1;
            }
            "--path" => {
                let value = args
                    .get(index + 1)
                    .filter(|value| !value.starts_with("--"))
                    .ok_or_else(|| anyhow::anyhow!("--path 需要虚拟曲目路径"))?;
                select_target(&mut target, RemoveTarget::Path(value.clone()))?;
                index += 1;
            }
            other if other.starts_with("--") => {
                return Err(anyhow::anyhow!("unknown refs remove option: {other}"));
            }
            positional => {
                let target_value = if positional.len() == 32
                    && positional.bytes().all(|byte| byte.is_ascii_hexdigit())
                {
                    RemoveTarget::Id(positional.to_ascii_lowercase())
                } else {
                    RemoveTarget::Path(positional.to_string())
                };
                select_target(&mut target, target_value)?;
            }
        }
        index += 1;
    }
    if !confirm {
        return Err(anyhow::anyhow!(
            "refs remove 需要显式 --confirm（仅删除清单条目与虚拟曲目，不删除音频文件）"
        ));
    }
    let target = target
        .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl refs remove <id|path> --confirm"))?;
    Ok(RemoveArgs { target, confirm })
}

pub(super) fn run(second: Option<&str>, args: &[String]) -> anyhow::Result<()> {
    match second {
        None | Some("list") => {
            let list = api::library_refs_list().map_err(ctl_err)?;
            show!(list);
            Ok(())
        }
        Some("verify") => {
            let report = api::library_refs_verify().map_err(ctl_err)?;
            let problems = report.problems;
            show!(report);
            if problems > 0 {
                Err(anyhow::anyhow!(
                    "发现 {problems} 个专辑引用问题，请查看上方报告并处理"
                ))
            } else {
                Ok(())
            }
        }
        Some("remove") => {
            let remove = parse_remove_args(args.get(2..).unwrap_or(&[]))?;
            let result = match remove.target {
                RemoveTarget::Id(id) => api::library_refs_remove(Some(&id), None, remove.confirm),
                RemoveTarget::Path(path) => {
                    api::library_refs_remove(None, Some(&path), remove.confirm)
                }
            }
            .map_err(ctl_err)?;
            show!(result);
            Ok(())
        }
        Some(other) => Err(anyhow::anyhow!(
            "unknown refs action: {other} (expected list|verify|remove)"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn remove_accepts_positional_id_or_path_and_requires_confirm() {
        let hex = "0123456789abcdef0123456789abcdef";
        let parsed = parse_remove_args(&strings(&[hex, "--confirm"])).unwrap();
        assert_eq!(
            parsed,
            RemoveArgs {
                target: RemoveTarget::Id(hex.into()),
                confirm: true,
            }
        );
        let parsed =
            parse_remove_args(&strings(&["--path", "/music/Album/02.flac", "--confirm"])).unwrap();
        assert_eq!(
            parsed,
            RemoveArgs {
                target: RemoveTarget::Path("/music/Album/02.flac".into()),
                confirm: true,
            }
        );
        let parsed = parse_remove_args(&strings(&["/music/Album/02.flac", "--confirm"])).unwrap();
        assert_eq!(
            parsed,
            RemoveArgs {
                target: RemoveTarget::Path("/music/Album/02.flac".into()),
                confirm: true,
            }
        );
        assert!(parse_remove_args(&strings(&[hex])).is_err());
        assert!(parse_remove_args(&strings(&["--confirm"])).is_err());
        assert!(
            parse_remove_args(&strings(&[
                "--id",
                hex,
                "--path",
                "/music/Album/02.flac",
                "--confirm"
            ]))
            .is_err()
        );
        assert!(parse_remove_args(&strings(&["--bogus", "--confirm"])).is_err());
    }
}
