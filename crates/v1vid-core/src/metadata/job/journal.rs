//! Metadata journal construction, sidecar temp writes and cleanup helpers.

use super::*;

pub(super) fn journal_from_plan(id: &str, plan: &BuiltMetadataPlan) -> MetadataJournal {
    let mut files = Vec::new();
    for folder in &plan.folders {
        for file in &folder.files {
            files.push(MetadataJournalFile {
                path: file.path.clone(),
                kind: "audio".into(),
                format: file.format.clone(),
                state: "planned".into(),
                before_size: Some(file.before_size),
                before_mtime: Some(file.before_mtime),
                before_hash: Some(file.before_hash.clone()),
                after_size: None,
                after_mtime: None,
                after_hash: None,
                changes: file
                    .changes
                    .iter()
                    .map(|change| JournalFieldChange {
                        field: change.field,
                        old: change.old.clone(),
                        old_total: change.old_total.clone(),
                        new: change.new.clone(),
                        overwrite: change.overwrite,
                    })
                    .collect(),
                cover_added: file.cover.is_some(),
                cover_hash: file.cover.as_ref().map(|cover| cover.hash.clone()),
                error: None,
                warnings: Vec::new(),
            });
        }
        if let Some(sidecar) = &folder.sidecar {
            files.push(MetadataJournalFile {
                path: sidecar.path.clone(),
                kind: "sidecar".into(),
                format: "jpg".into(),
                state: "planned".into(),
                before_size: None,
                before_mtime: None,
                before_hash: None,
                after_size: None,
                after_mtime: None,
                after_hash: Some(sidecar.hash.clone()),
                changes: Vec::new(),
                cover_added: true,
                cover_hash: Some(sidecar.hash.clone()),
                error: None,
                warnings: Vec::new(),
            });
        }
    }
    let now = now_secs();
    MetadataJournal {
        format: String::new(),
        version: 0,
        checksum: String::new(),
        id: id.to_string(),
        created_at: now,
        updated_at: now,
        state: "applying".into(),
        phase: Some("prepared".into()),
        files,
        error: None,
        warnings: Vec::new(),
    }
}

pub(super) fn find_sidecar<'a>(
    plan: &'a BuiltMetadataPlan,
    path: &str,
) -> Option<&'a PlannedSidecar> {
    plan.folders
        .iter()
        .filter_map(|folder| folder.sidecar.as_ref())
        .find(|sidecar| sidecar.path == path)
}

pub(super) fn cleanup_temp(journal: &MetadataJournal) {
    for (index, file) in journal.files.iter().enumerate() {
        let path = Path::new(&file.path);
        let temp = match file.kind.as_str() {
            "audio" => temp_file_for(path, &journal.id, index),
            "sidecar" => temp_sibling(path, &format!("{}-{index}", journal.id)),
            _ => continue,
        };
        let _ = fs::remove_file(temp);
    }
}

pub(super) fn write_sidecar_temp(
    target: &Path,
    temp: &Path,
    bytes: &[u8],
    expected_hash: &str,
) -> Result<()> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| {
        Error::Other(format!("创建封面目录失败（{}）：{error}", parent.display()))
    })?;
    let _ = fs::remove_file(temp);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)
        .map_err(|error| {
            Error::Other(format!(
                "创建封面临时文件失败（{}）：{error}",
                temp.display()
            ))
        })?;
    file.write_all(bytes).map_err(|error| {
        Error::Other(format!(
            "写入封面临时文件失败（{}，{} 字节）：{error}",
            temp.display(),
            bytes.len()
        ))
    })?;
    file.sync_all().map_err(|error| {
        Error::Other(format!(
            "同步封面临时文件失败（{}）：{error}",
            temp.display()
        ))
    })?;
    let actual_hash = hash_file(temp).map_err(|error| {
        Error::Other(format!(
            "计算封面临时文件哈希失败（{}）：{error}",
            temp.display()
        ))
    })?;
    if actual_hash != expected_hash {
        return Err(Error::Other(format!(
            "封面内容校验不一致：{} 字节写入后哈希 {actual_hash}，计划哈希 {expected_hash}（临时文件 {}）",
            bytes.len(),
            temp.display()
        )));
    }
    Ok(())
}
