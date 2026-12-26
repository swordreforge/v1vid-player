//! Container tag writing and cover embedding on a temp copy.
//!
//! The caller creates the temp copy, asks this module to edit it, then
//! atomically replaces the original after the journal checkpoint. The original
//! file is never edited in place.

use std::fs::{self, OpenOptions};
use std::path::Path;

use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::tag::{ItemKey, ItemValue, Tag, TagExt, TagItem};

use crate::api::dto::MetadataField;
use crate::error::{Error, Result};
use crate::metadata::plan::{PlannedCover, image_mime};
use crate::metadata::probe::{RawTags, is_writable_format, probe_file};
use crate::metadata::util::{copy_to_temp, hash_file};

#[derive(Debug, Clone)]
pub(crate) struct TagEdit {
    pub field: MetadataField,
    pub value: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct PreparedFile {
    pub size: u64,
    pub mtime: i64,
    pub hash: String,
}

fn key_for(field: MetadataField) -> Option<ItemKey> {
    Some(match field {
        MetadataField::Title => ItemKey::TrackTitle,
        MetadataField::Artist => ItemKey::TrackArtist,
        MetadataField::Album => ItemKey::AlbumTitle,
        MetadataField::AlbumArtist => ItemKey::AlbumArtist,
        MetadataField::TrackNo => ItemKey::TrackNumber,
        MetadataField::DiscNo => ItemKey::DiscNumber,
        MetadataField::Year => ItemKey::RecordingDate,
        MetadataField::Genre => ItemKey::Genre,
        MetadataField::Cover => return None,
    })
}

fn set_pair(tag: &mut Tag, number_key: ItemKey, total_key: ItemKey, value: &str) {
    let (number, total) = pair_parts(value);
    if number.is_empty() {
        tag.remove_key(number_key);
    } else {
        tag.insert_text(number_key, number.to_string());
    }
    // Writing only a number keeps an existing total (e.g. filling a missing
    // TRACKNUMBER must not drop TRACKTOTAL=12). An explicit `n/total` still
    // replaces the total, and a leading `/<total>` only restores the total.
    if let Some(total) = total {
        tag.insert_text(total_key, total.to_string());
    }
}

fn apply_edit(tag: &mut Tag, edit: &TagEdit) {
    match edit.field {
        MetadataField::Cover => {}
        MetadataField::TrackNo => match edit.value.as_deref() {
            Some(value) if !value.trim().is_empty() => {
                set_pair(tag, ItemKey::TrackNumber, ItemKey::TrackTotal, value)
            }
            _ => {
                tag.remove_key(ItemKey::TrackNumber);
                tag.remove_key(ItemKey::TrackTotal);
            }
        },
        MetadataField::DiscNo => match edit.value.as_deref() {
            Some(value) if !value.trim().is_empty() => {
                set_pair(tag, ItemKey::DiscNumber, ItemKey::DiscTotal, value)
            }
            _ => {
                tag.remove_key(ItemKey::DiscNumber);
                tag.remove_key(ItemKey::DiscTotal);
            }
        },
        MetadataField::Year => {
            tag.remove_key(ItemKey::Year);
            match edit
                .value
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                Some(value) => {
                    tag.insert_text(ItemKey::RecordingDate, value.to_string());
                }
                None => tag.remove_key(ItemKey::RecordingDate),
            }
        }
        field => {
            let Some(key) = key_for(field) else {
                return;
            };
            match edit
                .value
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                Some(value) => {
                    tag.remove_key(key);
                    tag.insert_text(key, value.to_string());
                }
                None => tag.remove_key(key),
            }
        }
    }
}

fn picture(mime: &str, bytes: &[u8]) -> Result<Picture> {
    let mime_type = match mime {
        "image/jpeg" | "image/jpg" => MimeType::Jpeg,
        "image/png" => MimeType::Png,
        _ => {
            return Err(Error::Tag(format!("不支持的封面类型: {mime}")));
        }
    };
    Ok(Picture::unchecked(bytes.to_vec())
        .pic_type(PictureType::CoverFront)
        .mime_type(mime_type)
        .description("Front Cover")
        .build())
}

