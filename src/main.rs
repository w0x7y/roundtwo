mod model;
mod scan;
mod server;
mod shrink;
mod store;

use clap::{Args, Parser, Subcommand};
use model::Shape;
use scan::{LoadOptions, Loaded, load_board};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use store::Store;

const PORT: u16 = 4747;

const HELP: &str = "\
Examples:
  reviewboard serve --open                 Start the dashboard and open it
  reviewboard captures                     Add the folder \"captures\" as a board
  reviewboard captures -t \"New HUD\"        Name the board. Run it again to add a round
  reviewboard captures -l game-two         Group the board under your own label
  reviewboard captures -m picks.toml       Take titles, order and options from a manifest

What becomes an item:
  Before/a.png and After/a.png             A before-and-after pair. Works for any file type below
  a-before.png and a-after.png             The same, by file name
  Any other image, video or sound          A single item
  a.md or a.txt next to a.png              The note shown with it
  overview.md or notes.md                  The summary of the board

File types:
  Images   png jpg jpeg webp gif avif svg
  Videos   mp4 webm mov m4v
  Sounds   ogg mp3 wav flac m4a opus
  Text     any text file up to 2 MB, in a pair, in Before/ or After/, or named in a manifest

Boards are kept in ~/reviewboard. Set REVIEWBOARD_HOME to use another folder.
Run 'reviewboard serve --help' for the dashboard's own options.";

const SERVE_HELP: &str = "\
Examples:
  reviewboard serve                        Start on http://localhost:4747/
  reviewboard serve --open                 Start and open it in your browser
  reviewboard serve --port 5000            Use another port

Only this computer can open the dashboard. It also compresses the files of old rounds in the
background. JPEGs, videos and WAV sounds need ffmpeg for that.";

#[derive(Parser)]
#[command(
    name = "reviewboard",
    version,
    about = "Review images, videos, sounds and text from any project on one local dashboard",
    after_help = HELP,
    args_conflicts_with_subcommands = true,
    arg_required_else_help = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
    #[command(flatten)]
    add: Option<Add>,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the dashboard and keep it running until you stop it with Ctrl+C
    #[command(after_help = SERVE_HELP)]
    Serve {
        /// Port to run on
        #[arg(long, default_value_t = PORT)]
        port: u16,
        /// Open the dashboard in the default browser
        #[arg(long)]
        open: bool,
    },
}

#[derive(Args)]
struct Add {
    /// Folder of images, videos, sounds or text to add to the dashboard
    input_dir: PathBuf,

    /// Board name. Running again with the same name adds a round (defaults to the folder name)
    #[arg(short, long)]
    title: Option<String>,

    /// Dashboard label (defaults to the Git repository name, or the folder name outside one). Remembered per project
    #[arg(short, long)]
    label: Option<String>,

    /// Explicit manifest file (defaults to reviewboard.toml or reviewboard.json in <INPUT_DIR>)
    #[arg(short, long)]
    manifest: Option<PathBuf>,

    /// Open the board in the default browser. The dashboard must be running
    #[arg(long)]
    open: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match (cli.command, cli.add) {
        (Some(Commands::Serve { port, open }), _) => serve(port, open),
        (None, Some(args)) => add(args),
        (None, None) => Err("Name a folder to add, or run `reviewboard serve`".to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn serve(port: u16, open: bool) -> Result<(), String> {
    server::serve(Store::open()?, port, || {
        println!("Dashboard running at {}", server::address(port));
        if open && let Err(e) = open_in_browser(&server::address(port)) {
            eprintln!("warning: {e}");
        }
    })
}

fn add(args: Add) -> Result<(), String> {
    let Loaded { board, warnings } = load_board(&LoadOptions {
        input_dir: args.input_dir,
        manifest_path: args.manifest,
        title_override: args.title,
    })?;
    let added = Store::open()?.add(&board, args.label.as_deref())?;

    let items: Vec<_> = board.sections.iter().flat_map(|s| &s.items).collect();
    let count = |shape| items.iter().filter(|item| item.shape == shape).count();
    println!(
        "{} \"{}\" under \"{}\", round {} ({} across {})",
        if added.changed { "Added" } else { "No changes since" },
        board.title,
        added.label,
        added.round,
        plural(items.len(), "item"),
        plural(board.sections.len(), "section")
    );
    println!(
        "Pairs: {}, singles: {}, pick one: {}, with notes: {}",
        count(Shape::Pair),
        count(Shape::Single),
        count(Shape::Choice),
        items.iter().filter(|item| item.note.is_some()).count()
    );
    for warning in warnings.iter().chain(&added.warnings) {
        eprintln!("warning: {warning}");
    }

    let url = format!("{}#{}", server::address(PORT), added.route);
    println!("{url}");
    let running = TcpStream::connect(("127.0.0.1", PORT)).is_ok();
    if !running {
        println!("The dashboard isn't running. Start it with: reviewboard serve");
    } else if args.open {
        open_in_browser(&url)?;
    }
    Ok(())
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

fn open_in_browser(url: &str) -> Result<(), String> {
    let mut cmd = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(target_os = "windows") {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "start", ""]);
        cmd
    } else {
        Command::new("xdg-open")
    };
    cmd.arg(url)
        .spawn()
        .map_err(|e| format!("Failed to open the browser: {e}"))?;
    Ok(())
}
