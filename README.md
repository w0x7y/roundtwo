# reviewboard

`reviewboard` collects images, videos, sounds and text files from all your projects on one local dashboard. You compare versions, approve or reject each item, pin comments to a spot, a moment or a line, then copy the feedback as Markdown for your coding agent.

Install it with Rust and Cargo:

```sh
cargo install --path .
```

Start the dashboard and leave it running. It's at http://localhost:4747/ and only this computer can reach it.

```sh
reviewboard serve --open
```

In another terminal, add a folder from any project:

```sh
reviewboard examples/sample
```

The command prints the board's address, how many pairs, single items and notes it found, and a warning for everything it skipped. The board shows up on the dashboard under a label, which is the name of the Git repository around the folder. Outside a repository, the label is the folder's name. If two repositories share a name, the command stops and asks for `--label`, then remembers your choice.

Run the same command after you change something, and the board gets a new round. Unchanged items keep their answers. Changed items start over and show what you said last time. The board's name decides which board gets the round. It comes from `--title`, the manifest or the folder name.

Files pair up when they have the same name in `Before/` and `After/` folders, or end in `-before` and `-after`. Other images, videos and sounds show up as single items. Folders become groups. A `.md` or `.txt` file with the same name as a picture, video or sound becomes its note, and `overview.md` or `notes.md` becomes the board's summary.

Text pairs open side by side or in one column, with the changed words marked. Text files count as items when they are in `Before/` or `After/`, when both `-before` and `-after` versions exist, or when a manifest names them.

To set titles, order and labels yourself, or to offer several options to pick from, add a `reviewboard.toml` or `reviewboard.json` to the folder. [examples/sample-manifest.toml](examples/sample-manifest.toml) shows both. Try it with `reviewboard examples/sample -m examples/sample-manifest.toml`.

These formats work:

- Images: `png`, `jpg`, `jpeg`, `webp`, `gif`, `avif` and `svg`
- Videos: `mp4`, `webm`, `mov` and `m4v`, if your browser can play them
- Sounds: `ogg`, `mp3`, `wav`, `flac`, `m4a` and `opus`
- Text: any UTF-8 file up to 2 MB, such as `md`, `txt`, `json` or source code

Boards, copies of the files and your answers live in `~/reviewboard`. Set `REVIEWBOARD_HOME` to use another folder. On file systems such as Btrfs, XFS and APFS, a copy takes no extra space until the original changes. After that, `reviewboard` compresses the copy. The originals in your project never change.

PNG becomes lossless WebP. The rest happens while the dashboard runs, and needs `ffmpeg` with `libsvtav1`, `libwebp` and `libvmaf`. WAV becomes FLAC, which keeps every sample. JPEG becomes WebP and video becomes AV1, and both lose a little. `reviewboard` compares each of these copies with its original using VMAF, a picture quality score that goes up to 100. Below 93 it keeps the full-size file and prints a warning. It also keeps files that wouldn't get much smaller, transparent videos, and JPEGs with a wide-color profile.

Each board keeps its last five rounds. Older rounds and boards you delete go to the trash.

Run the tests with `cargo test`. The page's own tests also need Node.js, and are skipped without it.
