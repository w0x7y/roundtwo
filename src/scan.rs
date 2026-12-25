use crate::model::{Board, Item, ItemKind, Manifest, ManifestItem, MediaRef, Section};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub struct LoadOptions {
    pub input_dir: PathBuf,
    pub output_file: PathBuf,
    pub manifest_path: Option<PathBuf>,
    pub title_override: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum MediaFamily {
    Image,
    Video,
    Audio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Before,
    After,
}

struct PairBucket {
    before: Option<PathBuf>,
    after: Option<PathBuf>,
    base_stem: String,
}

struct ScannedFile {
    canon: PathBuf,
    rel_key: String,
    display_stem: String,
    family: MediaFamily,
}

pub fn load_board(opts: &LoadOptions) -> Result<Board, String> {
    if !opts.input_dir.exists() {
        return Err(format!(
            "Input directory does not exist: {}",
            opts.input_dir.display()
        ));
    }
    if !opts.input_dir.is_dir() {
        return Err(format!(
            "Input path is not a directory: {}",
            opts.input_dir.display()
        ));
    }

    let root_canon = fs::canonicalize(&opts.input_dir)
        .map_err(|e| format!("Failed to resolve {}: {e}", opts.input_dir.display()))?;
    let output_dir = resolve_output_dir(&opts.output_file)?;
    let manifest = load_manifest(&root_canon, opts.manifest_path.as_deref())?;

    let title = opts
        .title_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            manifest
                .as_ref()
                .and_then(|m| m.title.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| {
            root_canon
                .file_name()
                .map(|n| humanize_name(&n.to_string_lossy()))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Review Board".to_string())
        });

    let summary = manifest
        .as_ref()
        .and_then(|m| m.summary.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| load_root_summary(&root_canon));

    let mut used_section_ids = HashSet::new();
    let mut used_item_ids = HashSet::new();
    let mut consumed = HashSet::new();
    let mut sections = Vec::new();

    if let Some(m) = manifest {
        let has_explicit = !m.sections.is_empty() || !m.items.is_empty();

        if !m.items.is_empty() {
            let mut items = Vec::with_capacity(m.items.len());
            for item in &m.items {
                items.push(build_manifest_item(
                    &root_canon,
                    &output_dir,
                    item,
                    &mut consumed,
                    &mut used_item_ids,
                )?);
            }
            let section_title = if m.sections.is_empty() && !m.include_unlisted {
                None
            } else {
                Some("Main".to_string())
            };
            let id = unique_slug("overview", &mut used_section_ids);
            sections.push(Section {
                id,
                title: section_title,
                description: None,
                items,
            });
        }

        for (idx, sec) in m.sections.iter().enumerate() {
            let mut items = Vec::with_capacity(sec.items.len());
            for item in &sec.items {
                items.push(build_manifest_item(
                    &root_canon,
                    &output_dir,
                    item,
                    &mut consumed,
                    &mut used_item_ids,
                )?);
            }
            if items.is_empty() {
                continue;
            }
            let base_id = sec
                .id
                .as_deref()
                .or(sec.title.as_deref())
                .map(slugify)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("section-{}", idx + 1));
            let id = unique_slug(&base_id, &mut used_section_ids);
            sections.push(Section {
                id,
                title: sec.title.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned),
                description: sec
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                items,
            });
        }

        if !has_explicit || m.include_unlisted {
            let scanned = scan_workspace(
                &root_canon,
                &output_dir,
                &mut consumed,
                &mut used_section_ids,
                &mut used_item_ids,
                !sections.is_empty(),
            )?;
            sections.extend(scanned);
        }
    } else {
        sections = scan_workspace(
            &root_canon,
            &output_dir,
            &mut consumed,
            &mut used_section_ids,
            &mut used_item_ids,
            false,
        )?;
    }

    let total_items: usize = sections.iter().map(|s| s.items.len()).sum();
    if total_items == 0 {
        return Err(format!(
            "No supported media files found in {}",
            root_canon.display()
        ));
    }

    let board_id = make_board_id(&root_canon, &title, &sections)?;
    Ok(Board {
        id: board_id,
        title,
        summary,
        generated_at: format_utc_now(),
        source_dir: root_canon.to_string_lossy().into_owned(),
        sections,
    })
}

fn load_manifest(
    root_canon: &Path,
    explicit: Option<&Path>,
) -> Result<Option<Manifest>, String> {
    let path = if let Some(p) = explicit {
        if !p.is_file() {
            return Err(format!("Manifest file not found: {}", p.display()));
        }
        p.to_path_buf()
    } else {
        let toml_path = root_canon.join("reviewboard.toml");
        let json_path = root_canon.join("reviewboard.json");
        if toml_path.is_file() {
            toml_path
        } else if json_path.is_file() {
            json_path
        } else {
            return Ok(None);
        }
    };

    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("Failed to read manifest {}: {e}", path.display()))?;
    let is_json = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));

    let manifest: Manifest = if is_json {
        serde_json::from_str(&raw)
            .map_err(|e| format!("Invalid JSON manifest {}: {e}", path.display()))?
    } else {
        toml::from_str(&raw)
            .map_err(|e| format!("Invalid TOML manifest {}: {e}", path.display()))?
    };

    Ok(Some(manifest))
}

