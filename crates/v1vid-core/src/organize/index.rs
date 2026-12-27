//! Per-root directory index and album cover discovery.

use super::*;

/// Recursively totals regular files and bytes below an album directory.
pub(super) fn directory_stats(directory: &Path) -> (u64, usize) {
    let mut bytes = 0u64;
    let mut files = 0usize;
    let mut stack = vec![directory.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                // The hidden album-reference manifest serves album
                // completeness; it is carried with directory moves but not
                // counted as album audio/companion bytes in previews.
                if path.file_name().and_then(|name| name.to_str())
                    == Some(crate::references::ALBUM_REFS_FILE_NAME)
                {
                    continue;
                }
                bytes = bytes.saturating_add(meta.len());
                files += 1;
            }
        }
    }
    (bytes, files)
}

/// One metadata pass per music root, like a parallel-capable walker: directory
/// subtree stats and image candidates are collected together so planning
/// never rescans the same deep tree once per album.
pub(super) struct DirectoryIndex {
    stats: HashMap<PathBuf, (u64, usize)>,
    children: HashMap<PathBuf, Vec<PathBuf>>,
    images: HashMap<PathBuf, Vec<(PathBuf, bool)>>,
}

impl DirectoryIndex {
    pub(super) fn build(roots: &[PathBuf]) -> Self {
        let mut index = Self {
            stats: HashMap::new(),
            children: HashMap::new(),
            images: HashMap::new(),
        };
        let mut ordered: Vec<&PathBuf> = roots.iter().collect();
        ordered.sort_by_key(|root| root.components().count());
        let mut top_roots: Vec<&PathBuf> = Vec::new();
        for root in ordered {
            if top_roots.iter().any(|kept| root.starts_with(kept)) {
                continue;
            }
            top_roots.push(root);
        }
        for root in top_roots {
            let mut stack = vec![root.clone()];
            let mut visited: Vec<PathBuf> = Vec::new();
            while let Some(directory) = stack.pop() {
                if index.stats.contains_key(&directory) {
                    continue;
                }
                let Ok(entries) = fs::read_dir(&directory) else {
                    continue;
                };
                let mut bytes = 0u64;
                let mut files = 0usize;
                let mut child_dirs: Vec<PathBuf> = Vec::new();
                let mut dir_images: Vec<(PathBuf, bool)> = Vec::new();
                for entry in entries.flatten() {
                    let path = entry.path();
                    let Ok(meta) = fs::symlink_metadata(&path) else {
                        continue;
                    };
                    if meta.is_dir() {
                        child_dirs.push(path.clone());
                        stack.push(path);
                    } else if meta.is_file() {
                        if path.file_name().and_then(|name| name.to_str())
                            == Some(crate::references::ALBUM_REFS_FILE_NAME)
                        {
                            continue;
                        }
                        bytes = bytes.saturating_add(meta.len());
                        files += 1;
                        if is_image_file(&path) {
                            let named_cover = is_cover_image_name(&path);
                            dir_images.push((path, named_cover));
                        }
                    }
                }
                if !dir_images.is_empty() {
                    index.images.insert(directory.clone(), dir_images);
                }
                if !child_dirs.is_empty() {
                    index.children.insert(directory.clone(), child_dirs);
                }
                index.stats.insert(directory.clone(), (bytes, files));
                visited.push(directory);
            }
            visited.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
            for directory in visited {
                let (bytes, files) = *index.stats.get(&directory).unwrap_or(&(0, 0));
                if let Some(parent) = directory.parent()
                    && let Some(entry) = index.stats.get_mut(parent)
                {
                    entry.0 = entry.0.saturating_add(bytes);
                    entry.1 += files;
                }
            }
        }
        index
    }

    pub(super) fn stats(&self, directory: &Path) -> Option<(u64, usize)> {
        self.stats.get(directory).copied()
    }

    pub(super) fn cover_files(
        &self,
        tracks: &[&Track],
        source_dir: &Path,
        album_dirs: &HashSet<PathBuf>,
    ) -> Option<Vec<PathBuf>> {
        if !self.stats.contains_key(source_dir) {
            return None;
        }
        let mut named: HashSet<PathBuf> = HashSet::new();
        let mut root_generic: Vec<PathBuf> = Vec::new();
        let mut stack = vec![source_dir.to_path_buf()];
        while let Some(directory) = stack.pop() {
            if let Some(images) = self.images.get(&directory) {
                for (path, is_named_cover) in images {
                    if *is_named_cover {
                        named.insert(path.clone());
                    } else if directory == source_dir {
                        root_generic.push(path.clone());
                    }
                }
            }
            if let Some(children) = self.children.get(&directory) {
                for child in children {
                    if child != source_dir && album_dirs.contains(child) {
                        continue;
                    }
                    stack.push(child.clone());
                }
            }
        }
        for track in tracks {
            if let Some(cover) = &track.cover_path {
                let cover_path = Path::new(cover);
                if cover_path.starts_with(source_dir) && cover_path.is_file() {
                    named.insert(cover_path.to_path_buf());
                }
            }
        }
        if named.is_empty() {
            named.extend(root_generic);
        }
        let mut covers: Vec<PathBuf> = named.into_iter().collect();
        covers.sort();
        Some(covers)
    }
}

pub(super) fn is_image_file(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "webp" | "bmp" | "gif" | "tif" | "tiff"
            )
        })
}

pub(super) fn is_cover_image_name(path: &Path) -> bool {
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(
        stem.as_str(),
        "cover"
            | "folder"
            | "front"
            | "album"
            | "albumart"
            | "album_art"
            | "artwork"
            | "封面"
            | "专辑封面"
    )
}

/// Image files that make up an album's cover art and must be shared by both
/// sides of a split. Cover-like names anywhere in the album tree count; if
/// none exist, generic images directly in the album root are shared.
pub(super) fn collect_album_cover_files(
    tracks: &[&Track],
    source_dir: &Path,
    album_dirs: &HashSet<PathBuf>,
) -> Vec<PathBuf> {
    let mut named = HashSet::new();
    let mut root_generic = Vec::new();
    let mut stack = vec![source_dir.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                // A nested album directory (e.g. an alternate release stored
                // under the parent album) owns its own cover files. Copying
                // them into the parent group would collide with the nested
                // group's own target cover path.
                if path != source_dir && album_dirs.contains(&path) {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !meta.is_file() || !is_image_file(&path) {
                continue;
            }
            if is_cover_image_name(&path) {
                named.insert(path);
            } else if directory == source_dir {
                root_generic.push(path);
            }
        }
    }
    if named.is_empty() {
        named.extend(root_generic);
    }
    for track in tracks {
        if let Some(cover) = &track.cover_path {
            let cover_path = Path::new(cover);
            if cover_path.starts_with(source_dir) && cover_path.is_file() {
                named.insert(cover_path.to_path_buf());
            }
        }
    }
    let mut covers: Vec<PathBuf> = named.into_iter().collect();
    covers.sort();
    covers
}
