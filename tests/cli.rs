use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

/// A made-up home with its own boards and trash, so tests never touch the real ones.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        Self(dir)
    }

    fn write(&self, rel: &str, data: impl AsRef<[u8]>) {
        let path = self.0.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_roundtwo"));
        command
            .current_dir(&self.0)
            .env("ROUNDTWO_HOME", self.0.join("home"))
            .env("XDG_DATA_HOME", self.0.join("data"));
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    fn add(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    fn names(&self, rel: &str) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.0.join(rel))
            .map(|dir| dir.map(|e| e.unwrap().file_name().into_string().unwrap()).collect())
            .unwrap_or_default();
        names.sort();
        names
    }
}

struct Dashboard {
    process: Child,
    port: u16,
}

impl Dashboard {
    fn start(sandbox: &Sandbox) -> Self {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut process = sandbox
            .command()
            .args(["serve", "--port", &port.to_string()])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(process.stdout.take().unwrap()).read_line(&mut line).unwrap();
        assert!(line.contains(&format!("http://localhost:{port}/")), "{line}");
        Self { process, port }
    }

    /// Status code and body. `extra` holds whole header lines.
    fn send(&self, method: &str, path: &str, extra: &[&str], body: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let mut head = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
        if !extra.iter().any(|line| line.starts_with("Host:")) {
            head += &format!("Host: localhost:{}\r\n", self.port);
        }
        for line in extra {
            head += &format!("{line}\r\n");
        }
        write!(stream, "{head}\r\n{body}").unwrap();
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).unwrap();
        let reply = String::from_utf8_lossy(&reply);
        let (head, body) = reply.split_once("\r\n\r\n").unwrap();
        (head[9..12].parse().unwrap(), body.to_string())
    }

    fn own(&self) -> String {
        format!("Origin: http://localhost:{}", self.port)
    }
}

impl Drop for Dashboard {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn png(shade: u8) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, 64, 64);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_compression(png::Compression::NoCompression);
    let mut writer = encoder.write_header().unwrap();
    let pixels: Vec<u8> = (0..64 * 64).flat_map(|i| [shade, i as u8, (i / 64) as u8, (i % 3) as u8 * 100]).collect();
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    out
}

#[test]
fn boards_group_under_the_repository_at_any_depth() {
    let s = Sandbox::new("labels");
    s.write("one/game/.git/HEAD", "");
    s.write("one/game/a/shots/x.png", png(1));
    s.write("one/game/a/b/c/sounds/y.ogg", "y");
    s.write("tree/.git", format!("gitdir: {}/one/game/.git/worktrees/tree\n", s.0.display()));
    s.write("tree/more/z.png", png(2));
    assert!(s.add(&["one/game/a/shots"]).starts_with("Added \"Shots\" under \"game\", round 1 (1 item across 1 section)"));
    s.add(&["one/game/a/b/c/sounds"]);
    s.add(&["tree/more"]);
    assert_eq!(s.names("home"), ["game"]);
    assert_eq!(s.names("home/game"), ["label.json", "more", "shots", "sounds"]);
}

#[test]
fn same_name_needs_a_label_once() {
    let s = Sandbox::new("clash");
    for repo in ["one/game", "two/game"] {
        s.write(&format!("{repo}/.git/HEAD"), "");
        s.write(&format!("{repo}/shots/x.png"), png(1));
    }
    s.add(&["one/game/shots"]);

    let refused = s.run(&["two/game/shots"]);
    assert!(!refused.status.success());
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(message.contains("already belongs to") && message.contains("--label"), "{message}");
    assert_eq!(s.names("home"), ["game"]);

    s.add(&["two/game/shots", "--label", "Game two"]);
    assert!(s.add(&["two/game/shots"]).contains("under \"Game two\""));
    assert!(s.add(&["one/game/shots"]).contains("under \"game\""));
    assert_eq!(s.names("home"), ["game", "game-two"]);

    // A moved repository keeps its label.
    fs::rename(s.0.join("one"), s.0.join("moved")).unwrap();
    assert!(s.add(&["moved/game/shots"]).contains("under \"game\""));
}

#[test]
fn rounds_add_up_and_old_ones_go_to_the_trash() {
    let s = Sandbox::new("rounds");
    s.write("shots/.git/HEAD", "");
    s.write("shots/same.png", png(200));
    for n in 1..=7 {
        s.write("shots/new.png", png(n));
        assert!(s.add(&["shots"]).contains(&format!("round {n} ")));
    }
    assert!(s.add(&["shots"]).starts_with("No changes since"));
    assert_eq!(s.names("home/shots/shots/rounds"), ["3", "4", "5", "6", "7"]);
    // Two current PNGs, plus the replaced ones from rounds 3 to 6 as WebP.
    let files = s.names("home/shots/shots/files");
    assert_eq!(files.iter().filter(|f| f.ends_with(".png")).count(), 2, "{files:?}");
    assert_eq!(files.iter().filter(|f| f.ends_with(".webp")).count(), 4, "{files:?}");
    if cfg!(target_os = "linux") {
        assert_eq!(s.names("data/Trash/files").len(), 2);
    }
}