fn build_manifest_item(
    root_canon: &Path,
    output_dir: &Path,
    entry: &ManifestItem,
    consumed: &mut HashSet<PathBuf>,
    used_item_ids: &mut HashSet<String>,
) -> Result<Item, String> {
    let has_pair = entry.before.is_some() || entry.after.is_some();
    let has_single = entry.media.is_some();

    if has_pair && has_single {
        return Err("Manifest item cannot specify both `media` and `before`/`after`".to_string());
    }
    if !has_pair && !has_single {
        return Err("Manifest item must specify either `media` or both `before` and `after`".to_string());
    }

    if has_pair {
        let before_raw = entry
            .before
            .as_deref()
            .ok_or_else(|| "Manifest pair item is missing `before`".to_string())?;
        let after_raw = entry
            .after
            .as_deref()
            .ok_or_else(|| "Manifest pair item is missing `after`".to_string())?;

        let before_canon = safe_resolve_under(root_canon, before_raw)?;
        let after_canon = safe_resolve_under(root_canon, after_raw)?;

        let before_family = classify_media(&before_canon)
            .ok_or_else(|| format!("Unsupported media file in `before`: {before_raw}"))?;
        let after_family = classify_media(&after_canon)
            .ok_or_else(|| format!("Unsupported media file in `after`: {after_raw}"))?;

        if before_family != after_family {
            return Err(format!(
                "Mismatched media types in pair: {before_raw} and {after_raw}"
            ));
        }

        let kind = match before_family {
            MediaFamily::Image => ItemKind::ImagePair,
            MediaFamily::Video => ItemKind::VideoPair,
            MediaFamily::Audio => {
                return Err(format!(
                    "Audio files cannot be paired as before/after: {before_raw}"
                ));
            }
        };

        consumed.insert(before_canon.clone());
        consumed.insert(after_canon.clone());

        let fallback_stem = after_canon
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "item".to_string());
        let title = entry
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| humanize_name(&fallback_stem));
        let base_id = entry
            .id
            .as_deref()
            .map(slugify)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| slugify(&title));
        let id = unique_slug(&base_id, used_item_ids);

        let before_ref = make_media_ref(
            root_canon,
            output_dir,
            &before_canon,
            Some(
                entry
                    .before_label
                    .as_deref()
                    .unwrap_or("Before")
                    .to_string(),
            ),
        );
        let after_ref = make_media_ref(
            root_canon,
            output_dir,
            &after_canon,
            Some(entry.after_label.as_deref().unwrap_or("After").to_string()),
        );

        let note = entry
            .note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| find_sibling_note(&after_canon, root_canon, false));

        Ok(Item {
            id,
            title,
            kind,
            before: Some(before_ref),
            after: Some(after_ref),
            media: None,
            note,
            meta: entry.meta.clone(),
        })
    } else {
        let media_raw = entry.media.as_deref().unwrap();
        let media_canon = safe_resolve_under(root_canon, media_raw)?;
        let family = classify_media(&media_canon)
            .ok_or_else(|| format!("Unsupported media file in `media`: {media_raw}"))?;
        let kind = match family {
            MediaFamily::Image => ItemKind::Image,
            MediaFamily::Video => ItemKind::Video,
            MediaFamily::Audio => ItemKind::Audio,
        };

        consumed.insert(media_canon.clone());

        let fallback_stem = media_canon
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "item".to_string());
        let title = entry
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| humanize_name(&fallback_stem));
        let base_id = entry
            .id
            .as_deref()
            .map(slugify)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| slugify(&title));
        let id = unique_slug(&base_id, used_item_ids);

        let media_ref = make_media_ref(
            root_canon,
            output_dir,
            &media_canon,
            entry
                .label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        );

        let note = entry
            .note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| find_sibling_note(&media_canon, root_canon, false));

        Ok(Item {
            id,
            title,
            kind,
            before: None,
            after: None,
            media: Some(media_ref),
            note,
            meta: entry.meta.clone(),
        })
    }
}

fn scan_workspace(
    root_canon: &Path,
    output_dir: &Path,
    consumed: &mut HashSet<PathBuf>,
    used_section_ids: &mut HashSet<String>,
    used_item_ids: &mut HashSet<String>,
    has_prior_sections: bool,
) -> Result<Vec<Section>, String> {
    let mut sections = Vec::new();

    let root_items = scan_section_dir(
        root_canon,
        root_canon,
        output_dir,
        consumed,
        used_item_ids,
        true,
    )?;

    let mut subdirs = Vec::new();
    for entry in fs::read_dir(root_canon)
        .map_err(|e| format!("Failed to read {}: {e}", root_canon.display()))?
    {
        let entry = entry.map_err(|e| format!("Directory entry error: {e}"))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_ignored_dir_name(&name)
            || name.eq_ignore_ascii_case("before")
            || name.eq_ignore_ascii_case("after")
        {
            continue;
        }
        let Ok(canon) = fs::canonicalize(&path) else {
            continue;
        };
        if !canon.starts_with(root_canon) || !canon.is_dir() {
            continue;
        }
        subdirs.push((name, canon));
    }
    subdirs.sort_by(|a, b| natural_cmp(&a.0, &b.0));

    let mut sub_sections = Vec::new();
    for (name, dir_canon) in subdirs {
        let items = scan_section_dir(
            root_canon,
            &dir_canon,
            output_dir,
            consumed,
            used_item_ids,
            false,
        )?;
        if items.is_empty() {
            continue;
        }
        let title = humanize_dir_name(&name);
        let id = unique_slug(&slugify(&title), used_section_ids);
        let description = load_section_description(&dir_canon);
        sub_sections.push(Section {
            id,
            title: Some(title),
            description,
            items,
        });
    }

    if !root_items.is_empty() {
        let root_title = if sub_sections.is_empty() && !has_prior_sections {
            None
        } else if has_prior_sections {
            Some("Additional items".to_string())
        } else {
            Some("Main".to_string())
        };
        let id = unique_slug(
            root_title.as_deref().unwrap_or("items"),
            used_section_ids,
        );
        sections.push(Section {
            id,
            title: root_title,
            description: None,
            items: root_items,
        });
    }

    sections.extend(sub_sections);
    Ok(sections)
}