fn pair_parts(value: &str) -> (&str, Option<&str>) {
    let mut parts = value.trim().splitn(2, '/');
    let number = parts.next().unwrap_or("").trim();
    let total = parts.next().map(str::trim).filter(|part| !part.is_empty());
    (number, total)
}

fn matches_pair(tags: &RawTags, field: MetadataField, current: &str, expected: &str) -> bool {
    let (actual_number, current_total) = pair_parts(current);
    let actual_total = current_total.or_else(|| tags.field_total(field));
    let (expected_number, expected_total) = pair_parts(expected);
    // A write without an explicit total preserves an existing total tag, so
    // only the number participates in verification in that case.
    match expected_total {
        Some(total) => actual_number == expected_number && actual_total == Some(total),
        None => actual_number == expected_number,
    }
}

fn verify_edit(tags: &RawTags, edit: &TagEdit) -> bool {
    if edit.field == MetadataField::Cover {
        return true;
    }
    let current = tags.field(edit.field).unwrap_or("").trim();
    match edit
        .value
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        Some(value) if matches!(edit.field, MetadataField::TrackNo | MetadataField::DiscNo) => {
            matches_pair(tags, edit.field, current, value)
        }
        Some(value) => current == value,
        None => current.is_empty(),
    }
}

/// Prepares a rewritten temp file without touching the original.
pub(crate) fn prepare_rewrite(
    source: &Path,
    temp: &Path,
    format: &str,
    edits: &[TagEdit],
    cover: Option<&PlannedCover>,
    remove_pictures: bool,
) -> Result<PreparedFile> {
    if !is_writable_format(format) {
        return Err(Error::Tag(format!(
            "不支持写入的格式（{format}）：{}",
            source.display()
        )));
    }
    let metadata = fs::symlink_metadata(source).map_err(|error| {
        Error::Tag(format!(
            "读取源文件属性失败（{}）：{error}",
            source.display()
        ))
    })?;
    if metadata.file_type().is_symlink() {
        return Err(Error::Tag(format!(
            "不支持写入符号链接：{}",
            source.display()
        )));
    }
    copy_to_temp(source, temp).map_err(|error| {
        Error::Tag(format!(
            "创建临时副本失败（{} -> {}）：{error}",
            source.display(),
            temp.display()
        ))
    })?;

    let tagged = lofty::read_from_path(temp).map_err(|error| {
        Error::Tag(format!(
            "读取临时副本标签失败（{}，格式 {format}）：{error}",
            temp.display()
        ))
    })?;
    let tag_type = tagged.primary_tag_type();
    // Edit the primary tag type for the container. Falling back to an
    // arbitrary first tag (e.g. RIFF INFO in a WAV or APEv2/ID3v1 in MP3)
    // drops fields that tag type cannot represent (album_artist), and adding
    // a new primary tag without copying the legacy tag's fields would make
    // the scanner/probe suddenly lose title/artist/album.
    let mut tag = if let Some(primary) = tagged.primary_tag() {
        primary.clone()
    } else {
        let mut fresh = Tag::new(tag_type);
        if let Some(existing) = tagged.first_tag() {
            for item in existing.items() {
                if let Some(text) = item.value().text() {
                    let _ = fresh.push(TagItem::new(item.key(), ItemValue::Text(text.to_string())));
                }
            }
            for picture in existing.pictures() {
                fresh.push_picture(picture.clone());
            }
        }
        fresh
    };
    for edit in edits {
        apply_edit(&mut tag, edit);
    }
    if remove_pictures {
        while !tag.pictures().is_empty() {
            tag.remove_picture(0);
        }
    }
    if let Some(cover) = cover {
        if image_mime(&cover.bytes).is_none() {
            return Err(Error::Tag(format!(
                "封面不是 JPEG/PNG（{} 字节，来源 {}）：{}",
                cover.bytes.len(),
                cover.source,
                source.display()
            )));
        }
        tag.push_picture(picture(&cover.mime, &cover.bytes)?);
    }
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(temp)
        .map_err(|error| {
            Error::Tag(format!(
                "以读写方式打开临时副本失败（{}）：{error}",
                temp.display()
            ))
        })?;
    tag.save_to_path(temp, WriteOptions::default())
        .map_err(|error| {
            Error::Tag(format!(
                "写入标签失败（{}，格式 {format}，主标签 {tag_type:?}，修改 {} 项）：{error}",
                source.display(),
                edits.len()
            ))
        })?;
    // Windows FlushFileBuffers needs a writable handle; a read-only
    // `File::open` handle fails sync_all with ERROR_ACCESS_DENIED there.
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(temp)
        .map_err(|error| {
            Error::Tag(format!(
                "重新打开临时副本失败（{}）：{error}",
                temp.display()
            ))
        })?;
    file.sync_all().map_err(|error| {
        Error::Tag(format!(
            "同步临时副本到磁盘失败（{}）：{error}",
            temp.display()
        ))
    })?;
    let metadata = fs::metadata(temp).map_err(|error| {
        Error::Tag(format!(
            "读取临时副本属性失败（{}）：{error}",
            temp.display()
        ))
    })?;
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let proof = probe_file(temp).map_err(|error| {
        Error::Tag(format!(
            "写后重新探测文件失败（{}，格式 {format}）：{error}",
            temp.display()
        ))
    })?;
    if !proof.readable {
        return Err(Error::Tag(format!(
            "写入后的临时副本无法重新读取（{}，格式 {format}）",
            temp.display()
        )));
    }
    for edit in edits {
        if !verify_edit(&proof.tags, edit) {
            return Err(Error::Tag(format!(
                "写入校验失败（{}，字段 {}）：当前 {:?}，期望 {:?}",
                source.display(),
                edit.field.as_str(),
                proof.tags.field(edit.field),
                edit.value
            )));
        }
    }
    if cover.is_some() && !proof.has_cover {
        return Err(Error::Tag(format!(
            "写入后未检测到内嵌封面（{}，格式 {format}）",
            source.display()
        )));
    }
    let hash = hash_file(temp).map_err(|error| {
        Error::Tag(format!(
            "计算写入后文件哈希失败（{}）：{error}",
            temp.display()
        ))
    })?;
    Ok(PreparedFile {
        size: metadata.len(),
        mtime,
        hash,
    })
}

