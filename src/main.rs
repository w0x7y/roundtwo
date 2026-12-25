mod model;
mod render;
mod scan;

use clap::Parser;
use scan::{LoadOptions, load_board};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

#[derive(Parser, Debug)]
#[command(
    name = "reviewboard",
    version,
    about = "Build a self-contained local HTML visual diff and approval board"
)]
struct Cli {
    /// Directory containing screenshots, videos, audio clips and optional notes
    input_dir: PathBuf,

    /// Output HTML file path (defaults to <input_dir>/reviewboard.html)
    #[arg(short, long)]
    output: Option<PathBuf>,

    /// Explicit manifest file (defaults to reviewboard.toml or reviewboard.json in <input_dir>)
    #[arg(short, long)]
    manifest: Option<PathBuf>,

    /// Override the board title
    #[arg(short, long)]
    title: Option<String>,

    /// Open the generated board in the default browser
    #[arg(long)]
    open: bool,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let cli = Cli::parse();
    let output_file = cli
        .output
        .unwrap_or_else(|| cli.input_dir.join("reviewboard.html"));

    let board = load_board(&LoadOptions {
        input_dir: cli.input_dir,
        output_file: output_file.clone(),
        manifest_path: cli.manifest,
        title_override: cli.title,
    })?;

    let html = render::render_board(&board)?;

    if let Some(parent) = output_file.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create output directory {}: {e}", parent.display()))?;
    }

    fs::write(&output_file, html)
        .map_err(|e| format!("Failed to write {}: {e}", output_file.display()))?;

    let item_count: usize = board.sections.iter().map(|s| s.items.len()).sum();
    let out_display = fs::canonicalize(&output_file).unwrap_or(output_file);
    println!(
        "Wrote {} ({} items across {} {})",
        out_display.display(),
        item_count,
        board.sections.len(),
        if board.sections.len() == 1 {
            "section"
        } else {
            "sections"
        }
    );

    if cli.open {
        open_in_browser(&out_display)?;
    }

    Ok(())
}

fn open_in_browser(path: &Path) -> Result<(), String> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "cmd"
    } else {
        "xdg-open"
    };

    let mut cmd = Command::new(opener);
    if cfg!(target_os = "windows") {
        cmd.args(["/C", "start", ""]).arg(path);
    } else {
        cmd.arg(path);
    }

    cmd.spawn()
        .map_err(|e| format!("Failed to launch {opener}: {e}"))?;
    Ok(())
}