fn scan_section_dir(
    root_canon: &Path,
    section_dir: &Path,
    output_dir: &Path,
    consumed: &mut HashSet<PathBuf>,
    used_item_ids: &mut HashSet<String>,
    is_root: bool,
) -> Result<Vec<Item>, String> {
    let mut items = Vec::new();

    let mut before_dir: Option<PathBuf> = None;
    let mut after_dir: Option<PathBuf> = None;
    let mut direct_files: Vec<PathBuf> = Vec::new();
    let mut nested_dirs: Vec<PathBuf> = Vec::new();

    for entry in fs::read_dir(section_dir)
        .map_err(|e| format!("Failed to read {}: {e}", section_dir.display()))?
    {
        let entry = entry.map_err(|e| format!("Directory entry error: {e}"))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(canon) = fs::canonicalize(entry.path()) else {
            continue;
        };
        if !canon.starts_with(root_canon) {
            continue;
        }
        if canon.is_dir() {
            if is_ignored_dir_name(&name) {
                continue;
            }
            if name.eq_ignore_ascii_case("before") && before_dir.is_none() {
                before_dir = Some(canon);
            } else if name.eq_ignore_ascii_case("after") && after_dir.is_none() {
                after_dir = Some(canon);
            } else if !is_root {
                nested_dirs.push(canon);
            }
        } else if canon.is_file() && !consumed.contains(&canon) {
            direct_files.push(canon);
        }
    }

    // 1. Pair Before/ and After/ subdirectories if present.
    if before_dir.is_some() || after_dir.is_some() {
        let mut before_map: BTreeMap<String, ScannedFile> = BTreeMap::new();
        let mut after_map: BTreeMap<String, ScannedFile> = BTreeMap::new();

        if let Some(ref bdir) = before_dir {
            for f in collect_media_recursive(root_canon, bdir, bdir, consumed)? {
                before_map.entry(f.rel_key.clone()).or_insert(f);
            }
        }
        if let Some(ref adir) = after_dir {
            for f in collect_media_recursive(root_canon, adir, adir, consumed)? {
                after_map.entry(f.rel_key.clone()).or_insert(f);
            }
        }

        let mut all_keys: Vec<String> = before_map
            .keys()
            .chain(after_map.keys())
            .cloned()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        all_keys.sort_by(|a, b| natural_cmp(a, b));

        for key in all_keys {
            match (before_map.remove(&key), after_map.remove(&key)) {
                (Some(bf), Some(af))
                    if bf.family == af.family
                        && matches!(bf.family, MediaFamily::Image | MediaFamily::Video) =>
                {
                    consumed.insert(bf.canon.clone());
                    consumed.insert(af.canon.clone());
                    let title = humanize_rel_stem(&af.display_stem);
                    let id = unique_slug(&slugify(&title), used_item_ids);
                    let kind = match bf.family {
                        MediaFamily::Image => ItemKind::ImagePair,
                        MediaFamily::Video => ItemKind::VideoPair,
                        MediaFamily::Audio => unreachable!(),
                    };
                    let note = find_note_by_stem(section_dir, &af.display_stem, is_root)
                        .or_else(|| find_sibling_note(&af.canon, root_canon, false));
                    items.push(Item {
                        id,
                        title,
                        kind,
                        before: Some(make_media_ref(
                            root_canon,
                            output_dir,
                            &bf.canon,
                            Some("Before".to_string()),
                        )),
                        after: Some(make_media_ref(
                            root_canon,
                            output_dir,
                            &af.canon,
                            Some("After".to_string()),
                        )),
                        media: None,
                        note,
                        meta: BTreeMap::new(),
                    });
                }
                (Some(bf), Some(af)) => {
                    push_standalone(
                        &mut items,
                        root_canon,
                        output_dir,
                        section_dir,
                        bf,
                        Some("Before"),
                        consumed,
                        used_item_ids,
                        is_root,
                    );
                    push_standalone(
                        &mut items,
                        root_canon,
                        output_dir,
                        section_dir,
                        af,
                        Some("After"),
                        consumed,
                        used_item_ids,
                        is_root,
                    );
                }
                (Some(bf), None) => {
                    push_standalone(
                        &mut items,
                        root_canon,
                        output_dir,
                        section_dir,
                        bf,
                        Some("Before"),
                        consumed,
                        used_item_ids,
                        is_root,
                    );
                }
                (None, Some(af)) => {
                    push_standalone(
                        &mut items,
                        root_canon,
                        output_dir,
                        section_dir,
                        af,
                        Some("After"),
                        consumed,
                        used_item_ids,
                        is_root,
                    );
                }
                (None, None) => {}
            }
        }
    }

    // 2. Collect loose files in this folder (and nested non-before/after folders inside subsections).
    nested_dirs.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    for nd in nested_dirs {
        for f in collect_media_recursive(root_canon, &nd, section_dir, consumed)? {
            direct_files.push(f.canon);
        }
    }

    direct_files.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));

    // Group *-before/*-after and before-*/after-* filenames within the same parent directory.
    let mut pair_buckets: BTreeMap<(PathBuf, String, MediaFamily), PairBucket> = BTreeMap::new();
    let mut singles: Vec<(PathBuf, MediaFamily)> = Vec::new();

    for file in direct_files {
        if consumed.contains(&file) {
            continue;
        }
        let Some(family) = classify_media(&file) else {
            continue;
        };
        let stem = file
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if matches!(family, MediaFamily::Image | MediaFamily::Video)
            && let Some((base_stem, side)) = parse_pair_stem(&stem)
        {
            let parent = file.parent().unwrap_or(section_dir).to_path_buf();
            let key = (parent, base_stem.to_ascii_lowercase(), family);
            let entry = pair_buckets.entry(key).or_insert_with(|| PairBucket {
                before: None,
                after: None,
                base_stem,
            });
            match side {
                Side::Before if entry.before.is_none() => entry.before = Some(file),
                Side::After if entry.after.is_none() => entry.after = Some(file),
                _ => singles.push((file, family)),
            }
            continue;
        }
        singles.push((file, family));
    }

    let mut loose_items: Vec<(String, Item)> = Vec::new();

    for ((parent, _lower, family), bucket) in pair_buckets {
        match (bucket.before, bucket.after) {
            (Some(bf), Some(af)) => {
                consumed.insert(bf.clone());
                consumed.insert(af.clone());
                let base_stem = bucket.base_stem;
                let title = humanize_name(&base_stem);
                let id = unique_slug(&slugify(&title), used_item_ids);
                let kind = match family {
                    MediaFamily::Image => ItemKind::ImagePair,
                    MediaFamily::Video => ItemKind::VideoPair,
                    MediaFamily::Audio => unreachable!(),
                };
                let note = find_note_by_stem(&parent, &base_stem, is_root && parent == root_canon);
                loose_items.push((
                    base_stem,
                    Item {
                        id,
                        title,
                        kind,
                        before: Some(make_media_ref(
                            root_canon,
                            output_dir,
                            &bf,
                            Some("Before".to_string()),
                        )),
                        after: Some(make_media_ref(
                            root_canon,
                            output_dir,
                            &af,
                            Some("After".to_string()),
                        )),
                        media: None,
                        note,
                        meta: BTreeMap::new(),
                    },
                ));
            }
            (Some(bf), None) => singles.push((bf, family)),
            (None, Some(af)) => singles.push((af, family)),
            (None, None) => {}
        }
    }

    for (file, family) in singles {
        if consumed.contains(&file) {
            continue;
        }
        consumed.insert(file.clone());
        let stem = file
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "item".to_string());
        let title = humanize_name(&stem);
        let id = unique_slug(&slugify(&title), used_item_ids);
        let kind = match family {
            MediaFamily::Image => ItemKind::Image,
            MediaFamily::Video => ItemKind::Video,
            MediaFamily::Audio => ItemKind::Audio,
        };
        let note = find_sibling_note(&file, root_canon, is_root);
        loose_items.push((
            stem,
            Item {
                id,
                title,
                kind,
                before: None,
                after: None,
                media: Some(make_media_ref(root_canon, output_dir, &file, None)),
                note,
                meta: BTreeMap::new(),
            },
        ));
    }

    loose_items.sort_by(|a, b| natural_cmp(&a.0, &b.0));
    items.extend(loose_items.into_iter().map(|(_, item)| item));
    Ok(items)
}

