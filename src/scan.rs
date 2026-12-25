use crate::model::{
    Board, Item, Manifest, ManifestItem, MediaKind, MediaRef, Section, Shape,
};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Larger text files would make the page slow to compare.
const MAX_TEXT: u64 = 2 * 1024 * 1024;

/// Media that browsers can't show or this tool doesn't handle. Named in a warning instead of vanishing.
const UNSUPPORTED: [&str; 17] = [
    "heic", "heif", "tif", "tiff", "bmp", "psd", "exr", "tga", "mkv", "avi", "wmv", "flv", "mpg",
    "mpeg", "aac", "aiff", "wma",
];

pub struct LoadOptions {
    pub input_dir: PathBuf,
    pub manifest_path: Option<PathBuf>,
    pub title_override: Option<String>,
}

#[derive(Debug)]
pub struct Loaded {
    pub board: Board,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Before,
    After,
}

/// Files that share a name and kind, split by side.
#[derive(Default)]
struct Group {
    stem: String,
    before: Vec<PathBuf>,
    after: Vec<PathBuf>,
}

#[derive(Default)]
struct Listing {
    before: Option<PathBuf>,
    after: Option<PathBuf>,
    dirs: Vec<(String, PathBuf)>,
    media: Vec<(PathBuf, MediaKind)>,
    /// Everything else that might be text. Read only where a text item can come from.
    others: Vec<PathBuf>,
}

struct Builder {
    root: PathBuf,
    consumed: HashSet<PathBuf>,
    seen_dirs: HashSet<PathBuf>,
    item_ids: HashSet<String>,
    notes: Vec<PathBuf>,
    used_notes: HashSet<PathBuf>,
    warnings: Vec<String>,
}

pub fn load_board(opts: &LoadOptions) -> Result<Loaded, String> {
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

    let root = fs::canonicalize(&opts.input_dir)
        .map_err(|e| format!("Failed to resolve {}: {e}", opts.input_dir.display()))?;
    let manifest = load_manifest(&root, opts.manifest_path.as_deref())?.unwrap_or_default();
    let mut builder = Builder {
        consumed: HashSet::new(),
        seen_dirs: HashSet::from([root.clone()]),
        item_ids: HashSet::new(),
        notes: Vec::new(),
        used_notes: HashSet::new(),
        warnings: Vec::new(),
        root,
    };

    let title = clean(opts.title_override.as_deref())
        .or_else(|| clean(manifest.title.as_deref()))
        .or_else(|| {
            let name = builder.root.file_name()?;
            Some(humanize_name(&name.to_string_lossy()))
        })
        .unwrap_or_else(|| "Review Board".to_string());

    let summary_files = ["overview.md", "notes.md"].map(|name| builder.root.join(name));
    let summary = if manifest.summary.is_some() {
        // An empty summary is a way to ask for none.
        builder.used_notes.extend(summary_files);
        clean(manifest.summary.as_deref())
    } else {
        summary_files.iter().find_map(|path| builder.read_note(path))
    };

    let mut sections = Vec::new();
    if !manifest.items.is_empty() {
        let alone = manifest.sections.is_empty() && !manifest.include_unlisted;
        sections.push(Section {
            title: (!alone).then(|| "Main".to_string()),
            description: None,
            items: builder.manifest_items(&manifest.items)?,
        });
    }
    for (index, section) in manifest.sections.iter().enumerate() {
        let title = clean(section.title.as_deref());
        if section.items.is_empty() {
            return Err(format!(
                "Manifest section {} has no items. Put its items under [[sections.items]], or remove the section",
                title.map_or_else(|| (index + 1).to_string(), |t| format!("\"{t}\""))
            ));
        }
        sections.push(Section {
            title,
            description: clean(section.description.as_deref()),
            items: builder.manifest_items(&section.items)?,
        });
    }
    if sections.is_empty() || manifest.include_unlisted {
        let scanned = builder.scan_root(!sections.is_empty())?;
        sections.extend(scanned);
    }

    if sections.iter().all(|s| s.items.is_empty()) {
        return Err(format!(
            "No supported media files found in {}",
            builder.root.display()
        ));
    }

    for note in std::mem::take(&mut builder.notes) {
        if !builder.used_notes.contains(&note) {
            let path = builder.display(&note);
            builder.warn(format!("Note not used, no item matches its name: {path}"));
        }
    }

    Ok(Loaded {
        board: Board {
            title,
            summary,
            generated_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            source_dir: builder.root.to_string_lossy().into_owned(),
            sections,
        },
        warnings: builder.warnings,
    })
}

