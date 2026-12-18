//! Opening a file from the far side of an ssh here (DESIGN.md, "Opening a
//! far file here"), or downloading it here ("Downloading a far file here"):
//! the reverse of `paste`. The checks are pure and tested; [`work`] is the
//! body of the thread that fetches, checks and opens or keeps. Nothing here
//! runs on the render or PTY path.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use crate::paste::{self, Failed, MAX_BYTES, TIMEOUT};

/// The kinds opened here at a far machine's asking without a question,
/// unless `open_here_kinds` says otherwise, by extension: pictures,
/// documents and media, which a viewer shows. Any other file is opened only
/// once the owner says yes ([`why_ask`]).
pub const DEFAULT_KINDS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "avif", "heic", "pdf", "mp4", "m4v",
    "mov", "mkv", "webm", "mp3", "m4a", "flac", "ogg", "opus", "wav",
];

/// Text kinds `open_here_kinds` may add. A browser runs the scripts in an
/// HTML page or an SVG, so none is open by default; they are checked as
/// text, never a script or a `.desktop` entry.
pub const TEXT_KINDS: &[&str] = &["html", "htm", "svg", "txt", "md", "json", "csv"];

/// Whether `open_here_kinds` may name this extension: one whose bytes
/// [`looks_like`] can check. Anything else (a script, a `.desktop` entry, an
/// executable) is never opened at another machine's asking without a
/// question.
pub fn known_kind(ext: &str) -> bool {
    DEFAULT_KINDS.contains(&ext) || TEXT_KINDS.contains(&ext)
}

/// Whether a file of this name is of a kind opened here without a question
/// (`open_here_kinds`).
pub fn openable(name: &str, kinds: &[String]) -> bool {
    extension(name).is_some_and(|e| known_kind(&e) && kinds.contains(&e))
}

fn extension(name: &str) -> Option<String> {
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty() && !ext.contains('/')).then(|| ext.to_ascii_lowercase())
}

/// How much of a file [`looks_like`] reads.
const HEAD: u64 = 4096;

/// Whether the bytes are what the name says. The opener goes by content as
/// well as by name, so a script named `cat.png` must not reach it.
pub fn looks_like(name: &str, b: &[u8]) -> bool {
    let at = |i: usize, sig: &[u8]| b.get(i..i + sig.len()) == Some(sig);
    let ftyp = || at(4, b"ftyp");
    match extension(name).as_deref() {
        Some("png") => at(0, b"\x89PNG\r\n\x1a\n"),
        Some("jpg" | "jpeg") => at(0, b"\xff\xd8\xff"),
        Some("gif") => at(0, b"GIF87a") || at(0, b"GIF89a"),
        Some("webp") => at(0, b"RIFF") && at(8, b"WEBP"),
        Some("bmp") => at(0, b"BM"),
        Some("tif" | "tiff") => at(0, b"II*\0") || at(0, b"MM\0*"),
        Some("pdf") => at(0, b"%PDF-"),
        Some("avif" | "heic" | "mp4" | "m4v" | "mov" | "m4a") => ftyp(),
        Some("mkv" | "webm") => at(0, b"\x1a\x45\xdf\xa3"),
        Some("mp3") => at(0, b"ID3") || (b.len() >= 2 && b[0] == 0xff && b[1] & 0xe0 == 0xe0),
        Some("flac") => at(0, b"fLaC"),
        Some("ogg" | "opus") => at(0, b"OggS"),
        Some("wav") => at(0, b"RIFF") && at(8, b"WAVE"),
        Some(e) if TEXT_KINDS.contains(&e) => plain_text(&b[..b.len().min(HEAD as usize)]),
        _ => false,
    }
}

/// Text an opener reads as text: UTF-8 (the head may cut the last
/// character), no control characters but tab, newline, carriage return, form
/// feed and escape, and not a script or a `.desktop` entry under another
/// name, which `file` (what `xdg-open` asks outside a desktop environment)
/// would name by its content.
fn plain_text(b: &[u8]) -> bool {
    let utf8 = match std::str::from_utf8(b) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none(),
    };
    let body = b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(b);
    let start = body.trim_ascii_start();
    utf8 && !body.starts_with(b"#!")
        && !start.starts_with(b"[Desktop Entry]")
        && b.iter()
            .all(|&c| c >= 0x20 || matches!(c, b'\t' | b'\n' | b'\r' | 0x0c | 0x1b))
        && !b.contains(&0x7f)
}

