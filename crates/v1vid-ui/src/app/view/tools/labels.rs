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

pub(super) fn slim_journal_state_label(journal: &SlimJournalSummary) -> &'static str {
    match journal.state.as_str() {
        "applied" => "已移入隔离区（可回滚）",
        "rolled_back" => "已回滚",
        "applying" => "移出未完成（待恢复）",
        "rolling_back" => "回滚中",
        _ => "状态未知",
    }
}

pub(super) fn slim_kind_label(kind: SlimKind) -> &'static str {
    match kind {
        SlimKind::ExactFile => "完全相同",
        SlimKind::AudioIdentical => "解码 PCM 相同",
        SlimKind::SameSongVariant => "同曲不同音质",
        SlimKind::CrossAlbum => "跨专辑重复",
        SlimKind::Hardlink => "硬链接（不占额外空间）",
        SlimKind::Review => "需人工复核",
    }
}

pub(super) fn slim_confidence_label(confidence: SlimConfidence) -> &'static str {
    match confidence {
        SlimConfidence::Strong => "强",
        SlimConfidence::Medium => "中",
        SlimConfidence::Low => "低",
    }
}

pub(super) fn slim_stage_label(status: &SlimStatus) -> &'static str {
    match status.operation.as_deref() {
        Some("analyze") => match status.stage.as_deref() {
            Some("snapshot") => "扫描曲库",
            Some("hash") => "文件强哈希",
            Some("pcm") => "无损 PCM 哈希",
            Some("fingerprint") => "音频指纹",
            Some("compare") => "聚类比较",
            _ => "只读分析",
        },
        Some("apply") => match status.stage.as_deref() {
            Some("applied") => "移出完成",
            _ => "移出到隔离区",
        },
        Some("rollback") => match status.stage.as_deref() {
            Some("rolled_back") => "回滚完成",
            _ => "回滚文件与曲库",
        },
        Some("purge") => match status.stage.as_deref() {
            Some("purged") => "清空隔离区完成",
            _ => "永久删除隔离文件",
        },
        Some("recovery") => "恢复未完成日志",
        _ => "准备中",
    }
}

pub(super) fn slim_quarantine_state_label(operation: &SlimQuarantineOperation) -> &'static str {
    match operation.state.as_str() {
        "applied" => "隔离中（可回滚/可清空）",
        "purging" => "清空中（待恢复/重试）",
        "purged" => "已永久清空（不可回滚）",
        "rolled_back" => "已回滚",
        "applying" => "移出未完成",
        "rolling_back" => "回滚中",
        _ => "状态未知",
    }
}

pub(super) fn slim_quarantine_entry_status_label(status: &str) -> &'static str {
    match status {
        "present" => "完整",
        "missing" => "缺失",
        "size_changed" => "大小已变",
        "not_regular" => "非普通文件",
        "unreadable" => "不可读",
        "purged" => "已清空",
        _ => "未知",
    }
}

pub(super) fn slim_entry_quality(entry: &SlimEntry) -> String {
    let mut parts = Vec::new();
    if !entry.quality_label.trim().is_empty() {
        parts.push(entry.quality_label.clone());
    } else {
        if let Some(codec) = entry.codec.as_deref() {
            parts.push(codec.to_string());
        }
        if let Some(bitrate) = entry.bitrate {
            parts.push(format!("{bitrate} kbps"));
        }
        if let Some(rate) = entry.sample_rate {
            parts.push(format!("{} kHz", rate / 1000));
        }
    }
    if let Some(ceiling) = entry.spectral_ceiling_khz {
        parts.push(format!("频谱上限约 {ceiling:.1} kHz"));
    }
    parts.join(" · ")
}
