//! Container tag writing and cover embedding on a temp copy.
//!
//! The caller creates the temp copy, asks this module to edit it, then
//! atomically replaces the original after the journal checkpoint. The original
//! file is never edited in place.

use std::fs::{self, File};
use std::path::Path;

use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::tag::{ItemKey, Tag, TagExt};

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
    let mut parts = value.split('/');
    let number = parts.next().unwrap_or("").trim();
    let total = parts.next().map(str::trim).filter(|part| !part.is_empty());
    if number.is_empty() {
        tag.remove_key(number_key);
    } else {
        tag.insert_text(number_key, number.to_string());
    }
    if let Some(total) = total {
        if total.is_empty() {
            tag.remove_key(total_key);
        } else {
            tag.insert_text(total_key, total.to_string());
        }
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

fn verify_edit(tags: &RawTags, edit: &TagEdit) -> bool {
    let current = match edit.field {
        MetadataField::Cover => return true,
        field => tags.field(field).unwrap_or("").trim().to_string(),
    };
    match edit
        .value
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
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
        return Err(Error::Tag(format!("不支持写入的格式: {format}")));
    }
    let metadata = fs::symlink_metadata(source)?;
    if metadata.file_type().is_symlink() {
        return Err(Error::Tag("不支持写入符号链接".into()));
    }
    copy_to_temp(source, temp)?;

    let tagged = lofty::read_from_path(temp)
        .map_err(|error| Error::Tag(format!("读取临时文件失败: {error}")))?;
    let tag_type = tagged.primary_tag_type();
    let mut tag = tagged
        .primary_tag()
        .cloned()
        .or_else(|| tagged.first_tag().cloned())
        .unwrap_or_else(|| Tag::new(tag_type));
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
            return Err(Error::Tag("封面不是 JPEG/PNG".into()));
        }
        tag.push_picture(picture(&cover.mime, &cover.bytes)?);
    }
    let _ = fs::OpenOptions::new().read(true).write(true).open(temp)?;
    tag.save_to_path(temp, WriteOptions::default())
        .map_err(|error| Error::Tag(format!("写入标签失败: {error}")))?;
    let file = File::open(temp)?;
    file.sync_all()?;
    let metadata = fs::metadata(temp)?;
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let proof = probe_file(temp)?;
    if !proof.readable {
        return Err(Error::Tag("写入后的临时文件无法重新读取".into()));
    }
    for edit in edits {
        if !verify_edit(&proof.tags, edit) {
            return Err(Error::Tag(format!("写入校验失败: {}", edit.field.as_str())));
        }
    }
    if cover.is_some() && !proof.has_cover {
        return Err(Error::Tag("写入后未检测到封面".into()));
    }
    Ok(PreparedFile {
        size: metadata.len(),
        mtime,
        hash: hash_file(temp)?,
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
                new: format!("Title {format}"),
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
                changes: vec![change],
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
                &[(MetadataField::Title, None)],
                true,
            )
            .unwrap_or_else(|error| panic!("{format}: rollback: {error}"));
            crate::metadata::util::replace_file(&restore_temp, &path).unwrap();
            let proof = probe_file(&path).unwrap();
            assert!(proof.tags.title.is_none(), "{format}: title not removed");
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
                new: "Title".into(),
                overwrite: false,
            },
            MetadataFieldChange {
                field: MetadataField::TrackNo,
                old: None,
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
}