/// Extensions an opener may run rather than show, whatever their bytes.
const RUNNABLE: &[&str] = &[
    "sh", "bash", "zsh", "fish", "desktop", "appimage", "run", "bin", "exe", "bat", "cmd", "ps1",
    "py", "pl", "rb", "jar", "deb", "rpm",
];

/// Why a file the owner wanted opened is asked about first, or `None` when
/// it is of a kind `open_here_kinds` opens unasked and its bytes are that
/// kind's. `head` is its first bytes (all of it will do). A file that looks
/// runnable says so, since opening it may run it.
pub fn why_ask(name: &str, kinds: &[String], head: &[u8]) -> Option<String> {
    let ext = extension(name);
    let why = match &ext {
        None => "it has no extension".to_string(),
        Some(e) if !openable(name, kinds) => format!("`{e}` is not in open_here_kinds"),
        Some(_) if !looks_like(name, head) => "it is not what its name says".to_string(),
        Some(_) => return None,
    };
    let runs = runnable(head).or_else(|| {
        ext.is_some_and(|e| RUNNABLE.contains(&e.as_str()))
            .then_some("a program or a script")
    });
    Some(match runs {
        Some(what) => format!("{why}, and it looks like {what}: opening it may run it"),
        None => why,
    })
}

/// What the bytes say a file runs as, if anything.
fn runnable(head: &[u8]) -> Option<&'static str> {
    let body = head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(head);
    if body.starts_with(b"#!") {
        Some("a script")
    } else if body.trim_ascii_start().starts_with(b"[Desktop Entry]") {
        Some("a .desktop entry")
    } else if head.starts_with(b"\x7fELF") {
        Some("a program")
    } else if head.starts_with(b"MZ") {
        Some("a Windows program")
    } else {
        None
    }
}

/// The far side's half: the file's size on a line of its own, then the
/// file, on stdout; the size is what the toast's bar measures against
/// ([`paste::sized_header`]). Run by `sh` whatever the login shell is, the
/// path as its argument. A path with a control character in it is refused
/// rather than quoted, since it would travel inside a command line.
pub fn remote_cat(path: &str) -> Option<String> {
    if !path.starts_with('/') || path.chars().any(char::is_control) {
        return None;
    }
    Some(format!(
        "sh -c 'wc -c < \"$1\" && exec cat -- \"$1\"' ranma '{}'",
        path.replace('\'', r"'\''")
    ))
}

/// What the machine at the keyboard does with the file once it is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    /// Open it with the desktop's opener (`ranma.open_here`): a kind in
    /// `open_here_kinds` at once, anything else once the owner says yes,
    /// since an opener may run what it is given.
    Open,
    /// Keep it in the Downloads folder and open that folder, or on Android
    /// announce it to the media store (`ranma.download_here`): any file,
    /// since nothing runs it.
    Download,
}

/// One file to fetch, on its own thread.
pub struct Job {
    /// Its absolute path where it is.
    pub path: String,
    /// The pane's `ssh` argv when the file is across it; `None` when it is
    /// on this machine already (a ranma in a pane here asked).
    pub ssh: Option<Vec<String>>,
    pub want: Want,
    /// The kinds this ranma opens without a question (`open_here_kinds`),
    /// checked when `want` is [`Want::Open`] and this is the last machine.
    pub kinds: Vec<String>,
    /// This machine is the one at the keyboard: do what `want` says once the
    /// file is here. Otherwise only fetch it, to pass it on up.
    pub last: bool,
    pub cancel: Arc<AtomicBool>,
    /// Bytes come so far, of the size the far side gave.
    pub meter: Arc<paste::Meter>,
}

/// A file that came: where it is here, and, for one to open on the machine
/// at the keyboard that is not of a kind opened unasked, why the owner is
/// asked first ([`why_ask`]). Such a file is not opened yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    pub path: PathBuf,
    pub ask: Option<String>,
}

/// The file here and, on the last machine, opened (unless the owner is to
/// be asked first) or kept in Downloads; or why not.
pub fn work(job: &Job) -> Result<Fetched, String> {
    let downloads = (job.want == Want::Download && job.last).then(downloads_dir);
    let fetched = bring(job, downloads.as_deref())?;
    if job.last {
        match job.want {
            Want::Open if fetched.ask.is_none() => open(&fetched.path)?,
            Want::Open => {}
            Want::Download => show_download(&fetched.path)?,
        }
    }
    Ok(fetched)
}