#[test]
fn compressed_copies_keep_every_pixel() {
    let s = Sandbox::new("lossless");
    s.write("shots/.git/HEAD", "");
    s.write("shots/a.png", png(7));
    s.add(&["shots"]);
    fs::remove_file(s.0.join("shots/a.png")).unwrap();
    s.write("shots/b.png", png(8));
    s.add(&["shots"]);
    let files = s.names("home/shots/shots/files");
    let small = files.iter().find(|f| f.ends_with(".webp")).expect("the deleted original was compressed");
    let bytes = fs::read(s.0.join("home/shots/shots/files").join(small)).unwrap();
    let mut reader = png::Decoder::new(std::io::Cursor::new(png(7))).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut pixels).unwrap();
    assert!(*webp::Decoder::new(&bytes).decode().unwrap() == *pixels);
}

#[test]
fn dashboard_serves_saves_and_deletes() {
    let s = Sandbox::new("serve");
    s.write("shots/.git/HEAD", "");
    s.write("shots/clip.mp4", "0123456789");
    s.add(&["shots"]);
    let d = Dashboard::start(&s);
    let own = d.own();
    let round = "/api/boards/shots/shots/1";

    assert!(d.send("GET", "/", &[], "").1.contains("<title>Roundtwo</title>"));
    assert!(d.send("GET", "/api/boards", &[], "").1.contains("\"label\":\"shots\""));
    let file = s.names("home/shots/shots/files").remove(0);
    let media = format!("/media/shots/shots/{file}");
    assert_eq!(d.send("GET", &media, &["Range: bytes=2-4"], ""), (206, "234".into()));

    assert_eq!(d.send("PUT", round, &[&own], "{\"items\":[1]}").0, 204);
    assert!(d.send("GET", round, &[], "").1.contains("\"answers\":{\"items\":[1]}"));
    // The next round starts from these answers.
    s.write("shots/more.mp4", "more");
    s.add(&["shots"]);
    assert!(d.send("GET", "/api/boards/shots/shots/2", &[], "").1.contains("\"answers\":{\"items\":[1]}"));

    // Other sites, and paths outside a board's files, get nothing.
    assert_eq!(d.send("GET", "/api/boards", &["Host: evil.example"], "").0, 403);
    assert_eq!(d.send("DELETE", "/api/boards/shots/shots", &[], "").0, 403);
    assert_eq!(d.send("DELETE", "/api/boards/shots/shots", &["Origin: http://evil.example"], "").0, 403);
    for path in ["/media/shots/shots/..%2Frounds%2F1%2Fboard.json", "/media/shots/shots/.%2e", "/media/../label.json", "/media/shots/%2e%2e/label.json"] {
        assert_eq!(d.send("GET", path, &[], "").0, 404, "{path}");
    }

    // Each of these once stopped one of the eight workers.
    for _ in 0..9 {
        assert_eq!(d.send("GET", "?no-slash", &[], "").0, 404);
    }

    assert_eq!(d.send("DELETE", "/api/boards/shots/shots", &[&own], "").0, 204);
    assert_eq!(s.names("home/shots"), ["label.json"]);
    if cfg!(target_os = "linux") {
        assert_eq!(s.names("data/Trash/files/shots"), ["files", "rounds"]);
    }
}

#[test]
fn empty_folder_adds_nothing() {
    let s = Sandbox::new("empty");
    fs::create_dir_all(s.0.join("shots")).unwrap();
    let out = s.run(&["shots"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("No supported media files found"));
    assert!(s.names("home").is_empty());
}

#[test]
fn page_logic() {
    match Command::new("node").args(["--test", "tests/page.test.mjs"]).output() {
        Ok(out) => assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout)),
        Err(e) => eprintln!("Skipped the page tests, because Node.js didn't start: {e}"),
    }
}

#[test]
fn dashboard_compresses_sounds_of_old_rounds() {
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("skipped, ffmpeg isn't installed");
        return;
    }
    // Ten seconds of a 16-bit mono square wave. FLAC adds 8 KB of padding, so shorter ones would grow.
    let samples: Vec<u8> = (0..80000).flat_map(|i| (if i / 20 % 2 == 0 { 9000i16 } else { -9000 }).to_le_bytes()).collect();
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + samples.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend(8000u32.to_le_bytes());
    wav.extend(16000u32.to_le_bytes());
    wav.extend(b"\x02\0\x10\0data");
    wav.extend((samples.len() as u32).to_le_bytes());
    wav.extend(samples);

    let s = Sandbox::new("sounds");
    s.write("p/.git/HEAD", "");
    s.write("p/tone.wav", wav);
    s.add(&["p"]);
    let files = "home/p/p/files";
    let stored = s.names(files).remove(0);
    fs::remove_file(s.0.join("p/tone.wav")).unwrap();

    let d = Dashboard::start(&s);
    let smaller = stored.replace(".wav", ".flac");
    for _ in 0..200 {
        if s.names(files) == [smaller.as_str()] {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(s.names(files), [smaller]);
    // The page still asks for the name it knows.
    let (status, _) = d.send("HEAD", &format!("/media/p/p/{stored}"), &[], "");
    assert_eq!(status, 200);
}
