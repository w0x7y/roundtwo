//! The board folder: `<label>/<board>/rounds/<n>/` holds what one run found plus the answers
//! to it, and `<label>/<board>/files/` holds the media that the rounds share, named by content hash.

use crate::model::{Board, MediaRef};
use crate::scan::{hash_file, natural_cmp, slugify};
use crate::shrink::{Kept, needs_ffmpeg, shrink};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

const ROUNDS_KEPT: usize = 5;

/// What a compressed copy can be called. `small.mp4` tells it apart from an original .mp4.
const SMALLER: [&str; 3] = ["webp", "flac", "small.mp4"];

pub struct Store {
    root: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct Label {
    name: String,
    /// Projects that use this label, so two repositories with the same name don't mix.
    sources: Vec<PathBuf>,
}

pub struct Added {
    /// Page address after the `#`.
    pub route: String,
    pub label: String,
    pub round: u32,
    pub changed: bool,
    pub warnings: Vec<String>,
}

fn text<E: std::fmt::Display>(what: &str, path: &Path) -> impl Fn(E) -> String {
    let start = format!("Failed to {what} {}", path.display());
    move |e| format!("{start}: {e}")
}

impl Store {
    pub fn open() -> Result<Self, String> {
        let root = env::var_os("ROUNDTWO_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(env::home_dir()?.join("roundtwo")))
            .ok_or("Can't find your home folder. Set ROUNDTWO_HOME to choose where boards go")?;
        fs::create_dir_all(&root).map_err(text("create", &root))?;
        Ok(Self { root })
    }

    /// Picks the label folder for a project, or refuses when another project owns the name.
    fn label_dir(&self, source: &Path, chosen: Option<&str>) -> Result<(PathBuf, String), String> {
        let project = project_root(source);
        let name = match chosen {
            Some(name) => name.trim().to_string(),
            None => {
                let own = project.file_name().unwrap_or(project.as_os_str());
                let own = own.to_string_lossy().into_owned();
                // A label picked once with --label sticks to its project.
                let mut known = Vec::new();
                for dir in subdirs(&self.root)? {
                    if let Some(label) = read_label(&dir)
                        && label.sources.contains(&project)
                    {
                        known.push(label.name);
                    }
                }
                if known.contains(&own) {
                    own
                } else {
                    known.into_iter().next().unwrap_or(own)
                }
            }
        };
        let slug = slugify(&name);
        if slug.is_empty() {
            return Err(format!("The label {name:?} needs at least one letter or number"));
        }
        let dir = self.root.join(slug);
        let mut label = read_label(&dir).unwrap_or(Label {
            name,
            sources: Vec::new(),
        });
        if !label.sources.contains(&project) {
            // A project that no longer exists was moved or deleted, so its label is free to follow.
            let owner = label.sources.iter().find(|other| other.exists());
            if let Some(owner) = owner
                && chosen.is_none()
            {
                return Err(format!(
                    "The label \"{}\" already belongs to {}.\nTo keep {} separate, run again with --label and another name. It is remembered for next time",
                    label.name,
                    owner.display(),
                    project.display()
                ));
            }
            label.sources.push(project);
            fs::create_dir_all(&dir).map_err(text("create", &dir))?;
            write_json(&dir.join("label.json"), &label)?;
        }
        Ok((dir, label.name))
    }

    pub fn add(&self, board: &Board, chosen_label: Option<&str>) -> Result<Added, String> {
        let source = Path::new(&board.source_dir);
        let (label_dir, label) = self.label_dir(source, chosen_label)?;
        let slug = Some(slugify(&board.title)).filter(|s| !s.is_empty()).unwrap_or_else(|| "board".into());
        let dir = label_dir.join(&slug);
        let route = format!("/{}/{slug}", name_of(&label_dir));
        let latest = rounds(&dir).last().copied();

        if let Some(round) = latest
            && let Some(mut old) = read_board(&dir, round)
        {
            old.generated_at = board.generated_at;
            if old == *board {
                return Ok(Added { route, label, round, changed: false, warnings: compress(&dir, false) });
            }
        }

        let files = dir.join("files");
        fs::create_dir_all(&files).map_err(text("create", &files))?;
        for file in media(board) {
            let to = files.join(&file.src);
            if stored(&dir, &file.src).is_some() {
                continue;
            }
            // On btrfs, XFS and APFS this shares disk space with the original until one of them changes.
            let part = files.join(format!(".{}", file.src));
            let from = source.join(&file.path);
            fs::copy(&from, &part).map_err(text("copy", &from))?;
            fs::rename(&part, &to).map_err(text("write", &to))?;
        }

        let round = latest.unwrap_or(0) + 1;
        let round_dir = dir.join("rounds").join(round.to_string());
        fs::create_dir_all(&round_dir).map_err(text("create", &round_dir))?;
        write_json(&round_dir.join("board.json"), board)?;

        let mut warnings = compress(&dir, false);
        if let Err(e) = drop_old_rounds(&dir) {
            warnings.push(format!("Old rounds are still there: {e}"));
        }
        Ok(Added { route, label, round, changed: true, warnings })
    }

    /// Every board with its newest round, for the dashboard.
    pub fn list(&self) -> Result<Vec<Value>, String> {
        let mut out = Vec::new();
        for label_dir in subdirs(&self.root)? {
            let slug = name_of(&label_dir);
            let label = read_label(&label_dir).map_or_else(|| slug.clone(), |l| l.name);
            for dir in subdirs(&label_dir)? {
                let rounds = rounds(&dir);
                let Some(&last) = rounds.last() else { continue };
                let Some(mut entry) = self.round(&slug, &name_of(&dir), last) else { continue };
                entry["label"] = json!(label);
                entry["labelSlug"] = json!(slug);
                entry["slug"] = json!(name_of(&dir));
                entry["rounds"] = json!(rounds);
                out.push(entry);
            }
        }
        Ok(out)
    }

    /// A round with its answers. A round nobody opened yet gets the previous answers, and the page
    /// keeps the ones whose files are unchanged.
    pub fn round(&self, label: &str, board: &str, round: u32) -> Option<Value> {
        let dir = self.board_dir(label, board)?;
        let data = read_board(&dir, round)?;
        let answers = rounds(&dir)
            .into_iter()
            .rev()
            .filter(|&n| n <= round)
            .find_map(|n| read_json::<Value>(&dir.join(format!("rounds/{n}/answers.json"))));
        Some(json!({ "round": round, "board": data, "answers": answers }))
    }

    pub fn save_answers(&self, label: &str, board: &str, round: u32, answers: &Value) -> Result<(), String> {
        let dir = self
            .board_dir(label, board)
            .map(|dir| dir.join("rounds").join(round.to_string()))
            .filter(|dir| dir.is_dir())
            .ok_or("That round no longer exists")?;
        write_json(&dir.join("answers.json"), answers)
    }

    pub fn delete(&self, label: &str, board: &str) -> Result<(), String> {
        let dir = self.board_dir(label, board).ok_or("That board no longer exists")?;
        move_to_trash(&dir).map_err(text("move to the trash", &dir))
    }

    /// The stored file, or its compressed version.
    pub fn media(&self, label: &str, board: &str, file: &str) -> Option<PathBuf> {
        stored(&self.board_dir(label, board)?, plain(file)?)
    }

    /// Compresses what old rounds hold, then again whenever a round is added. Never returns.
    pub fn keep_compressing(&self) {
        let with_ffmpeg = crate::shrink::has_ffmpeg();
        if !with_ffmpeg {
            println!("Install ffmpeg to also compress JPEGs, videos and WAV sounds of old rounds");
        }
        let mut before = Vec::new();
        loop {
            let boards: Vec<_> = subdirs(&self.root)
                .unwrap_or_default()
                .iter()
                .flat_map(|label| subdirs(label).unwrap_or_default())
                .map(|board| (rounds(&board), board))
                .collect();
            if boards != before {
                for (_, board) in &boards {
                    for warning in compress(board, with_ffmpeg) {
                        eprintln!("warning: {warning}");
                    }
                }
                before = boards;
            }
            thread::sleep(Duration::from_secs(5));
        }
    }

    fn board_dir(&self, label: &str, board: &str) -> Option<PathBuf> {
        let dir = self.root.join(plain(label)?).join(plain(board)?);
        dir.join("rounds").is_dir().then_some(dir)
    }
}

fn move_to_trash(dir: &Path) -> Result<(), trash::Error> {
    #[allow(unused_mut)]
    let mut context = trash::TrashContext::default();
    // The default asks Finder, which needs the user's permission and fails without a desktop session.
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        context.set_delete_method(DeleteMethod::NsFileManager);
    }
    context.delete(dir)
}

/// Names come from the page address, so only the characters this tool writes itself get through.
fn plain(name: &str) -> Option<&str> {
    let ok = |c: char| c.is_alphanumeric() || c == '-' || c == '.';
    (!name.is_empty() && !name.starts_with('.') && name.chars().all(ok)).then_some(name)
}

/// The Git repository around a folder, or the folder itself. A linked worktree counts as its main repository.
fn project_root(dir: &Path) -> PathBuf {
    for parent in dir.ancestors() {
        let git = parent.join(".git");
        if git.is_dir() {
            return parent.to_path_buf();
        }
        if let Ok(link) = fs::read_to_string(&git) {
            let main = link
                .trim()
                .strip_prefix("gitdir: ")
                .and_then(|to| to.split_once("/.git/worktrees/"))
                .map(|(main, _)| parent.join(main));
            return main.unwrap_or_else(|| parent.to_path_buf());
        }
    }
    dir.to_path_buf()
}

fn name_of(dir: &Path) -> String {
    dir.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

fn subdirs(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out: Vec<_> = fs::read_dir(dir)
        .map_err(text("read", dir))?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.is_dir() && plain(&name_of(path)).is_some())
        .collect();
    out.sort_by(|a, b| natural_cmp(&name_of(a), &name_of(b)));
    Ok(out)
}

/// Finished round numbers, oldest first.
fn rounds(dir: &Path) -> Vec<u32> {
    let mut out: Vec<u32> = subdirs(&dir.join("rounds"))
        .unwrap_or_default()
        .iter()
        .filter(|path| path.join("board.json").is_file())
        .filter_map(|path| name_of(path).parse().ok())
        .collect();
    out.sort_unstable();
    out
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn read_label(dir: &Path) -> Option<Label> {
    read_json(&dir.join("label.json"))
}

fn read_board(dir: &Path, round: u32) -> Option<Board> {
    read_json(&dir.join(format!("rounds/{round}/board.json")))
}

/// Writes to a side file first, so a crash never leaves half a file.
fn write_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let part = path.with_extension("part");
    let bytes = serde_json::to_vec(value).map_err(text("write", path))?;
    fs::write(&part, bytes).map_err(text("write", path))?;
    fs::rename(&part, path).map_err(text("write", path))
}

fn media(board: &Board) -> impl Iterator<Item = &MediaRef> {
    board.sections.iter().flat_map(|s| &s.items).flat_map(|i| &i.files)
}

/// The stored file, or its compressed version.
fn stored(dir: &Path, src: &str) -> Option<PathBuf> {
    let path = dir.join("files").join(src);
    let smaller = SMALLER.map(|extension| path.with_extension(extension));
    std::iter::once(path).chain(smaller).find(|p| p.is_file())
}

/// Moves rounds past the limit to the trash, together with the files only they used.
fn drop_old_rounds(dir: &Path) -> Result<(), String> {
    let all = rounds(dir);
    let (old, kept) = all.split_at(all.len().saturating_sub(ROUNDS_KEPT));
    for &round in old {
        // An unreadable newer round would make its files look unused, so stop there.
        let mut used = HashSet::new();
        for &n in kept.iter().chain(old.iter().filter(|&&n| n > round)) {
            let board = read_board(dir, n).ok_or_else(|| format!("Round {n} can't be read"))?;
            used.extend(media(&board).map(|file| file.hash.clone()));
        }
        let round_dir = dir.join("rounds").join(round.to_string());
        let own = round_dir.join("files");
        fs::create_dir_all(&own).map_err(text("create", &own))?;
        let board = read_board(dir, round).ok_or_else(|| format!("Round {round} can't be read"))?;
        for file in media(&board).filter(|file| !used.contains(&file.hash)) {
            if let Some(path) = stored(dir, &file.src) {
                fs::rename(&path, own.join(name_of(&path))).map_err(text("move", &path))?;
            }
            let _ = fs::remove_file(kept_marker(dir, &file.hash));
        }
        move_to_trash(&round_dir).map_err(text("move to the trash", &round_dir))?;
    }
    Ok(())
}

/// Marks a file that doesn't compress well, so nobody tries again.
fn kept_marker(dir: &Path, hash: &str) -> PathBuf {
    dir.join("files").join(format!(".{hash}.kept"))
}

/// Compresses stored files whose original changed or disappeared. Until then the plain copy costs
/// nothing on file systems that share it with the original. PNGs are quick, the rest needs ffmpeg.
fn compress(dir: &Path, with_ffmpeg: bool) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut done = HashSet::new();
    let boards: Vec<_> = rounds(dir).into_iter().filter_map(|n| read_board(dir, n)).collect();
    let refs: Vec<_> = boards
        .iter()
        .flat_map(|board| media(board).map(move |file| (Path::new(&board.source_dir).join(&file.path), file)))
        .collect();
    for (_, file) in &refs {
        let stored = dir.join("files").join(&file.src);
        let extension = file.src.rsplit('.').next().unwrap_or_default();
        let marker = kept_marker(dir, &file.hash);
        if needs_ffmpeg(extension).is_none_or(|needed| needed && !with_ffmpeg)
            || !done.insert(&file.hash)
            || !stored.is_file()
            || marker.exists()
        {
            continue;
        }
        let unchanged = refs.iter().any(|(original, other)| {
            other.hash == file.hash && hash_file(original).is_ok_and(|hash| hash == file.hash)
        });
        if unchanged {
            continue;
        }
        // The process id keeps the dashboard and a running command out of each other's way.
        let part = dir.join("files").join(format!(".{}.{}", std::process::id(), file.hash));
        let saved = match shrink(&stored, &part) {
            Ok(extension) => fs::rename(&part, stored.with_extension(extension)).and_then(|()| fs::remove_file(&stored)),
            Err(kept) => {
                if let Kept::Quality(score) = kept {
                    warnings.push(format!(
                        "Kept {} at full size, because compressing it loses too much quality (score {score:.0} of 100)",
                        file.path
                    ));
                }
                let _ = fs::remove_file(&part);
                fs::write(&marker, "")
            }
        };
        if let Err(e) = saved {
            warnings.push(format!("Failed to compress {}: {e}", stored.display()));
        }
    }
    warnings
}