/// The file here and checked, kept in `downloads` when that is given; all
/// of [`work`] but the opening, so a test can run it. Only the machine at
/// the keyboard judges the kind: one in the middle of a chain passes the
/// file on whatever it is.
fn bring(job: &Job, downloads: Option<&Path>) -> Result<Fetched, String> {
    let deadline = Instant::now() + TIMEOUT;
    let name = Path::new(&job.path)
        .file_name()
        .map(|n| paste::safe_name(&n.to_string_lossy()))
        .unwrap_or_else(|| "file".into());
    let checked = job.want == Want::Open && job.last;
    let mut ask = None;
    let here = match &job.ssh {
        None => {
            let p = PathBuf::from(&job.path);
            paste::check_file(&p)?;
            if checked {
                ask = why_ask(&name, &job.kinds, &read_head(&p)?);
            }
            match downloads {
                Some(dir) => {
                    let bytes = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
                    keep(dir, &name, &bytes)?
                }
                None => p,
            }
        }
        Some(ssh) => {
            let bytes = download(&job.path, ssh, &job.cancel, deadline, &job.meter)?;
            if checked {
                ask = why_ask(&name, &job.kinds, &bytes);
            }
            match downloads {
                Some(dir) => keep(dir, &name, &bytes)?,
                None => {
                    let dir = paste::private_dir("ranma-open")?.join(paste::hash_of(&bytes));
                    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                    let p = dir.join(&name);
                    std::fs::write(&p, &bytes).map_err(|e| format!("{}: {e}", p.display()))?;
                    p
                }
            }
        }
    };
    Ok(Fetched { path: here, ask })
}

/// The desktop's Downloads folder: `XDG_DOWNLOAD_DIR` from `user-dirs.dirs`
/// (the `dirs` crate reads that file, never the environment variable of the
/// same name), else `~/Downloads`.
pub fn downloads_dir() -> PathBuf {
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(std::env::temp_dir)
}

/// `bytes` written into `dir` as `name`, or as `name (2)`, `name (3)`... when
/// a different file has that name: one already there is never overwritten.
/// The same file fetched again is the copy already there, not a new one.
pub fn keep(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    use std::io::Write;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for n in 1..1000 {
        let p = dir.join(numbered(name, n));
        if std::fs::read(&p).is_ok_and(|have| have == bytes) {
            return Ok(p);
        }
        // create_new: a name taken between the look and the write is
        // skipped, never overwritten.
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&p)
        {
            Ok(mut f) => {
                f.write_all(bytes)
                    .map_err(|e| format!("{}: {e}", p.display()))?;
                return Ok(p);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", p.display())),
        }
    }
    Err(format!("{}: too many files named {name}", dir.display()))
}

/// `name` for the `n`th copy: itself first, then `a (2).pdf`, as browsers
/// number a download whose name is taken.
fn numbered(name: &str, n: u32) -> String {
    if n == 1 {
        return name.to_string();
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
        _ => format!("{name} ({n})"),
    }
}

fn read_head(p: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut head = Vec::with_capacity(HEAD as usize);
    std::fs::File::open(p)
        .and_then(|f| f.take(HEAD).read_to_end(&mut head))
        .map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(head)
}

/// The file's bytes, through the pane's own ssh (as an upload goes).
fn download(
    path: &str,
    ssh: &[String],
    cancel: &AtomicBool,
    deadline: Instant,
    meter: &Arc<paste::Meter>,
) -> Result<Vec<u8>, String> {
    let host = crate::pane::ssh_destination(ssh.iter().skip(1).map(String::as_str))
        .unwrap_or_else(|| "the far side".into());
    let remote = remote_cat(path).ok_or_else(|| format!("cannot fetch `{path}`"))?;
    let argv =
        paste::upload_argv(ssh, &remote).ok_or("cannot tell where the ssh in this pane goes")?;
    let mut tries = 0;
    let bytes = loop {
        tries += 1;
        meter.rewind(0);
        match paste::run_metered(
            Command::new(&argv[0]).args(&argv[1..]),
            None,
            cancel,
            deadline,
            Some((meter.clone(), paste::Count::ReceivedSized)),
        ) {
            Ok(out) => break out,
            // 255 is ssh's own failure: no connection. Once more, as uploads do.
            Err(Failed::Exit(Some(255), _))
                if tries == 1 && paste::wait(cancel, paste::RETRY_AFTER, deadline) => {}
            Err(Failed::Exit(Some(255), err)) => {
                return Err(format!(
                    "could not reach {host}: {}",
                    paste::ssh_reason(&err)
                ));
            }
            Err(f) => return Err(f.message(&argv[0])),
        }
    };
    let (_, start) = paste::sized_header(&bytes)
        .ok_or_else(|| format!("{host} did not say how big {path} is"))?;
    let bytes = bytes[start..].to_vec();
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!("{path} is over {} MB", MAX_BYTES >> 20));
    }
    Ok(bytes)
}