#[allow(clippy::too_many_arguments)]
fn push_standalone(
    items: &mut Vec<Item>,
    root_canon: &Path,
    output_dir: &Path,
    section_dir: &Path,
    file: ScannedFile,
    label: Option<&str>,
    consumed: &mut HashSet<PathBuf>,
    used_item_ids: &mut HashSet<String>,
    is_root: bool,
) {
    consumed.insert(file.canon.clone());
    let title = humanize_rel_stem(&file.display_stem);
    let id = unique_slug(&slugify(&title), used_item_ids);
    let kind = match file.family {
        MediaFamily::Image => ItemKind::Image,
        MediaFamily::Video => ItemKind::Video,
        MediaFamily::Audio => ItemKind::Audio,
    };
    let note = find_note_by_stem(section_dir, &file.display_stem, is_root)
        .or_else(|| find_sibling_note(&file.canon, root_canon, false));
    items.push(Item {
        id,
        title,
        kind,
        before: None,
        after: None,
        media: Some(make_media_ref(
            root_canon,
            output_dir,
            &file.canon,
            label.map(ToOwned::to_owned),
        )),
        note,
        meta: BTreeMap::new(),
    });
}

fn collect_media_recursive(
    root_canon: &Path,
    dir: &Path,
    base: &Path,
    consumed: &HashSet<PathBuf>,
) -> Result<Vec<ScannedFile>, String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let mut entries: Vec<_> = fs::read_dir(&cur)
            .map_err(|e| format!("Failed to read {}: {e}", cur.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Directory entry error: {e}"))?;
        entries.sort_by(|a, b| {
            natural_cmp(
                &a.file_name().to_string_lossy(),
                &b.file_name().to_string_lossy(),
            )
        });
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let Ok(canon) = fs::canonicalize(entry.path()) else {
                continue;
            };
            if !canon.starts_with(root_canon) {
                continue;
            }
            if canon.is_dir() {
                if !is_ignored_dir_name(&name) {
                    stack.push(canon);
                }
            } else if canon.is_file() && !consumed.contains(&canon) {
                let Some(family) = classify_media(&canon) else {
                    continue;
                };
                let rel = canon.strip_prefix(base).unwrap_or(&canon);
                let stem_path = rel.with_extension("");
                let display_stem = display_rel_path(&stem_path);
                let rel_key = display_stem.to_ascii_lowercase();
                out.push(ScannedFile {
                    canon,
                    rel_key,
                    display_stem,
                    family,
                });
            }
        }
    }
    out.sort_by(|a, b| natural_cmp(&a.rel_key, &b.rel_key));
    Ok(out)
}