/// Check that the file still matches the plan's pre-write values.
pub(crate) fn check_unchanged(
    path: &Path,
    before_size: u64,
    before_mtime: i64,
    before_hash: &str,
    changes: &[crate::api::dto::MetadataFieldChange],
) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Err(Error::Other("目标文件是符号链接，已跳过".into()));
    }
    if metadata.len() != before_size {
        return Err(Error::Other("文件大小已变化，请重新预览".into()));
    }
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    if mtime != before_mtime {
        return Err(Error::Other("文件修改时间已变化，请重新预览".into()));
    }
    if !before_hash.is_empty() && hash_file(path)? != before_hash {
        return Err(Error::Other("文件内容已变化，请重新预览".into()));
    }
    let proof = probe_file(path)?;
    for change in changes {
        if change.field == MetadataField::Cover {
            continue;
        }
        let current = proof
            .tags
            .field(change.field)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        if current != change.old {
            return Err(Error::Other(format!(
                "字段 {} 已被修改，请重新预览",
                change.field.as_str()
            )));
        }
    }
    Ok(())
}

/// Rewrites only the Album tag on a temp copy, verifying the read-back value.
/// Used by organizer split to actually embed the `(Instrumental)` suffix.
pub(crate) fn rewrite_album_tag(
    path: &Path,
    temp: &Path,
    format: &str,
    album: Option<&str>,
) -> Result<PreparedFile> {
    let edits = [TagEdit {
        field: MetadataField::Album,
        value: album.map(str::to_string),
    }];
    prepare_rewrite(path, temp, format, &edits, None, false)
}

/// Applies plan edits on a temp file and verifies old values first.
pub(crate) fn prepare_planned_rewrite(
    path: &Path,
    temp: &Path,
    file: &crate::metadata::plan::PlannedFile,
) -> Result<PreparedFile> {
    check_unchanged(
        path,
        file.before_size,
        file.before_mtime,
        &file.before_hash,
        &file.changes,
    )?;
    let edits: Vec<TagEdit> = file
        .changes
        .iter()
        .map(|change| TagEdit {
            field: change.field,
            value: Some(change.new.clone()),
        })
        .collect();
    prepare_rewrite(path, temp, &file.format, &edits, file.cover.as_ref(), false)
}

