use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "reviewboard-cli-{name}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, rel: &str, data: &[u8]) {
        let p = self.0.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, data).unwrap();
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cli_generates_html_board_from_folder() {
    let tmp = TempDir::new("folder");
    tmp.write("notes.md", b"Review pass for landing zone.");
    tmp.write("Before/shot.png", b"png-before");
    tmp.write("After/shot.png", b"png-after");
    tmp.write("shot.md", b"Brighter rim light.");
    tmp.write("Audio/line.ogg", b"ogg-data");

    let out = tmp.0.join("out.html");
    let output = Command::new(env!("CARGO_BIN_EXE_reviewboard"))
        .arg(&tmp.0)
        .arg("-o")
        .arg(&out)
        .arg("--title")
        .arg("Landing <Review>")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let html = fs::read_to_string(&out).unwrap();
    assert!(!html.contains("__REVIEWBOARD_TITLE__"));
    assert!(!html.contains("__REVIEWBOARD_DATA__"));
    assert!(html.contains("Landing &lt;Review&gt;"));
    assert!(html.contains("\"image-pair\""));
    assert!(html.contains("Before/shot.png"));
    assert!(html.contains("After/shot.png"));
    assert!(html.contains("Audio/line.ogg"));
    assert!(html.contains("Brighter rim light."));
}

#[test]
fn cli_fails_cleanly_on_empty_folder() {
    let tmp = TempDir::new("empty");
    let output = Command::new(env!("CARGO_BIN_EXE_reviewboard"))
        .arg(&tmp.0)
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("No supported media files found"), "stderr: {stderr}");
}