fn classify_media(path: &Path) -> Option<MediaFamily> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "avif" | "svg" => Some(MediaFamily::Image),
        "mp4" | "webm" | "mov" | "m4v" => Some(MediaFamily::Video),
        "ogg" | "mp3" | "wav" | "flac" | "m4a" | "opus" => Some(MediaFamily::Audio),
        _ => None,
    }
}

fn parse_pair_stem(stem: &str) -> Option<(String, Side)> {
    let lower = stem.to_ascii_lowercase();
    for (suffix, side) in [
        ("-before", Side::Before),
        ("_before", Side::Before),
        (".before", Side::Before),
        ("-after", Side::After),
        ("_after", Side::After),
        (".after", Side::After),
    ] {
        if lower.ends_with(suffix) && stem.len() > suffix.len() {
            let base = &stem[..stem.len() - suffix.len()];
            if !base.trim().is_empty() {
                return Some((base.to_string(), side));
            }
        }
    }
    for (prefix, side) in [
        ("before-", Side::Before),
        ("before_", Side::Before),
        ("before.", Side::Before),
        ("after-", Side::After),
        ("after_", Side::After),
        ("after.", Side::After),
    ] {
        if lower.starts_with(prefix) && stem.len() > prefix.len() {
            let base = &stem[prefix.len()..];
            if !base.trim().is_empty() {
                return Some((base.to_string(), side));
            }
        }
    }
    None
}