fn clean(text: Option<&str>) -> Option<String> {
    text.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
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

impl Builder {
    fn warn(&mut self, text: String) {
        self.warnings.push(text);
    }

    fn display(&self, path: &Path) -> String {
        display_rel_path(path.strip_prefix(&self.root).unwrap_or(path))
    }

    fn manifest_items(&mut self, entries: &[ManifestItem]) -> Result<Vec<Item>, String> {
        entries.iter().map(|entry| self.manifest_item(entry)).collect()
    }

    fn manifest_item(&mut self, entry: &ManifestItem) -> Result<Item, String> {
        let label = |text: &Option<String>, fallback: &str| {
            Some(clean(text.as_deref()).unwrap_or_else(|| fallback.to_string()))
        };
        let (shape, files) = match (&entry.before, &entry.after, &entry.media, &entry.options) {
            (Some(before), Some(after), None, None) => (
                Shape::Pair,
                vec![
                    (before, label(&entry.before_label, "Before")),
                    (after, label(&entry.after_label, "After")),
                ],
            ),
            (None, None, Some(media), None) => {
                (Shape::Single, vec![(media, clean(entry.label.as_deref()))])
            }
            (None, None, None, Some(options)) => {
                let labels = entry.option_labels.as_deref().unwrap_or_default();
                if options.len() < 2 {
                    return Err("Manifest `options` needs at least two files".to_string());
                }
                if !labels.is_empty() && labels.len() != options.len() {
                    return Err(format!(
                        "Manifest `option_labels` has {} labels for {} options",
                        labels.len(),
                        options.len()
                    ));
                }
                let named = options.iter().enumerate().map(|(i, option)| {
                    let own = clean(labels.get(i).map(String::as_str));
                    (option, own.or_else(|| Some(default_title(Path::new(option), false))))
                });
                (Shape::Choice, named.collect())
            }
            _ => {
                return Err(format!(
                    "Manifest item {:?} must set exactly one of `media`, both `before` and `after`, or `options`",
                    entry.title.as_deref().or(entry.id.as_deref()).unwrap_or("without a title")
                ));
            }
        };

        let mut kind = None;
        let mut resolved = Vec::with_capacity(files.len());
        for (raw, label) in files {
            let path = safe_resolve_under(&self.root, raw)?;
            let this = classify_media(&path)
                .or_else(|| is_text(&path).then_some(MediaKind::Text))
                .ok_or_else(|| format!("Unsupported media file, or text over 2 MB: {raw}"))?;
            if *kind.get_or_insert(this) != this {
                return Err(format!("Mismatched media types in one item: {raw}"));
            }
            resolved.push((path, label));
        }
        let kind = kind.ok_or("Manifest item has no files")?;

        let last = &resolved[resolved.len() - 1].0;
        let title = clean(entry.title.as_deref()).unwrap_or_else(|| default_title(last, shape == Shape::Pair));
        for (set, needs, field) in [
            (entry.label.is_some(), Shape::Single, "label"),
            (entry.before_label.is_some(), Shape::Pair, "before_label"),
            (entry.after_label.is_some(), Shape::Pair, "after_label"),
            (entry.option_labels.is_some(), Shape::Choice, "option_labels"),
        ] {
            if set && needs != shape {
                self.warn(format!("`{field}` has no effect on this type of item: {title}"));
            }
        }

        let mut item = self.item(title, kind, shape, resolved, clean(entry.note.as_deref()))?;
        if let Some(id) = entry.id.as_deref().map(slugify).filter(|id| !id.is_empty()) {
            self.item_ids.remove(&item.id);
            item.id = unique_slug(&id, &mut self.item_ids);
        }
        item.meta = entry.meta.clone();
        Ok(item)
    }

    fn item(
        &mut self,
        title: String,
        kind: MediaKind,
        shape: Shape,
        paths: Vec<(PathBuf, Option<String>)>,
        note: Option<String>,
    ) -> Result<Item, String> {
        // Look even when the manifest has its own note, so the file it replaces doesn't count as unused.
        let found = match shape {
            Shape::Choice => None,
            _ => paths.last().and_then(|(path, _)| self.find_note(path, kind, shape == Shape::Pair)),
        };
        let note = note.or(found);
        let mut files = Vec::with_capacity(paths.len());
        for (path, label) in paths {
            files.push(self.media_ref(&path, kind, label)?);
            if kind == MediaKind::Text {
                self.used_notes.insert(path.clone());
            }
            self.consumed.insert(path);
        }
        if shape == Shape::Pair && files[0].hash == files[1].hash {
            self.warn(format!(
                "Before and after are the same file content, so check the new capture: {}",
                files[1].path
            ));
        }
        Ok(Item {
            id: unique_slug(&slugify(&title), &mut self.item_ids),
            title,
            kind,
            shape,
            files,
            note,
            meta: BTreeMap::new(),
        })
    }

    fn media_ref(&self, path: &Path, kind: MediaKind, label: Option<String>) -> Result<MediaRef, String> {
        let hash = hash_file(path)?;
        // Text always goes out as plain text, whatever the file is.
        let extension = if kind == MediaKind::Text { "txt".to_string() } else { extension(path) };
        Ok(MediaRef {
            src: format!("{hash}.{extension}"),
            path: self.display(path),
            label,
            hash,
        })
    }

    fn read_note(&mut self, path: &Path) -> Option<String> {
        let text = clean(Some(&fs::read_to_string(path).ok()?))?;
        self.used_notes.insert(fs::canonicalize(path).ok()?);
        Some(text)
    }

    /// Looks beside the file, then under the shared name of an inline pair, then beside the
    /// `Before/` or `After/` folder at the same subfolder path.
    fn find_note(&mut self, media: &Path, kind: MediaKind, pair: bool) -> Option<String> {
        let parent = media.parent()?;
        let stem = stem_of(media);
        let mut bases = Vec::new();
        // Text files next to a text item are items themselves.
        if kind != MediaKind::Text {
            bases.push(parent.join(&stem));
        }
        if pair && let Some((shared, _)) = parse_pair_stem(&stem) {
            bases.push(parent.join(shared));
        }
        let folders: Vec<_> = parent.strip_prefix(&self.root).ok()?.components().collect();
        if let Some(at) = folders
            .iter()
            .position(|c| side_of_dir(&c.as_os_str().to_string_lossy()).is_some())
        {
            let mut base = self.root.clone();
            base.extend(&folders[..at]);
            base.extend(&folders[at + 1..]);
            bases.push(base.join(&stem));
        }
        for base in bases {
            for ext in ["md", "txt"] {
                let mut name = base.clone().into_os_string();
                name.push(format!(".{ext}"));
                let path = PathBuf::from(name);
                if !self.is_description(&path)
                    && let Some(text) = self.read_note(&path)
                {
                    return Some(text);
                }
            }
        }
        None
    }

    /// The board summary and the section descriptions, which never double as item notes.
    fn is_description(&self, path: &Path) -> bool {
        let Ok(rel) = path.strip_prefix(&self.root) else {
            return false;
        };
        let parts: Vec<_> = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect();
        match parts.as_slice() {
            [name] => name == "overview.md" || name == "notes.md",
            [dir, name] => name == "notes.md" && side_of_dir(dir).is_none(),
            _ => false,
        }
    }

    /// Reads one folder in natural order and warns about anything a reviewer would miss.
    fn list(&mut self, dir: &Path) -> Result<Listing, String> {
        let mut names = fs::read_dir(dir)
            .and_then(|entries| {
                entries
                    .map(|entry| entry.map(|e| e.file_name()))
                    .collect::<Result<Vec<_>, _>>()
            })
            .map_err(|e| format!("Failed to read {}: {e}", dir.display()))?;
        names.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));

        let mut out = Listing::default();
        let mut notes = Vec::new();
        for name in names {
            let path = dir.join(&name);
            let name = name.to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let shown = self.display(&path);
            let canon = match fs::canonicalize(&path) {
                Ok(canon) if canon.starts_with(&self.root) => canon,
                Ok(_) => {
                    self.warn(format!("Skipped a link that leads outside the input folder: {shown}"));
                    continue;
                }
                Err(e) => {
                    self.warn(format!("Skipped {shown}: {e}"));
                    continue;
                }
            };
            if canon.is_dir() {
                if matches!(name.as_str(), "target" | "node_modules" | "__pycache__") {
                    self.warn(format!("Skipped folder: {shown}"));
                } else if !self.seen_dirs.insert(canon.clone()) {
                    // A link back to a folder that is already on the board.
                } else {
                    match side_of_dir(&name) {
                        Some(Side::Before) if out.before.is_none() => out.before = Some(canon),
                        Some(Side::After) if out.after.is_none() => out.after = Some(canon),
                        _ => out.dirs.push((name, canon)),
                    }
                }
            } else if let Some(kind) = classify_media(&canon) {
                if !self.consumed.contains(&canon) {
                    out.media.push((canon, kind));
                }
            } else {
                let ext = extension(&canon);
                if UNSUPPORTED.contains(&ext.as_str()) {
                    self.warn(format!("Skipped unsupported media format: {shown}"));
                } else if matches!(ext.as_str(), "md" | "txt")
                    && !stem_of(&canon).eq_ignore_ascii_case("readme")
                {
                    notes.push(canon.clone());
                }
                if !UNSUPPORTED.contains(&ext.as_str()) && !self.consumed.contains(&canon) {
                    out.others.push(canon);
                }
            }
        }
        // Text files in folders without media are not meant for the board.
        if !out.media.is_empty() || out.before.is_some() || out.after.is_some() {
            self.notes.extend(notes);
        }
        Ok(out)
    }

    fn scan_root(&mut self, has_prior_sections: bool) -> Result<Vec<Section>, String> {
        let root = self.root.clone();
        let mut listing = self.list(&root)?;
        let dirs = std::mem::take(&mut listing.dirs);
        let root_items = self.scan_listing(listing, "")?;

        let mut sections = Vec::new();
        for (name, dir) in dirs {
            let items = self.scan_dir(&dir, "")?;
            if !items.is_empty() {
                sections.push(Section {
                    title: Some(humanize_dir_name(&name)),
                    description: self.read_note(&dir.join("notes.md")),
                    items,
                });
            }
        }
        if !root_items.is_empty() {
            let title = if has_prior_sections {
                Some("Additional items".to_string())
            } else {
                (!sections.is_empty()).then(|| "Main".to_string())
            };
            sections.insert(
                0,
                Section {
                    title,
                    description: None,
                    items: root_items,
                },
            );
        }
        Ok(sections)
    }

    /// Scans a folder and everything below it. Deeper folders show up in the item titles.
    fn scan_dir(&mut self, dir: &Path, prefix: &str) -> Result<Vec<Item>, String> {
        let mut listing = self.list(dir)?;
        let dirs = std::mem::take(&mut listing.dirs);
        let mut items = self.scan_listing(listing, prefix)?;
        for (name, dir) in dirs {
            let prefix = format!("{prefix}{} / ", humanize_dir_name(&name));
            items.extend(self.scan_dir(&dir, &prefix)?);
        }
        Ok(items)
    }

    fn scan_listing(&mut self, listing: Listing, prefix: &str) -> Result<Vec<Item>, String> {
        // 1. Before/ and After/ folders pair by relative path.
        let mut groups: BTreeMap<(String, MediaKind), Group> = BTreeMap::new();
        for (side, dir) in [(Side::Before, listing.before), (Side::After, listing.after)] {
            let Some(dir) = dir else { continue };
            let mut files = Vec::new();
            self.collect(&dir, "", &mut files)?;
            for (stem, path, kind) in files {
                add_to_group(&mut groups, stem, path, kind, side);
            }
        }
        let mut items = self.group_items(groups, prefix, true)?;

        // 2. Loose files pair by name, such as hud-before.png and hud-after.png.
        let mut groups: BTreeMap<(String, MediaKind), Group> = BTreeMap::new();
        let mut singles = Vec::new();
        let media_stems: HashSet<_> = listing.media.iter().map(|(path, _)| stem_of(path)).collect();
        for (path, kind) in listing.media {
            match parse_pair_stem(&stem_of(&path)) {
                Some((base, side)) => add_to_group(&mut groups, base, path, kind, side),
                None => singles.push((stem_of(&path), path, kind)),
            }
        }
        // Text pairs only when both sides exist, because loose text files are usually notes.
        for path in listing.others.iter().filter(|path| !media_stems.contains(&stem_of(path))) {
            if let Some((base, side)) = parse_pair_stem(&stem_of(path)) {
                let name = with_extension_of(&base, path);
                add_to_group(&mut groups, name, path.clone(), MediaKind::Text, side);
            }
        }
        groups.retain(|(_, kind), group| {
            *kind != MediaKind::Text
                || (!group.before.is_empty()
                    && !group.after.is_empty()
                    && group.before.iter().chain(&group.after).all(|path| is_text(path)))
        });
        // Half a pair keeps its full name and sorts with the other loose files.
        groups.retain(|(_, kind), group| {
            let paired = !group.before.is_empty() && !group.after.is_empty();
            if !paired {
                let files = group.before.drain(..).chain(group.after.drain(..));
                singles.extend(files.map(|path| (stem_of(&path), path, *kind)));
            }
            paired
        });
        let mut loose = Vec::new();
        for (key, group) in groups {
            let stem = group.stem.clone();
            let found = self.group_items(BTreeMap::from([(key, group)]), prefix, false)?;
            loose.extend(found.into_iter().map(|item| (stem.clone(), item)));
        }
        for (stem, path, kind) in singles {
            let title = format!("{prefix}{}", humanize_name(&stem));
            let item = self.item(title, kind, Shape::Single, vec![(path, None)], None)?;
            loose.push((stem, item));
        }
        loose.sort_by(|a, b| natural_cmp(&a.0, &b.0));
        items.extend(loose.into_iter().map(|(_, item)| item));
        Ok(items)
    }

    fn collect(
        &mut self,
        dir: &Path,
        prefix: &str,
        out: &mut Vec<(String, PathBuf, MediaKind)>,
    ) -> Result<(), String> {
        let listing = self.list(dir)?;
        let media_stems: HashSet<_> = listing.media.iter().map(|(path, _)| stem_of(path)).collect();
        for (path, kind) in listing.media {
            out.push((format!("{prefix}{}", stem_of(&path)), path, kind));
        }
        for path in listing.others {
            let note = matches!(extension(&path).as_str(), "md" | "txt");
            if note && media_stems.contains(&stem_of(&path)) {
                continue;
            }
            if is_text(&path) {
                let name = with_extension_of(&stem_of(&path), &path);
                out.push((format!("{prefix}{name}"), path, MediaKind::Text));
            } else {
                let shown = self.display(&path);
                self.warn(format!("Skipped a file that isn't an image, video, sound or text up to 2 MB: {shown}"));
            }
        }
        let nested = [("Before", listing.before), ("After", listing.after)]
            .into_iter()
            .filter_map(|(name, dir)| Some((name.to_string(), dir?)));
        for (name, dir) in listing.dirs.into_iter().chain(nested) {
            self.collect(&dir, &format!("{prefix}{name}/"), out)?;
        }
        Ok(())
    }

    fn group_items(
        &mut self,
        groups: BTreeMap<(String, MediaKind), Group>,
        prefix: &str,
        nested_names: bool,
    ) -> Result<Vec<Item>, String> {
        let mut groups: Vec<_> = groups.into_iter().collect();
        groups.sort_by(|a, b| natural_cmp(&a.0.0, &b.0.0).then(a.0.1.cmp(&b.0.1)));

        let mut items = Vec::new();
        for ((_, kind), mut group) in groups {
            let name = if kind == MediaKind::Text {
                // File names mean something as they are, so only the folders get prettier.
                match group.stem.rsplit_once('/') {
                    Some((folders, name)) => format!("{} / {name}", humanize_rel_stem(folders)),
                    None => group.stem.clone(),
                }
            } else if nested_names {
                humanize_rel_stem(&group.stem)
            } else {
                humanize_name(&group.stem)
            };
            let title = format!("{prefix}{name}");
            let paired = !group.before.is_empty() && !group.after.is_empty();
            if paired {
                // With shot.png and shot.jpg on one side, pair the one that matches the other side.
                let (b, a) = group
                    .before
                    .iter()
                    .enumerate()
                    .find_map(|(b, before)| {
                        let same = |after: &PathBuf| extension(after) == extension(before);
                        Some((b, group.after.iter().position(same)?))
                    })
                    .unwrap_or((0, 0));
                let files = vec![
                    (group.before.remove(b), Some("Before".to_string())),
                    (group.after.remove(a), Some("After".to_string())),
                ];
                items.push(self.item(title.clone(), kind, Shape::Pair, files, None)?);
            }
            for (label, paths) in [("Before", group.before), ("After", group.after)] {
                for path in paths {
                    if paired {
                        let shown = self.display(&path);
                        self.warn(format!(
                            "Shown on its own, because another file has the same name: {shown}"
                        ));
                    }
                    let files = vec![(path, Some(label.to_string()))];
                    items.push(self.item(title.clone(), kind, Shape::Single, files, None)?);
                }
            }
        }
        Ok(items)
    }
}

