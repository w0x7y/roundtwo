# reviewboard

`reviewboard` builds a self-contained local HTML review board from a folder of screenshots, videos, audio clips and notes. Open the generated file directly in a browser, compare before-and-after images and synced videos, record verdicts and comments, then copy structured Markdown feedback for your next coding agent prompt.

Install with Rust and Cargo:

```sh
cargo install --path .
```

Generate a board from any media folder:

```sh
reviewboard examples/sample -o examples/sample/reviewboard.html --open
```

The command prints the output path, item count and section count. Media paths stay relative and URL-encoded so the HTML file stays small and local MP4 seeking works without a server.

Without a manifest, `reviewboard` pairs matching stems across `Before/` and `After/` directories or `*-before.*` and `*-after.*` filenames, attaches sibling `.md` or `.txt` notes, loads `overview.md`, `notes.md` or `README.md` as the board summary and turns other subdirectories into sections.

Add a `reviewboard.toml` or `reviewboard.json` file inside the input folder, or pass `-m <file>`, to control the title, summary, section order, custom labels, metadata and explicit pairs. See [examples/sample-manifest.toml](examples/sample-manifest.toml) for a working manifest and run `reviewboard --help` for all flags.

Run tests with:

```sh
cargo test
```