fn load_root_summary(root_canon: &Path) -> Option<String> {
    for name in ["overview.md", "notes.md", "README.md", "readme.md"] {
        let p = root_canon.join(name);
        if p.is_file()
            && let Ok(text) = fs::read_to_string(&p)
        {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn load_section_description(dir: &Path) -> Option<String> {
    for name in ["notes.md", "README.md", "readme.md"] {
        let p = dir.join(name);
        if p.is_file()
            && let Ok(text) = fs::read_to_string(&p)
        {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn find_sibling_note(media_canon: &Path, root_canon: &Path, is_root: bool) -> Option<String> {
    let parent = media_canon.parent()?;
    let stem = media_canon.file_stem()?.to_string_lossy();
    find_note_by_stem(parent, &stem, is_root && parent == root_canon)
}

fn find_note_by_stem(dir: &Path, stem: &str, skip_overview_names: bool) -> Option<String> {
    let leaf = Path::new(stem)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| stem.to_string());
    if skip_overview_names
        && matches!(
            leaf.to_ascii_lowercase().as_str(),
            "readme" | "notes" | "overview"
        )
    {
        return None;
    }
    for ext in ["md", "txt"] {
        let candidate = dir.join(format!("{leaf}.{ext}"));
        if candidate.is_file()
            && let Ok(text) = fs::read_to_string(&candidate)
        {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn safe_resolve_under(root_canon: &Path, raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Empty media path in manifest".to_string());
    }
    let rel = Path::new(trimmed);
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| matches!(c, Component::RootDir | Component::Prefix(_)))
    {
        return Err(format!("Manifest media path must be relative: {trimmed}"));
    }

    let joined = root_canon.join(rel);
    let canon = fs::canonicalize(&joined)
        .map_err(|_| format!("Referenced media file not found: {trimmed}"))?;
    if !canon.starts_with(root_canon) {
        return Err(format!(
            "Manifest path escapes input directory: {trimmed}"
        ));
    }
    if !canon.is_file() {
        return Err(format!("Referenced path is not a file: {trimmed}"));
    }
    Ok(canon)
}

fn make_media_ref(
    root_canon: &Path,
    output_dir: &Path,
    file_canon: &Path,
    label: Option<String>,
) -> MediaRef {
    let rel_from_output = relative_path(output_dir, file_canon);
    let rel_from_root = file_canon.strip_prefix(root_canon).unwrap_or(file_canon);
    MediaRef {
        src: encode_url_path(&rel_from_output),
        path: display_rel_path(rel_from_root),
        label,
    }
}

pub fn resolve_output_dir(output_file: &Path) -> Result<PathBuf, String> {
    let cwd = env::current_dir().map_err(|e| format!("Failed to read working directory: {e}"))?;
    let abs = if output_file.is_absolute() {
        output_file.to_path_buf()
    } else {
        cwd.join(output_file)
    };
    let parent = abs.parent().unwrap_or(&cwd);

    // Canonicalize the deepest existing ancestor so symlinks match canonical media paths.
    let mut existing = parent.to_path_buf();
    let mut tail = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        tail.push(name.to_os_string());
        if !existing.pop() {
            break;
        }
    }

    let mut base = if existing.exists() {
        fs::canonicalize(&existing)
            .map_err(|e| format!("Failed to resolve output path {}: {e}", existing.display()))?
    } else {
        existing
    };
    for part in tail.into_iter().rev() {
        base.push(part);
    }
    Ok(normalize_lexical(&base))
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn relative_path(from_dir: &Path, to_file: &Path) -> PathBuf {
    let from_comps: Vec<Component<'_>> = from_dir.components().collect();
    let to_comps: Vec<Component<'_>> = to_file.components().collect();

    let mut common = 0;
    while common < from_comps.len()
        && common < to_comps.len()
        && from_comps[common] == to_comps[common]
    {
        common += 1;
    }

    if common == 0 && (from_dir.is_absolute() || to_file.is_absolute()) {
        return to_file.to_path_buf();
    }

    let mut result = PathBuf::new();
    for _ in common..from_comps.len() {
        result.push("..");
    }
    for comp in &to_comps[common..] {
        result.push(comp.as_os_str());
    }
    result
}

pub fn encode_url_path(rel_path: &Path) -> String {
    let mut segments = Vec::new();
    for comp in rel_path.components() {
        match comp {
            Component::ParentDir => segments.push("..".to_string()),
            Component::CurDir => {}
            Component::Normal(s) => {
                let raw = s.to_string_lossy();
                segments.push(percent_encode_segment(&raw));
            }
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    segments.join("/")
}

fn percent_encode_segment(segment: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(segment.len());
    for &b in segment.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

fn display_rel_path(rel_path: &Path) -> String {
    rel_path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            Component::ParentDir => Some("..".to_string()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn is_ignored_dir_name(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "target" | "node_modules" | "__pycache__")
}

fn humanize_rel_stem(stem: &str) -> String {
    stem.split('/')
        .map(humanize_name)
        .collect::<Vec<_>>()
        .join(" / ")
}

fn humanize_dir_name(name: &str) -> String {
    if name.contains(' ') {
        name.trim().to_string()
    } else {
        humanize_name(name)
    }
}

fn humanize_name(raw: &str) -> String {
    let cleaned = raw.replace(['_', '-'], " ");
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "Item".to_string();
    }
    let has_upper = collapsed.chars().any(|c| c.is_uppercase());
    if has_upper {
        collapsed
    } else {
        let mut chars = collapsed.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            None => collapsed,
        }
    }
}

fn slugify(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_end_matches('-').to_string()
}

fn unique_slug(base: &str, used: &mut HashSet<String>) -> String {
    let root = if base.is_empty() { "item" } else { base };
    if used.insert(root.to_string()) {
        return root.to_string();
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{root}-{n}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

fn fnv1a_update(hash: &mut u64, bytes: &[u8]) {
    for &byte in bytes {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(0x100000001b3);
    }
}

fn make_board_id(root_canon: &Path, title: &str, sections: &[Section]) -> Result<String, String> {
    let mut media_paths = BTreeSet::new();
    for section in sections {
        for item in &section.items {
            for media in [&item.before, &item.after, &item.media].into_iter().flatten() {
                media_paths.insert(media.path.as_str());
            }
        }
    }

    let mut hash: u64 = 0xcbf29ce484222325;
    fnv1a_update(&mut hash, root_canon.to_string_lossy().as_bytes());
    fnv1a_update(&mut hash, b"\0");
    fnv1a_update(&mut hash, title.as_bytes());
    fnv1a_update(&mut hash, b"\0");

    let mut buf = [0u8; 64 * 1024];
    for rel_path in media_paths {
        fnv1a_update(&mut hash, rel_path.as_bytes());
        fnv1a_update(&mut hash, b"\0");

        let full_path = root_canon.join(rel_path);
        let mut file = fs::File::open(&full_path)
            .map_err(|e| format!("Failed to hash {}: {e}", full_path.display()))?;
        let mut total_len: u64 = 0;
        loop {
            let n = file
                .read(&mut buf)
                .map_err(|e| format!("Failed to read {}: {e}", full_path.display()))?;
            if n == 0 {
                break;
            }
            total_len += n as u64;
            fnv1a_update(&mut hash, &buf[..n]);
        }
        fnv1a_update(&mut hash, &total_len.to_le_bytes());
        fnv1a_update(&mut hash, b"\0");
    }

    let slug = slugify(title);
    let prefix = if slug.is_empty() { "board" } else { &slug };
    Ok(format!("{prefix}-{:012x}", hash >> 16))
}

pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let (mut i, mut j) = (0, 0);

    while i < ab.len() && j < bb.len() {
        if ab[i].is_ascii_digit() && bb[j].is_ascii_digit() {
            let i0 = i;
            while i < ab.len() && ab[i].is_ascii_digit() {
                i += 1;
            }
            let j0 = j;
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1;
            }
            let na = &ab[i0..i];
            let nb = &bb[j0..j];
            let ta = strip_leading_zeros(na);
            let tb = strip_leading_zeros(nb);
            let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
            if ord != Ordering::Equal {
                return ord;
            }
            if na.len() != nb.len() {
                return na.len().cmp(&nb.len());
            }
        } else {
            let ca = ab[i].to_ascii_lowercase();
            let cb = bb[j].to_ascii_lowercase();
            if ca != cb {
                return ca.cmp(&cb);
            }
            i += 1;
            j += 1;
        }
    }
    ab.len().cmp(&bb.len()).then_with(|| a.cmp(b))
}

fn strip_leading_zeros(digits: &[u8]) -> &[u8] {
    let mut k = 0;
    while k + 1 < digits.len() && digits[k] == b'0' {
        k += 1;
    }
    &digits[k..]
}

fn format_utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_utc_timestamp(secs)
}

fn format_utc_timestamp(secs: u64) -> String {
    // Howard Hinnant's civil-from-days algorithm keeps timestamp formatting dependency-free.
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let n = COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
            let dir = env::temp_dir().join(format!(
                "reviewboard-test-{label}-{}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, rel: &str, bytes: &[u8]) {
            let p = self.0.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(p, bytes).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn scans_before_after_folders_notes_and_subsections() {
        let tmp = TempDir::new("folders");
        tmp.write("notes.md", b"Opening pass captures.");
        tmp.write("Before/valley.png", b"png-a");
        tmp.write("After/valley.png", b"png-b");
        tmp.write("valley.md", b"Wider clear sightline.");
        tmp.write("After/camp.png", b"png-camp");
        tmp.write("Voices/line_2.ogg", b"ogg-2");
        tmp.write("Voices/line_10.ogg", b"ogg-10");
        tmp.write("Crash site/Before/edge #1.png", b"png-e1");
        tmp.write("Crash site/After/edge #1.png", b"png-e2");

        let board = load_board(&LoadOptions {
            input_dir: tmp.0.clone(),
            output_file: tmp.0.join("reviewboard.html"),
            manifest_path: None,
            title_override: Some("Opening Pass".to_string()),
        })
        .unwrap();

        assert_eq!(board.title, "Opening Pass");
        assert_eq!(board.summary.as_deref(), Some("Opening pass captures."));
        assert_eq!(board.sections.len(), 3);
        assert_eq!(board.sections[0].title.as_deref(), Some("Main"));
        assert_eq!(board.sections[0].items.len(), 2);

        let camp = &board.sections[0].items[0];
        assert_eq!(camp.kind, ItemKind::Image);
        assert_eq!(camp.media.as_ref().unwrap().path, "After/camp.png");

        let valley = &board.sections[0].items[1];
        assert_eq!(valley.kind, ItemKind::ImagePair);
        assert_eq!(valley.before.as_ref().unwrap().src, "Before/valley.png");
        assert_eq!(valley.after.as_ref().unwrap().src, "After/valley.png");
        assert_eq!(valley.note.as_deref(), Some("Wider clear sightline."));

        let crash = &board.sections[1];
        assert_eq!(crash.title.as_deref(), Some("Crash site"));
        assert_eq!(crash.items[0].kind, ItemKind::ImagePair);
        assert_eq!(
            crash.items[0].before.as_ref().unwrap().src,
            "Crash%20site/Before/edge%20%231.png"
        );
        assert_eq!(
            crash.items[0].before.as_ref().unwrap().path,
            "Crash site/Before/edge #1.png"
        );

        let voices = &board.sections[2];
        assert_eq!(voices.title.as_deref(), Some("Voices"));
        assert_eq!(voices.items[0].title, "Line 2");
        assert_eq!(voices.items[1].title, "Line 10");
        assert_eq!(voices.items[0].kind, ItemKind::Audio);
    }

    #[test]
    fn scans_inline_suffix_and_prefix_pairs() {
        let tmp = TempDir::new("inline-pairs");
        tmp.write("hud-before.png", b"a");
        tmp.write("hud-after.png", b"b");
        tmp.write("hud.txt", b"Updated health bar.");
        tmp.write("before_rover.mp4", b"v1");
        tmp.write("after_rover.mp4", b"v2");

        let board = load_board(&LoadOptions {
            input_dir: tmp.0.clone(),
            output_file: tmp.0.join("out/board.html"),
            manifest_path: None,
            title_override: None,
        })
        .unwrap();

        assert_eq!(board.sections.len(), 1);
        assert_eq!(board.sections[0].title, None);
        assert_eq!(board.sections[0].items.len(), 2);

        let hud = &board.sections[0].items[0];
        assert_eq!(hud.kind, ItemKind::ImagePair);
        assert_eq!(hud.before.as_ref().unwrap().src, "../hud-before.png");
        assert_eq!(hud.before.as_ref().unwrap().path, "hud-before.png");
        assert_eq!(hud.note.as_deref(), Some("Updated health bar."));

        let rover = &board.sections[0].items[1];
        assert_eq!(rover.kind, ItemKind::VideoPair);
        assert_eq!(rover.after.as_ref().unwrap().src, "../after_rover.mp4");
    }

    #[test]
    fn manifest_overrides_and_include_unlisted() {
        let tmp = TempDir::new("manifest");
        tmp.write("a.png", b"a");
        tmp.write("b.png", b"b");
        tmp.write("extra.mp4", b"v");
        tmp.write(
            "reviewboard.toml",
            br#"
title = "HUD Audit"
summary = "Check alignment."
include_unlisted = true

[[sections]]
title = "Main HUD"
description = "1440p captures"

[[sections.items]]
title = "Oxygen gauge"
before = "a.png"
after = "b.png"
before_label = "Old"
after_label = "New"
note = "Raised contrast."
meta = { resolution = "1440p" }
"#,
        );

        let board = load_board(&LoadOptions {
            input_dir: tmp.0.clone(),
            output_file: tmp.0.join("review.html"),
            manifest_path: None,
            title_override: None,
        })
        .unwrap();

        assert_eq!(board.title, "HUD Audit");
        assert_eq!(board.sections.len(), 2);
        let item = &board.sections[0].items[0];
        assert_eq!(item.title, "Oxygen gauge");
        assert_eq!(item.before.as_ref().unwrap().label.as_deref(), Some("Old"));
        assert_eq!(item.after.as_ref().unwrap().label.as_deref(), Some("New"));
        assert_eq!(
            item.meta.get("resolution").map(String::as_str),
            Some("1440p")
        );
        assert_eq!(board.sections[1].items.len(), 1);
        assert_eq!(board.sections[1].items[0].kind, ItemKind::Video);
    }

    #[test]
    fn rejects_path_traversal_and_mismatched_pairs() {
        let tmp = TempDir::new("security");
        let outside = tmp.0.parent().unwrap().join(format!(
            "reviewboard-outside-{}.png",
            std::process::id()
        ));
        fs::write(&outside, b"secret").unwrap();
        let outside_name = outside.file_name().unwrap().to_string_lossy().into_owned();

        tmp.write("a.png", b"a");
        tmp.write("b.mp4", b"b");
        tmp.write(
            "escape.toml",
            format!("[[items]]\nmedia = \"../{outside_name}\"\n").as_bytes(),
        );

        let err = load_board(&LoadOptions {
            input_dir: tmp.0.clone(),
            output_file: tmp.0.join("review.html"),
            manifest_path: Some(tmp.0.join("escape.toml")),
            title_override: None,
        })
        .unwrap_err();
        assert!(err.contains("escapes input directory"), "unexpected error: {err}");

        let _ = fs::remove_file(&outside);

        tmp.write(
            "mismatch.toml",
            b"[[items]]\nbefore = \"a.png\"\nafter = \"b.mp4\"\n",
        );
        let err = load_board(&LoadOptions {
            input_dir: tmp.0.clone(),
            output_file: tmp.0.join("review.html"),
            manifest_path: Some(tmp.0.join("mismatch.toml")),
            title_override: None,
        })
        .unwrap_err();
        assert!(err.contains("Mismatched media types"), "unexpected error: {err}");
    }

    #[test]
    fn metadata_only_manifest_still_scans_folder() {
        let tmp = TempDir::new("meta-only");
        tmp.write("reviewboard.toml", b"title = \"Custom Title\"\nsummary = \"Short intro\"\n");
        tmp.write("Before/a.png", b"1");
        tmp.write("After/a.png", b"2");

        let board = load_board(&LoadOptions {
            input_dir: tmp.0.clone(),
            output_file: tmp.0.join("reviewboard.html"),
            manifest_path: None,
            title_override: None,
        })
        .unwrap();

        assert_eq!(board.title, "Custom Title");
        assert_eq!(board.summary.as_deref(), Some("Short intro"));
        assert_eq!(board.sections.len(), 1);
        assert_eq!(board.sections[0].items.len(), 1);
        assert_eq!(board.sections[0].items[0].kind, ItemKind::ImagePair);
    }

    #[test]
    fn board_id_changes_when_asset_bytes_change_but_not_on_note_edits() {
        let tmp = TempDir::new("board-id-hash");
        tmp.write("Before/shot.png", b"before-v1");
        tmp.write("After/shot.png", b"after-v1");
        tmp.write("shot.md", b"First note");

        let load = || {
            load_board(&LoadOptions {
                input_dir: tmp.0.clone(),
                output_file: tmp.0.join("reviewboard.html"),
                manifest_path: None,
                title_override: None,
            })
            .unwrap()
            .id
        };

        let id_initial = load();
        assert_eq!(load(), id_initial);

        tmp.write("shot.md", b"Edited note only");
        assert_eq!(load(), id_initial);

        tmp.write("After/shot.png", b"after-v2");
        assert_ne!(load(), id_initial);
    }

    #[test]
    fn formats_known_utc_timestamps() {
        assert_eq!(format_utc_timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc_timestamp(1_798_156_800), "2026-12-25T00:00:00Z");
    }
}
