//! Formatting and state labels shared by tool cards.

use super::*;

pub(super) fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let value = bytes as f64;
    if value >= GIB {
        format!("{:.2} GiB", value / GIB)
    } else if value >= MIB {
        format!("{:.1} MiB", value / MIB)
    } else if value >= KIB {
        format!("{:.1} KiB", value / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub(super) fn metadata_journal_state_label(journal: &MetadataJournalSummary) -> &'static str {
    match journal.state.as_str() {
        "applied" if journal.failed > 0 => "部分失败（已写入文件保留）",
        "applied" => "已写入",
        "rolled_back" => "已回滚",
        "applying" => "未完成",
        "rolling_back" => "回滚中",
        _ => "未知",
    }
}

pub(super) fn metadata_failure_lines(journal: &MetadataJournalSummary) -> Vec<String> {
    let mut lines: Vec<String> = journal
        .failures
        .iter()
        .take(5)
        .map(|failure| format!("失败文件：{} — {}", failure.path, failure.error))
        .collect();
    let hidden = journal.failures.len().saturating_sub(lines.len());
    if hidden > 0 {
        lines.push(format!(
            "…另有 {hidden} 个失败文件，完整记录见元数据日志 {}",
            journal.id
        ));
    }
    lines
}

pub(super) fn metadata_readonly_fields(file: &MetadataFilePlan) -> String {
    file.changes
        .iter()
        .map(|change| change.field.as_str())
        .collect::<Vec<_>>()
        .join("/")
}

pub(super) fn metadata_inventory_readonly_lines(inventory: &MetadataInventory) -> Vec<String> {
    let folders: Vec<&v1vid_core::api::MetadataInventoryFolder> = inventory
        .folders_detail
        .iter()
        .filter(|folder| !folder.writable)
        .collect();
    let mut lines: Vec<String> = folders
        .iter()
        .take(5)
        .map(|folder| {
            let reason = folder
                .skip_reason
                .as_deref()
                .unwrap_or("没有可写格式（仅显示缺失项）");
            format!(
                "只读预览：{} · {} 个文件 · 缺标题 {} / 艺术家 {} / 专辑 {} / 封面 {} · {reason}",
                folder.folder,
                folder.files,
                folder.missing.title,
                folder.missing.artist,
                folder.missing.album,
                folder.missing.cover,
            )
        })
        .collect();
    let hidden = folders.len().saturating_sub(lines.len());
    if hidden > 0 {
        lines.push(format!(
            "…另有 {hidden} 个只读预览目录（可用 `v1vid ctl metadata plan` 查看全部）"
        ));
    }
    lines
}

pub(super) fn metadata_readonly_plan_lines(plan: &MetadataPlan) -> Vec<String> {
    let files: Vec<&MetadataFilePlan> = plan
        .entries
        .iter()
        .flat_map(|entry| entry.files.iter())
        .filter(|file| !file.writable && (!file.changes.is_empty() || file.cover.is_some()))
        .collect();
    let mut lines: Vec<String> = files
        .iter()
        .take(5)
        .map(|file| {
            let fields = metadata_readonly_fields(file);
            let reason = file
                .warnings
                .first()
                .map(String::as_str)
                .unwrap_or("不写入音频标签");
            let missing = if fields.is_empty() {
                "封面".to_string()
            } else if file.cover.is_some() {
                format!("{fields}/封面")
            } else {
                fields
            };
            format!(
                "仅预览（不写）：{} [{}] · 缺 {} · {reason}",
                file.path, file.format, missing
            )
        })
        .collect();
    let hidden = files.len().saturating_sub(lines.len());
    if hidden > 0 {
        lines.push(format!(
            "…另有 {hidden} 个不可写文件仅预览，完整清单见 `v1vid ctl metadata plan`"
        ));
    }
    lines
}

pub(super) fn journal_state_label(journal: &OrganizeJournalSummary) -> &'static str {
    match journal.state.as_str() {
        "applied" => "已移动",
        "rolled_back" => "已回滚",
        "applying" => "未完成",
        "rolling_back" => "回滚中",
        _ => "状态未知",
    }
}