/// Restores old tag values after a confirmed apply. `cover_added` removes the
/// embedded picture only when the applied journal says one was added.
pub(crate) fn prepare_rollback_rewrite(
    path: &Path,
    temp: &Path,
    format: &str,
    changes: &[(MetadataField, Option<String>)],
    cover_added: bool,
) -> Result<PreparedFile> {
    let edits: Vec<TagEdit> = changes
        .iter()
        .map(|(field, value)| TagEdit {
            field: *field,
            value: value.clone(),
        })
        .collect();
    prepare_rewrite(path, temp, format, &edits, None, cover_added)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::dto::MetadataFieldChange;
    use crate::metadata::plan::PlannedCover;
    use crate::metadata::util::hash_bytes;
    use std::path::PathBuf;

    fn temp_base(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "v1vid-metadata-write-{}-{}-{}",
            std::process::id(),
            name,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        base
    }

    fn write_wav(path: &Path) {
        let sample_rate = 8000u32;
        let data_len = sample_rate * 2;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(bytes.len() + data_len as usize, 0);
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn missing_track_number_with_existing_total_writes_and_rolls_back_cleanly() {
        let base = temp_base("track-total");
        let path = base.join("song.flac");
        fs::write(&path, include_bytes!("../../tests/fixtures/tag_test.flac")).unwrap();
        // Reproduce the live failure shape: a track total tag exists while
        // the track number itself is missing from the imported file.
        {
            let tagged = lofty::read_from_path(&path).unwrap();
            let tag_type = tagged.primary_tag_type();
            let mut tag = tagged
                .primary_tag()
                .cloned()
                .unwrap_or_else(|| Tag::new(tag_type));
            tag.remove_key(ItemKey::TrackNumber);
            tag.insert_text(ItemKey::TrackTotal, "12".into());
            tag.save_to_path(&path, WriteOptions::default()).unwrap();
        }
        let before = probe_file(&path).unwrap();
        assert!(before.tags.track_no.is_none(), "{:?}", before.tags);
        let file = crate::metadata::plan::PlannedFile {
            path: path.to_string_lossy().into_owned(),
            format: "flac".into(),
            before_size: before.size,
            before_mtime: before.mtime,
            before_hash: hash_file(&path).unwrap(),
            changes: vec![MetadataFieldChange {
                field: MetadataField::TrackNo,
                old: None,
                old_total: None,
                new: "1".into(),
                overwrite: false,
            }],
            cover: None,
        };
        let temp = crate::metadata::util::temp_sibling(&path, "apply-total");
        prepare_planned_rewrite(&path, &temp, &file).unwrap();
        crate::metadata::util::replace_file(&temp, &path).unwrap();
        let proof = probe_file(&path).unwrap();
        assert_eq!(
            proof.tags.track_no.as_deref(),
            Some("1/12"),
            "{:?}",
            proof.tags
        );

        let restore = crate::metadata::util::temp_sibling(&path, "restore-total");
        prepare_rollback_rewrite(
            &path,
            &restore,
            "flac",
            &[(MetadataField::TrackNo, Some("/12".into()))],
            false,
        )
        .unwrap();
        crate::metadata::util::replace_file(&restore, &path).unwrap();
        let proof = probe_file(&path).unwrap();
        assert!(proof.tags.track_no.is_none(), "{:?}", proof.tags);
        assert_eq!(proof.tags.track_total.as_deref(), Some("12"));
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn supported_container_fixtures_keep_audio_decodable_after_rewrite() {
        let base = temp_base("containers");
        let png = include_bytes!("../../../../assets/icon/v1vid-16.png");
        let fixtures: &[(&str, &[u8])] = &[
            ("flac", include_bytes!("../../tests/fixtures/tag_test.flac")),
            ("mp3", include_bytes!("../../tests/fixtures/tag_test.mp3")),
            ("m4a", include_bytes!("../../tests/fixtures/tag_test.m4a")),
            (
                "opus",
                include_bytes!("../../tests/fixtures/opus_quad.opus"),
            ),
        ];
        for (format, bytes) in fixtures {
            let path = base.join(format!("song.{format}"));
            fs::write(&path, bytes).unwrap();
            let before_size = fs::metadata(&path).unwrap().len();
            let before_mtime = fs::metadata(&path)
                .unwrap()
                .modified()
                .unwrap()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            let before_hash = hash_file(&path).unwrap();
            let change = MetadataFieldChange {
                field: MetadataField::Title,
                old: None,
                old_total: None,
                new: format!("Title {format}"),
                overwrite: false,
            };
            let track_change = MetadataFieldChange {
                field: MetadataField::TrackNo,
                old: None,
                old_total: None,
                new: "3".into(),
                overwrite: false,
            };
            let album_artist_change = MetadataFieldChange {
                field: MetadataField::AlbumArtist,
                old: None,
                old_total: None,
                new: "Album Artist".into(),
                overwrite: false,
            };
            let cover = PlannedCover {
                bytes: png.to_vec(),
                mime: "image/png".into(),
                source: "test".into(),
                hash: hash_bytes(png),
            };
            let planned = crate::metadata::plan::PlannedFile {
                path: path.to_string_lossy().into_owned(),
                format: (*format).into(),
                before_size,
                before_mtime,
                before_hash: before_hash.clone(),
                changes: vec![change, track_change, album_artist_change],
                cover: Some(cover),
            };
            let temp = crate::metadata::util::temp_sibling(&path, &format!("test-{format}"));
            prepare_planned_rewrite(&path, &temp, &planned)
                .unwrap_or_else(|error| panic!("{format}: {error}"));
            crate::metadata::util::replace_file(&temp, &path).unwrap();
            let proof = probe_file(&path).unwrap();
            assert_eq!(
                proof.tags.title.as_deref(),
                Some(format!("Title {format}").as_str()),
                "{format}"
            );
            assert_eq!(proof.tags.track_no.as_deref(), Some("3"), "{format}");
            assert_eq!(
                proof.tags.album_artist.as_deref(),
                Some("Album Artist"),
                "{format}"
            );
            assert!(proof.has_cover, "{format}: cover missing");
            let mut reader = crate::decode::Reader::open(&path)
                .unwrap_or_else(|error| panic!("{format}: decode open: {error}"));
            let audio = reader
                .next_audio()
                .unwrap_or_else(|error| panic!("{format}: decode: {error}"));
            assert!(audio.is_some(), "{format}: no audio");

            let restore_temp =
                crate::metadata::util::temp_sibling(&path, &format!("restore-{format}"));
            prepare_rollback_rewrite(
                &path,
                &restore_temp,
                format,
                &[
                    (MetadataField::Title, None),
                    (MetadataField::TrackNo, None),
                    (MetadataField::AlbumArtist, None),
                ],
                true,
            )
            .unwrap_or_else(|error| panic!("{format}: rollback: {error}"));
            crate::metadata::util::replace_file(&restore_temp, &path).unwrap();
            let proof = probe_file(&path).unwrap();
            assert!(proof.tags.title.is_none(), "{format}: title not removed");
            assert!(proof.tags.track_no.is_none(), "{format}: track not removed");
            assert!(
                proof.tags.album_artist.is_none(),
                "{format}: album_artist not removed"
            );
            assert!(!proof.has_cover, "{format}: cover not removed");
            let _ = hash_file(&path).unwrap();
        }
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn writes_text_tags_and_cover_to_wav_temp_and_restores() {
        let base = temp_base("wav");
        let path = base.join("song.wav");
        write_wav(&path);
        let temp = base.join(".song.v1vid-meta-test.wav");
        let png = include_bytes!("../../../../assets/icon/v1vid-16.png");
        let cover = PlannedCover {
            bytes: png.to_vec(),
            mime: "image/png".into(),
            source: "test".into(),
            hash: hash_bytes(png),
        };
        let changes = vec![
            MetadataFieldChange {
                field: MetadataField::Title,
                old: None,
                old_total: None,
                new: "Title".into(),
                overwrite: false,
            },
            MetadataFieldChange {
                field: MetadataField::TrackNo,
                old: None,
                old_total: None,
                new: "3/12".into(),
                overwrite: false,
            },
        ];
        let file = crate::metadata::plan::PlannedFile {
            path: path.to_string_lossy().into_owned(),
            format: "wav".into(),
            before_size: fs::metadata(&path).unwrap().len(),
            before_mtime: 0,
            before_hash: hash_file(&path).unwrap(),
            changes: changes.clone(),
            cover: Some(cover),
        };
        // mtime check in plan normally records the real field; use current.
        let mut file = file;
        file.before_mtime = fs::metadata(&path)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let prepared = prepare_planned_rewrite(&path, &temp, &file).unwrap();
        crate::metadata::util::replace_file(&temp, &path).unwrap();
        let proof = probe_file(&path).unwrap();
        assert_eq!(proof.tags.title.as_deref(), Some("Title"));
        assert_eq!(proof.tags.track_no.as_deref(), Some("3/12"));
        assert!(proof.has_cover);
        assert_ne!(prepared.hash, file.before_hash);

        let temp2 = base.join(".song.v1vid-meta-restore.wav");
        prepare_rollback_rewrite(
            &path,
            &temp2,
            "wav",
            &[(MetadataField::Title, None), (MetadataField::TrackNo, None)],
            true,
        )
        .unwrap();
        crate::metadata::util::replace_file(&temp2, &path).unwrap();
        let proof = probe_file(&path).unwrap();
        assert!(proof.tags.title.is_none());
        assert!(proof.tags.track_no.is_none());
        assert!(!proof.has_cover);
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn edit_preserves_existing_comment_and_cover() {
        use lofty::config::WriteOptions;
        use lofty::file::TaggedFileExt;
        use lofty::picture::{MimeType, Picture, PictureType};
        use lofty::tag::{ItemKey, Tag, TagExt};

        let base = temp_base("preserve");
        let path = base.join("song.flac");
        fs::write(&path, include_bytes!("../../tests/fixtures/tag_test.flac")).unwrap();
        let png = include_bytes!("../../../../assets/icon/v1vid-16.png");
        {
            let tagged = lofty::read_from_path(&path).unwrap();
            let tag_type = tagged.primary_tag_type();
            let mut tag = tagged
                .primary_tag()
                .cloned()
                .unwrap_or_else(|| Tag::new(tag_type));
            tag.insert_text(ItemKey::Comment, "keep-comment".into());
            tag.push_picture(
                Picture::unchecked(png.to_vec())
                    .pic_type(PictureType::CoverFront)
                    .mime_type(MimeType::Png)
                    .description("Front Cover")
                    .build(),
            );
            tag.save_to_path(&path, WriteOptions::default()).unwrap();
        }
        let before = probe_file(&path).unwrap();
        assert!(before.has_cover);
        let file = crate::metadata::plan::PlannedFile {
            path: path.to_string_lossy().into_owned(),
            format: "flac".into(),
            before_size: before.size,
            before_mtime: before.mtime,
            before_hash: hash_file(&path).unwrap(),
            changes: vec![MetadataFieldChange {
                field: MetadataField::Title,
                old: None,
                old_total: None,
                new: "New Title".into(),
                overwrite: false,
            }],
            cover: None,
        };
        let temp = crate::metadata::util::temp_sibling(&path, "preserve");
        prepare_planned_rewrite(&path, &temp, &file).unwrap();
        crate::metadata::util::replace_file(&temp, &path).unwrap();
        let tagged = lofty::read_from_path(&path).unwrap();
        let tag = tagged.primary_tag().unwrap();
        assert_eq!(tag.get_string(ItemKey::Comment), Some("keep-comment"));
        assert_eq!(tag.pictures().len(), 1);
        assert_eq!(tag.pictures()[0].data(), png);
        assert_eq!(
            probe_file(&path).unwrap().tags.title.as_deref(),
            Some("New Title")
        );

        let restore = crate::metadata::util::temp_sibling(&path, "preserve-restore");
        prepare_rollback_rewrite(
            &path,
            &restore,
            "flac",
            &[(MetadataField::Title, None)],
            false,
        )
        .unwrap();
        crate::metadata::util::replace_file(&restore, &path).unwrap();
        let tagged = lofty::read_from_path(&path).unwrap();
        let tag = tagged.primary_tag().unwrap();
        assert_eq!(tag.get_string(ItemKey::Comment), Some("keep-comment"));
        assert_eq!(tag.pictures().len(), 1);
        assert!(probe_file(&path).unwrap().tags.title.is_none());
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn track_number_overwrite_restores_original_pair() {
        use lofty::config::WriteOptions;
        use lofty::file::TaggedFileExt;
        use lofty::tag::{ItemKey, Tag, TagExt};

        let base = temp_base("track-overwrite");
        let path = base.join("song.flac");
        fs::write(&path, include_bytes!("../../tests/fixtures/tag_test.flac")).unwrap();
        {
            let tagged = lofty::read_from_path(&path).unwrap();
            let tag_type = tagged.primary_tag_type();
            let mut tag = tagged
                .primary_tag()
                .cloned()
                .unwrap_or_else(|| Tag::new(tag_type));
            tag.insert_text(ItemKey::TrackNumber, "3".into());
            tag.insert_text(ItemKey::TrackTotal, "12".into());
            tag.save_to_path(&path, WriteOptions::default()).unwrap();
        }
        let before = probe_file(&path).unwrap();
        assert_eq!(before.tags.track_no.as_deref(), Some("3/12"));
        let file = crate::metadata::plan::PlannedFile {
            path: path.to_string_lossy().into_owned(),
            format: "flac".into(),
            before_size: before.size,
            before_mtime: before.mtime,
            before_hash: hash_file(&path).unwrap(),
            changes: vec![MetadataFieldChange {
                field: MetadataField::TrackNo,
                old: Some("3/12".into()),
                old_total: Some("12".into()),
                new: "5".into(),
                overwrite: true,
            }],
            cover: None,
        };
        let temp = crate::metadata::util::temp_sibling(&path, "track-overwrite");
        prepare_planned_rewrite(&path, &temp, &file).unwrap();
        crate::metadata::util::replace_file(&temp, &path).unwrap();
        assert_eq!(
            probe_file(&path).unwrap().tags.track_no.as_deref(),
            Some("5/12")
        );

        let restore = crate::metadata::util::temp_sibling(&path, "track-rollback");
        prepare_rollback_rewrite(
            &path,
            &restore,
            "flac",
            &[(MetadataField::TrackNo, Some("3/12".into()))],
            false,
        )
        .unwrap();
        crate::metadata::util::replace_file(&restore, &path).unwrap();
        assert_eq!(
            probe_file(&path).unwrap().tags.track_no.as_deref(),
            Some("3/12")
        );
        let _ = fs::remove_dir_all(base);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_target_is_rejected() {
        let base = temp_base("symlink");
        let real = base.join("real.wav");
        let link = base.join("link.wav");
        write_wav(&real);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let temp = base.join(".link.v1vid-meta-test.wav");
        let error = prepare_rewrite(
            &link,
            &temp,
            "wav",
            &[TagEdit {
                field: MetadataField::Title,
                value: Some("Title".into()),
            }],
            None,
            false,
        )
        .unwrap_err();
        assert!(error.to_string().contains("符号链接"), "{error}");
        assert!(!temp.exists());
        assert!(probe_file(&real).unwrap().tags.title.is_none());
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn unicode_path_rewrite_and_rollback_work() {
        let base = temp_base("unicode");
        let album = base.join("专辑（测试）");
        fs::create_dir_all(&album).unwrap();
        let path = album.join("01 - 晴天 🌧.wav");
        write_wav(&path);
        let before = probe_file(&path).unwrap();
        let file = crate::metadata::plan::PlannedFile {
            path: path.to_string_lossy().into_owned(),
            format: "wav".into(),
            before_size: before.size,
            before_mtime: before.mtime,
            before_hash: hash_file(&path).unwrap(),
            changes: vec![MetadataFieldChange {
                field: MetadataField::Title,
                old: None,
                old_total: None,
                new: "晴天 🌧".into(),
                overwrite: false,
            }],
            cover: None,
        };
        let temp = crate::metadata::util::temp_sibling(&path, "中文-测试");
        assert_eq!(temp.extension().and_then(|v| v.to_str()), Some("wav"));
        prepare_planned_rewrite(&path, &temp, &file).unwrap();
        crate::metadata::util::replace_file(&temp, &path).unwrap();
        assert_eq!(
            probe_file(&path).unwrap().tags.title.as_deref(),
            Some("晴天 🌧")
        );
        let restore = crate::metadata::util::temp_sibling(&path, "回滚");
        prepare_rollback_rewrite(
            &path,
            &restore,
            "wav",
            &[(MetadataField::Title, None)],
            false,
        )
        .unwrap();
        crate::metadata::util::replace_file(&restore, &path).unwrap();
        assert!(probe_file(&path).unwrap().tags.title.is_none());
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn non_primary_existing_tag_does_not_steal_new_primary_fields() {
        use lofty::config::WriteOptions;
        use lofty::file::TaggedFileExt;
        use lofty::tag::{ItemKey, Tag, TagExt, TagType};

        let base = temp_base("non-primary");
        let path = base.join("song.wav");
        write_wav(&path);
        // A WAV carrying only RIFF INFO (not ID3v2) must still receive a new
        // ID3v2 primary tag rather than editing the unsupported RIFF INFO tag.
        {
            let mut info = Tag::new(TagType::RiffInfo);
            info.insert_text(ItemKey::TrackTitle, "Old Info Title".into());
            info.save_to_path(&path, WriteOptions::default()).unwrap();
        }
        let tagged = lofty::read_from_path(&path).unwrap();
        assert!(tagged.primary_tag().is_none());
        assert!(tagged.first_tag().is_some());
        let before = probe_file(&path).unwrap();
        let file = crate::metadata::plan::PlannedFile {
            path: path.to_string_lossy().into_owned(),
            format: "wav".into(),
            before_size: before.size,
            before_mtime: before.mtime,
            before_hash: hash_file(&path).unwrap(),
            changes: vec![MetadataFieldChange {
                field: MetadataField::AlbumArtist,
                old: None,
                old_total: None,
                new: "Mili".into(),
                overwrite: false,
            }],
            cover: None,
        };
        let temp = crate::metadata::util::temp_sibling(&path, "non-primary");
        prepare_planned_rewrite(&path, &temp, &file).unwrap();
        crate::metadata::util::replace_file(&temp, &path).unwrap();
        let proof = probe_file(&path).unwrap();
        // The legacy RIFF INFO title is copied into the new primary ID3v2 tag
        // so read-back/scanner do not lose existing metadata.
        assert_eq!(proof.tags.title.as_deref(), Some("Old Info Title"));
        assert_eq!(proof.tags.album_artist.as_deref(), Some("Mili"));
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn malformed_and_truncated_files_do_not_panic() {
        let base = temp_base("malformed");
        let flac = include_bytes!("../../tests/fixtures/tag_test.flac");
        let opus = include_bytes!("../../tests/fixtures/opus_quad.opus");
        let cases: Vec<(&str, &[u8])> = vec![
            ("empty.wav", b""),
            ("garbage.flac", b"not a flac"),
            ("short.opus", &opus[..16.min(opus.len())]),
            ("truncated.flac", &flac[..32.min(flac.len())]),
            ("garbage.mp3", b"\xff\xfb\x00\x00"),
            ("garbage.m4a", b"\x00\x00\x00\x08ftyp"),
            ("garbage.dsf", b"DSD "),
            ("garbage.dff", b"FRM8"),
        ];
        for (name, bytes) in cases {
            let path = base.join(name);
            fs::write(&path, bytes).unwrap();
            // Probe may report unreadable or an error, but must not panic.
            if let Ok(probed) = probe_file(&path) {
                assert!(!probed.readable || probed.size == bytes.len() as u64);
            }
        }
        let _ = fs::remove_dir_all(base);
    }
}