fn add_to_group(
    groups: &mut BTreeMap<(String, MediaKind), Group>,
    stem: String,
    path: PathBuf,
    kind: MediaKind,
    side: Side,
) {
    let group = groups.entry((stem.to_lowercase(), kind)).or_default();
    match side {
        Side::Before => group.before.push(path),
        Side::After => group.after.push(path),
    }
    group.stem = stem;
}

fn side_of_dir(name: &str) -> Option<Side> {
    match name.to_ascii_lowercase().as_str() {
        "before" => Some(Side::Before),
        "after" => Some(Side::After),
        _ => None,
    }
}

fn stem_of(path: &Path) -> String {
    path.file_stem()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned())
}

fn extension(path: &Path) -> String {
    path.extension()
        .map_or_else(String::new, |e| e.to_string_lossy().to_ascii_lowercase())
}

/// UTF-8 without zero bytes, and small enough to compare on a page.
fn is_text(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.len() <= MAX_TEXT)
        && fs::read(path).is_ok_and(|bytes| !bytes.contains(&0) && std::str::from_utf8(&bytes).is_ok())
}

fn with_extension_of(stem: &str, path: &Path) -> String {
    match path.extension() {
        Some(extension) => format!("{stem}.{}", extension.to_string_lossy()),
        None => stem.to_string(),
    }
}