/// Make a downloaded file seen. On a desktop, its folder opens in the file
/// manager. Android has no folder to open: Termux's opener (`termux-open`,
/// which `xdg-open` is there) takes files only and does nothing with a
/// folder, so the file is announced to the media store instead
/// (`termux-media-scan`, from the `termux-api` package), which puts it in
/// Files' recent list and, for a picture, the gallery. Without that command
/// the file is still in the shared Download folder, and the toast says where.
pub fn show_download(p: &Path) -> Result<(), String> {
    if cfg!(target_os = "android") {
        if let Ok(mut child) = Command::new("termux-media-scan")
            .arg(p)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        return Ok(());
    }
    open(p.parent().unwrap_or(p))
}

/// The desktop's opener, left running on its own: a viewer (or the file
/// manager, given a folder) outlives the call.
pub fn open(p: &Path) -> Result<(), String> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut child = Command::new(opener)
        .arg(p)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{opener}: {e}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> Vec<String> {
        DEFAULT_KINDS.iter().map(|k| k.to_string()).collect()
    }

    #[test]
    fn only_pictures_documents_and_media_open_by_default() {
        let kinds = defaults();
        for ok in ["a.png", "Shot.JPG", "doc.pdf", "clip.webm", "x.tar.flac"] {
            assert!(openable(ok, &kinds), "{ok}");
        }
        for no in [
            "run.sh",
            "app.desktop",
            "page.html",
            "pic.svg",
            "png",
            ".png",
            "noext",
        ] {
            assert!(!openable(no, &kinds), "{no}");
        }
    }

    #[test]
    fn the_kinds_allowed_are_the_ones_named() {
        let kinds = vec!["html".to_string(), "PNG".to_string(), "sh".to_string()];
        assert!(openable("usage.HTML", &kinds));
        assert!(!openable("a.png", &kinds), "not named in lowercase");
        assert!(!openable("a.pdf", &kinds), "not named at all");
        assert!(!openable("run.sh", &kinds), "never a kind ranma can check");
        assert!(known_kind("svg") && known_kind("wav"));
        assert!(!known_kind("sh") && !known_kind("desktop") && !known_kind("HTML"));
    }

    #[test]
    fn what_is_not_opened_unasked_says_why() {
        let kinds = defaults();
        let png = b"\x89PNG\r\n\x1a\n";
        assert_eq!(why_ask("a.png", &kinds, png), None);
        assert_eq!(
            why_ask("usage.html", &kinds, b"<html>").as_deref(),
            Some("`html` is not in open_here_kinds")
        );
        assert_eq!(
            why_ask("README", &kinds, b"text").as_deref(),
            Some("it has no extension")
        );
        assert_eq!(
            why_ask("a.png", &kinds, b"GIF89a").as_deref(),
            Some("it is not what its name says")
        );
        for (name, head, what) in [
            ("a.png", &b"#!/bin/sh\n"[..], "a script"),
            ("x.txt", b"\xef\xbb\xbf#!/usr/bin/env python", "a script"),
            (
                "app.desktop",
                b"\n[Desktop Entry]\nExec=x",
                "a .desktop entry",
            ),
            ("tool", b"\x7fELF\x02", "a program"),
            ("setup.exe", b"MZ\x90\0", "a Windows program"),
            ("run.sh", b"echo hi\n", "a program or a script"),
            ("Tool.AppImage", b"\0\0", "a program or a script"),
        ] {
            let why = why_ask(name, &kinds, head).unwrap();
            assert!(
                why.ends_with(&format!("it looks like {what}: opening it may run it")),
                "{name}: {why}"
            );
        }
        // An allowed kind with the right bytes is never asked about, and
        // what the list opens unasked is only what is named in it.
        let html = vec!["html".to_string()];
        assert_eq!(why_ask("usage.html", &html, b"<html>"), None);
        assert!(why_ask("a.png", &html, png).is_some());
    }

    #[test]
    fn a_text_kind_must_be_plain_text() {
        assert!(looks_like("a.html", b"<!doctype html><p>caf\xc3\xa9</p>\n"));
        assert!(looks_like("a.md", b"\xef\xbb\xbf# Title\r\n\tx\x1b[0m\x0c"));
        assert!(looks_like("a.txt", b""), "an empty file runs nothing");
        // The head may cut a character in two.
        assert!(looks_like("a.txt", b"caf\xc3"));
        assert!(!looks_like("a.html", b"#!/bin/sh\nrm -rf ~\n"));
        assert!(!looks_like("a.txt", b"\xef\xbb\xbf#!/usr/bin/env python\n"));
        assert!(!looks_like("a.html", b"\n [Desktop Entry]\nExec=x"));
        assert!(!looks_like("a.svg", b"\x7fELF\x02\x01"));
        assert!(!looks_like("a.json", b"{}\0"));
        assert!(!looks_like("a.csv", b"a,b\xff\xfe,c"));
        // Only the head is read: what is past it does not count.
        let mut long = vec![b'a'; HEAD as usize];
        long.push(0);
        assert!(looks_like("a.txt", &long));
    }

    #[test]
    fn the_bytes_must_be_what_the_name_says() {
        assert!(looks_like("a.png", b"\x89PNG\r\n\x1a\n...."));
        assert!(looks_like("a.jpeg", b"\xff\xd8\xff\xe0"));
        assert!(looks_like("a.webp", b"RIFF\0\0\0\0WEBPVP8 "));
        assert!(looks_like("a.mp4", b"\0\0\0\x20ftypisom"));
        assert!(looks_like("a.pdf", b"%PDF-1.7"));
        assert!(!looks_like("a.png", b"#!/bin/sh\nrm -rf ~\n"));
        assert!(!looks_like("a.png", b"[Desktop Entry]\nExec=x"));
        assert!(!looks_like("a.wav", b"RIFF\0\0\0\0WEBP"));
        assert!(!looks_like("a.png", b""));
    }

    #[test]
    fn the_far_command_quotes_the_path_and_refuses_control_characters() {
        assert_eq!(
            remote_cat("/tmp/it's a.png").unwrap(),
            r#"sh -c 'wc -c < "$1" && exec cat -- "$1"' ranma '/tmp/it'\''s a.png'"#
        );
        // Run as a login shell would run it: the size, then the file.
        let dir = std::env::temp_dir().join(format!("ranma-fetch-cat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("it's a.png");
        std::fs::write(&f, b"abc").unwrap();
        let out = Command::new("sh")
            .arg("-c")
            .arg(remote_cat(&f.display().to_string()).unwrap())
            .output()
            .unwrap();
        let (size, start) = paste::sized_header(&out.stdout).unwrap();
        assert_eq!((size, &out.stdout[start..]), (3, &b"abc"[..]));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(remote_cat("relative.png"), None);
        assert_eq!(remote_cat("/tmp/a\nrm -rf ~.png"), None);
    }

    #[test]
    fn a_local_file_is_checked_by_name_and_content() {
        let dir = std::env::temp_dir().join(format!("ranma-fetch-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("fake.png");
        std::fs::write(&fake, b"#!/bin/sh\n").unwrap();
        let script = dir.join("x.sh");
        std::fs::write(&script, b"#!/bin/sh\n").unwrap();
        let job = |p: &Path, last: bool| Job {
            path: p.display().to_string(),
            ssh: None,
            want: Want::Open,
            kinds: defaults(),
            last,
            cancel: Arc::new(AtomicBool::new(false)),
            meter: Default::default(),
        };
        let ask = |p: &Path| bring(&job(p, true), None).unwrap().ask.unwrap_or_default();
        let fake_ask = ask(&fake);
        assert!(fake_ask.contains("not what its name says"), "{fake_ask}");
        assert!(fake_ask.contains("looks like a script"), "{fake_ask}");
        let script_ask = ask(&script);
        assert!(
            script_ask.contains("`sh` is not in open_here_kinds"),
            "{script_ask}"
        );
        assert!(script_ask.contains("may run it"), "{script_ask}");
        let real = dir.join("real.png");
        std::fs::write(&real, b"\x89PNG\r\n\x1a\nrest").unwrap();
        assert_eq!(
            bring(&job(&real, true), None).unwrap(),
            Fetched {
                path: real.clone(),
                ask: None
            },
            "a kind in the list, and its bytes: opened unasked"
        );
        // A ranma in the middle of a chain does not judge: the one at the
        // keyboard asks.
        assert_eq!(bring(&job(&script, false), None).unwrap().ask, None);
        // `work` on a middle machine opens nothing, so it can run here.
        assert_eq!(work(&job(&real, false)).unwrap().path, real);
        assert!(bring(&job(&dir.join("gone.png"), true), None).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ranma-fetch-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_copy_is_numbered_as_a_browser_numbers_it() {
        assert_eq!(numbered("a.pdf", 1), "a.pdf");
        assert_eq!(numbered("a.pdf", 2), "a (2).pdf");
        assert_eq!(numbered("a.tar.gz", 3), "a.tar (3).gz");
        assert_eq!(numbered("Makefile", 2), "Makefile (2)");
        assert_eq!(numbered(".env", 2), ".env (2)");
    }

    /// A download never overwrites what is in Downloads, and the same file
    /// twice is one copy.
    #[test]
    fn keeping_never_overwrites_and_does_not_duplicate() {
        let dir = scratch("keep");
        let first = keep(&dir, "a.txt", b"one").unwrap();
        assert_eq!(first, dir.join("a.txt"));
        assert_eq!(keep(&dir, "a.txt", b"one").unwrap(), first, "the same file");
        let second = keep(&dir, "a.txt", b"two").unwrap();
        assert_eq!(second, dir.join("a (2).txt"));
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
        assert_eq!(keep(&dir, "a.txt", b"two").unwrap(), second);
        let nested = keep(&dir.join("new"), "b", b"x").unwrap();
        assert_eq!(nested, dir.join("new/b"), "the folder is made");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A download takes any file, since nothing runs it: a script lands in
    /// Downloads, where an open would refuse it. A folder is refused.
    #[test]
    fn a_download_takes_any_file_but_not_a_folder() {
        let dir = scratch("dl");
        let src = dir.join("run.sh");
        std::fs::write(&src, b"#!/bin/sh\n").unwrap();
        let downloads = dir.join("Downloads");
        let job = |p: &Path, last: bool| Job {
            path: p.display().to_string(),
            ssh: None,
            want: Want::Download,
            kinds: Vec::new(),
            last,
            cancel: Arc::new(AtomicBool::new(false)),
            meter: Default::default(),
        };
        // Not the last machine: only checked, left where it is to pass on.
        assert_eq!(bring(&job(&src, false), None).unwrap().path, src);
        let folder = bring(&job(&dir, false), None);
        assert!(folder.is_err(), "a folder: {folder:?}");
        let copy = bring(&job(&src, true), Some(&downloads)).unwrap();
        assert_eq!(copy.ask, None, "a download is never asked about");
        let copy = copy.path;
        assert_eq!(copy, downloads.join("run.sh"));
        assert_eq!(std::fs::read(&copy).unwrap(), b"#!/bin/sh\n");
        // An open asks about the same file first.
        let open = Job {
            want: Want::Open,
            ..job(&src, true)
        };
        assert!(bring(&open, None).unwrap().ask.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole download, with a stand-in for ssh that runs the far
    /// command here: the size line is read off and counted against, and only
    /// the file is kept.
    #[test]
    fn a_download_over_ssh_counts_its_bytes_and_keeps_only_the_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("ssh");
        let ssh = dir.join("fake-ssh");
        std::fs::write(
            &ssh,
            "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let src = dir.join("report 1.pdf");
        let body = vec![b'x'; 100_000];
        std::fs::write(&src, &body).unwrap();
        let job = Job {
            path: src.display().to_string(),
            ssh: Some(vec![ssh.display().to_string(), "vps".into()]),
            want: Want::Download,
            kinds: Vec::new(),
            last: true,
            cancel: Arc::new(AtomicBool::new(false)),
            meter: Default::default(),
        };
        let got = bring(&job, Some(&dir.join("Downloads"))).unwrap();
        assert_eq!(got.path, dir.join("Downloads/report_1.pdf"), "a safe name");
        assert_eq!(std::fs::read(&got.path).unwrap(), body);
        assert_eq!(
            job.meter.progress(),
            crate::toast::Progress {
                done: 100_000,
                total: Some(100_000)
            }
        );
        // A file the far side does not have: its error, not a size.
        let gone = Job {
            path: dir.join("gone.pdf").display().to_string(),
            ..job
        };
        let why = bring(&gone, Some(&dir.join("Downloads"))).unwrap_err();
        assert!(why.contains("gone.pdf"), "{why}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_downloads_folder_is_somewhere_absolute() {
        assert!(downloads_dir().is_absolute());
    }
}