fn default_title(path: &Path, pair: bool) -> String {
    let mut stem = stem_of(path);
    if pair && let Some((base, _)) = parse_pair_stem(&stem) {
        stem = base;
    }
    match classify_media(path) {
        Some(_) => humanize_name(&stem),
        None => with_extension_of(&stem, path),
    }
}

fn classify_media(path: &Path) -> Option<MediaKind> {
    match extension(path).as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "avif" | "svg" => Some(MediaKind::Image),
        "mp4" | "webm" | "mov" | "m4v" => Some(MediaKind::Video),
        "ogg" | "mp3" | "wav" | "flac" | "m4a" | "opus" => Some(MediaKind::Audio),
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

pub fn slugify(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_alphanumeric() {
            out.extend(ch.to_lowercase());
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

const FNV_START: u64 = 0xcbf29ce484222325;

pub fn hash_file(path: &Path) -> Result<String, String> {
    let failed = |e| format!("Failed to read {}: {e}", path.display());
    let mut file = fs::File::open(path).map_err(failed)?;
    let mut hash = FNV_START;
    let mut buf = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buf).map_err(failed)? {
            0 => return Ok(format!("{hash:016x}")),
            n => fnv1a_update(&mut hash, &buf[..n]),
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let n = COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
            let dir = env::temp_dir().join(format!("reviewboard-scan-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        /// Creates files whose content is their own path, so no two are the same.
        fn with(files: &[&str]) -> Self {
            let tmp = Self::new();
            for file in files {
                tmp.write(file, file);
            }
            tmp
        }

        fn write(&self, rel: &str, text: &str) {
            let path = self.0.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn try_load(&self, manifest: Option<&str>) -> Result<Loaded, String> {
            load_board(&LoadOptions {
                input_dir: self.0.clone(),
                manifest_path: manifest.map(|name| self.0.join(name)),
                title_override: None,
            })
        }

        fn load(&self) -> Loaded {
            self.try_load(None).unwrap()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// One line per item: section, title, shape, then each path with its label.
    fn outline(loaded: &Loaded) -> Vec<String> {
        let mut out = Vec::new();
        for section in &loaded.board.sections {
            for item in &section.items {
                let files: Vec<_> = item
                    .files
                    .iter()
                    .map(|f| format!("{}={}", f.label.as_deref().unwrap_or("-"), f.path))
                    .collect();
                out.push(format!(
                    "{}: {} {:?} {}",
                    section.title.as_deref().unwrap_or("-"),
                    item.title,
                    item.shape,
                    files.join(" ")
                ));
            }
        }
        out
    }

    #[test]
    fn scans_folders_sections_and_notes() {
        let tmp = TempDir::with(&[
            "Before/valley.png",
            "After/valley.png",
            "After/camp.png",
            "Voices/line_2.ogg",
            "Voices/line_10.ogg",
            "Crash site/Before/edge #1.png",
            "Crash site/After/edge #1.png",
        ]);
        tmp.write("notes.md", "Opening pass.");
        tmp.write("valley.md", "Wider sightline.");
        tmp.write("Voices/notes.md", "New takes.");
        let loaded = tmp.load();
        assert_eq!(
            outline(&loaded),
            [
                "Main: camp Single After=After/camp.png",
                "Main: valley Pair Before=Before/valley.png After=After/valley.png",
                "Crash site: edge #1 Pair Before=Crash site/Before/edge #1.png After=Crash site/After/edge #1.png",
                "Voices: line 2 Single -=Voices/line_2.ogg",
                "Voices: line 10 Single -=Voices/line_10.ogg",
            ]
            .map(|line| {
                // Titles start with a capital.
                let (section, rest) = line.split_once(": ").unwrap();
                format!("{section}: {}{}", rest[..1].to_uppercase(), &rest[1..])
            })
        );
        assert_eq!(loaded.board.summary.as_deref(), Some("Opening pass."));
        assert_eq!(loaded.board.sections[0].items[1].note.as_deref(), Some("Wider sightline."));
        assert_eq!(loaded.board.sections[2].description.as_deref(), Some("New takes."));
        assert_eq!(loaded.warnings, Vec::<String>::new());
    }

    #[test]
    fn pairs_by_file_name_for_every_kind() {
        let tmp = TempDir::with(&[
            "hud-before.png",
            "hud-after.png",
            "before_rover.mp4",
            "after_rover.mp4",
            "voice.before.ogg",
            "voice.after.ogg",
            "lonely-before.png",
        ]);
        tmp.write("hud.txt", "Updated bar.");
        let loaded = tmp.load();
        assert_eq!(
            outline(&loaded),
            [
                "-: Hud Pair Before=hud-before.png After=hud-after.png",
                "-: Lonely before Single -=lonely-before.png",
                "-: Rover Pair Before=before_rover.mp4 After=after_rover.mp4",
                "-: Voice Pair Before=voice.before.ogg After=voice.after.ogg",
            ]
        );
        assert_eq!(loaded.board.sections[0].items[0].note.as_deref(), Some("Updated bar."));
    }

    #[test]
    fn keeps_every_file_that_shares_a_name() {
        let tmp = TempDir::with(&[
            "Before/shot.png",
            "After/shot.png",
            "Before/shot.mp4",
            "After/shot.mp4",
            "After/shot.jpg",
        ]);
        let loaded = tmp.load();
        assert_eq!(
            outline(&loaded),
            [
                "-: Shot Pair Before=Before/shot.png After=After/shot.png",
                "-: Shot Single After=After/shot.jpg",
                "-: Shot Pair Before=Before/shot.mp4 After=After/shot.mp4",
            ]
        );
        assert_eq!(loaded.warnings.len(), 1);
        assert!(loaded.warnings[0].contains("After/shot.jpg"));
    }

    #[test]
    fn pairs_deep_folders_and_matches_notes_by_subfolder() {
        let tmp = TempDir::with(&[
            "UI/Menu/Before/x.png",
            "UI/Menu/After/x.png",
            "Before/day/shot.png",
            "After/day/shot.png",
            "Before/night/shot.png",
            "After/night/shot.png",
        ]);
        tmp.write("day/shot.md", "Only for day.");
        let loaded = tmp.load();
        assert_eq!(
            outline(&loaded),
            [
                "Main: Day / Shot Pair Before=Before/day/shot.png After=After/day/shot.png",
                "Main: Night / Shot Pair Before=Before/night/shot.png After=After/night/shot.png",
                "UI: Menu / X Pair Before=UI/Menu/Before/x.png After=UI/Menu/After/x.png",
            ]
        );
        let notes: Vec<_> = loaded.board.sections[0].items.iter().map(|i| i.note.as_deref()).collect();
        assert_eq!(notes, [Some("Only for day."), None]);
    }

    #[test]
    fn warns_about_what_it_leaves_out() {
        let tmp = TempDir::with(&["Before/a.png", "After/a.png", "After/b.mkv", "target/c.png"]);
        tmp.write("After/a.png", "Before/a.png");
        tmp.write("typo.md", "Lost");
        tmp.write("README.md", "About the project");
        let loaded = tmp.load();
        assert_eq!(
            loaded.warnings,
            [
                "Skipped folder: target",
                "Skipped unsupported media format: After/b.mkv",
                "Before and after are the same file content, so check the new capture: After/a.png",
                "Note not used, no item matches its name: typo.md",
            ]
        );
        assert_eq!(loaded.board.summary, None);
    }

    #[cfg(unix)]
    #[test]
    fn survives_link_loops_and_names_outside_links() {
        let tmp = TempDir::with(&["Before/sub/x.png"]);
        let outside = TempDir::with(&["y.png"]);
        std::os::unix::fs::symlink(tmp.0.join("Before"), tmp.0.join("Before/sub/back")).unwrap();
        std::os::unix::fs::symlink(outside.0.join("y.png"), tmp.0.join("Before/y.png")).unwrap();
        let loaded = tmp.load();
        assert_eq!(outline(&loaded), ["-: Sub / X Single Before=Before/sub/x.png"]);
        assert_eq!(
            loaded.warnings,
            ["Skipped a link that leads outside the input folder: Before/y.png"]
        );
    }

    #[test]
    fn manifest_sets_items_options_and_defaults() {
        let tmp = TempDir::with(&["a.png", "hud-before.png", "hud-after.png", "extra.mp4", "logos/red.png"]);
        tmp.write("hud.md", "Shared note.");
        tmp.write("a.md", "Replaced by the manifest.");
        tmp.write("notes.md", "Not wanted.");
        tmp.write(
            "reviewboard.toml",
            r#"
title = "HUD audit"
summary = ""
include_unlisted = true

[[sections]]
id = "old-manifests-set-this"
title = "Main HUD"

[[sections.items]]
before = "hud-before.png"
after = "hud-after.png"
after_label = "New"
meta = { resolution = "1440p" }

[[sections.items]]
media = "a.png"
note = "Own note."

[[sections.items]]
id = "logo"
title = "Logo"
options = ["a.png", "logos/red.png"]
option_labels = ["Plain", ""]
label = "no effect"
"#,
        );
        let loaded = tmp.load();
        assert_eq!(loaded.board.title, "HUD audit");
        assert_eq!(loaded.board.summary, None);
        assert_eq!(
            outline(&loaded),
            [
                "Main HUD: Hud Pair Before=hud-before.png New=hud-after.png",
                "Main HUD: A Single -=a.png",
                "Main HUD: Logo Choice Plain=a.png Red=logos/red.png",
                "Additional items: Extra Single -=extra.mp4",
            ]
        );
        let hud = &loaded.board.sections[0].items[0];
        assert_eq!(hud.note.as_deref(), Some("Shared note."));
        assert_eq!(hud.meta["resolution"], "1440p");
        assert_eq!(loaded.warnings, ["`label` has no effect on this type of item: Logo"]);
    }

    #[test]
    fn manifest_mistakes_say_what_is_wrong() {
        let tmp = TempDir::with(&["a.png", "b.mp4"]);
        let outside = TempDir::with(&["secret.png"]);
        let escape = format!("../{}/secret.png", outside.0.file_name().unwrap().to_string_lossy());
        for (manifest, expected) in [
            (format!("[[items]]\nmedia = \"{escape}\"\n"), "escapes input directory"),
            ("[[items]]\nbefore = \"a.png\"\nafter = \"b.mp4\"\n".into(), "Mismatched media types"),
            ("[[items]]\ntitle = \"X\"\nbefore = \"a.png\"\n".into(), "\"X\" must set exactly one of"),
            ("[[items]]\noptions = [\"a.png\"]\n".into(), "at least two files"),
            (
                "[[items]]\noptions = [\"a.png\", \"a.png\"]\noption_labels = [\"A\"]\n".into(),
                "1 labels for 2 options",
            ),
            ("[[sections]]\ntitle = \"HUD\"\n[[items]]\nmedia = \"a.png\"\n".into(), "\"HUD\" has no items"),
        ] {
            tmp.write("m.toml", &manifest);
            let error = tmp.try_load(Some("m.toml")).unwrap_err();
            assert!(error.contains(expected), "expected {expected:?} in {error:?}");
        }
    }

    #[test]
    fn json_manifests_work_too() {
        let tmp = TempDir::with(&["a.png"]);
        tmp.write("reviewboard.json", r#"{"title": "From JSON", "items": [{"media": "a.png", "label": "Draft"}]}"#);
        let loaded = tmp.load();
        assert_eq!(loaded.board.title, "From JSON");
        assert_eq!(outline(&loaded), ["-: A Single Draft=a.png"]);
    }

    #[test]
    fn text_files_become_items_and_notes_stay_notes() {
        let tmp = TempDir::with(&[
            "Before/src/main.rs",
            "After/src/main.rs",
            "After/new.json",
            "Before/shot.png",
            "After/shot.png",
            "After/shot.md",
            "intro-before.md",
            "intro-after.md",
            "half-before.md",
            "hud-before.png",
            "hud-after.png",
        ]);
        tmp.write("main.rs", "loose code is not an item");
        fs::write(tmp.0.join("After/data.bin"), [0, 159, 146]).unwrap();
        let loaded = tmp.load();
        assert_eq!(
            outline(&loaded),
            [
                "-: new.json Single After=After/new.json",
                "-: Shot Pair Before=Before/shot.png After=After/shot.png",
                "-: Src / main.rs Pair Before=Before/src/main.rs After=After/src/main.rs",
                "-: Hud Pair Before=hud-before.png After=hud-after.png",
                "-: intro.md Pair Before=intro-before.md After=intro-after.md",
            ]
        );
        let items = &loaded.board.sections[0].items;
        assert_eq!(items[1].note.as_deref(), Some("After/shot.md"));
        assert!(items[2].kind == MediaKind::Text && items[2].files[0].src.ends_with(".txt"));
        assert_eq!(
            loaded.warnings,
            [
                "Skipped a file that isn't an image, video, sound or text up to 2 MB: After/data.bin",
                "Note not used, no item matches its name: half-before.md",
            ]
        );
    }

    #[test]
    fn manifest_takes_any_text_file() {
        let tmp = TempDir::with(&["draft-before.txt", "draft-after.txt", "a/tone.txt", "b/tone.txt", "LICENSE"]);
        tmp.write(
            "m.toml",
            "[[items]]\nbefore = \"draft-before.txt\"\nafter = \"draft-after.txt\"\n[[items]]\ntitle = \"Tone\"\noptions = [\"a/tone.txt\", \"b/tone.txt\"]\n[[items]]\nmedia = \"LICENSE\"\n",
        );
        assert_eq!(
            outline(&tmp.try_load(Some("m.toml")).unwrap()),
            [
                "-: draft.txt Pair Before=draft-before.txt After=draft-after.txt",
                "-: Tone Choice tone.txt=a/tone.txt tone.txt=b/tone.txt",
                "-: LICENSE Single -=LICENSE",
            ]
        );
    }
}
