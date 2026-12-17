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

/// The kinds a far machine may have opened here unless `open_here_kinds`
/// says otherwise, by extension: pictures, documents and media, which a
/// viewer shows.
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
/// executable) is never opened at another machine's asking.
pub fn known_kind(ext: &str) -> bool {
    DEFAULT_KINDS.contains(&ext) || TEXT_KINDS.contains(&ext)
}

/// Whether a file of this name may be opened here at another machine's
/// asking, given the kinds allowed (`open_here_kinds`).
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

/// The far side's half: the file on stdout. A path with a control character
/// in it is refused rather than quoted, since it would travel inside a
/// command line.
pub fn remote_cat(path: &str) -> Option<String> {
    if !path.starts_with('/') || path.chars().any(char::is_control) {
        return None;
    }
    Some(format!("cat -- '{}'", path.replace('\'', r"'\''")))
}

/// What the machine at the keyboard does with the file once it is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    /// Open it with the desktop's opener (`ranma.open_here`): pictures,
    /// documents and media only, since an opener may run what it is given.
    Open,
    /// Keep it in the Downloads folder and open that folder
    /// (`ranma.download_here`): any file, since nothing runs it.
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
    /// The kinds this ranma opens (`open_here_kinds`), checked when `want`
    /// is [`Want::Open`].
    pub kinds: Vec<String>,
    /// This machine is the one at the keyboard: do what `want` says once the
    /// file is here. Otherwise only fetch it, to pass it on up.
    pub last: bool,
    pub cancel: Arc<AtomicBool>,
}

/// The file's path here, checked and, on the last machine, opened or kept
/// in Downloads; or why not.
pub fn work(job: &Job) -> Result<PathBuf, String> {
    let downloads = (job.want == Want::Download && job.last).then(downloads_dir);
    let here = bring(job, downloads.as_deref())?;
    if job.last {
        match job.want {
            Want::Open => open(&here)?,
            Want::Download => open(here.parent().unwrap_or(&here))?,
        }
    }
    Ok(here)
}

/// The file here and checked, kept in `downloads` when that is given; all
/// of [`work`] but the opening, so a test can run it.
fn bring(job: &Job, downloads: Option<&Path>) -> Result<PathBuf, String> {
    let deadline = Instant::now() + TIMEOUT;
    let name = Path::new(&job.path)
        .file_name()
        .map(|n| paste::safe_name(&n.to_string_lossy()))
        .unwrap_or_else(|| "file".into());
    let checked = job.want == Want::Open;
    if checked && !openable(&name, &job.kinds) {
        let kind = extension(&name).unwrap_or_else(|| "no extension".into());
        return Err(format!(
            "{name}: `{kind}` is not in open_here_kinds, so it is not opened from another machine"
        ));
    }
    let wrong = || format!("{name} is not what its name says");
    let here = match &job.ssh {
        None => {
            let p = PathBuf::from(&job.path);
            paste::check_file(&p)?;
            if checked && !looks_like(&name, &read_head(&p)?) {
                return Err(wrong());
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
            let bytes = download(&job.path, ssh, &job.cancel, deadline)?;
            if checked && !looks_like(&name, &bytes) {
                return Err(wrong());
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
    Ok(here)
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
) -> Result<Vec<u8>, String> {
    let host = crate::pane::ssh_destination(ssh.iter().skip(1).map(String::as_str))
        .unwrap_or_else(|| "the far side".into());
    let remote = remote_cat(path).ok_or_else(|| format!("cannot fetch `{path}`"))?;
    let argv =
        paste::upload_argv(ssh, &remote).ok_or("cannot tell where the ssh in this pane goes")?;
    let mut tries = 0;
    let bytes = loop {
        tries += 1;
        match paste::run_raw(
            Command::new(&argv[0]).args(&argv[1..]),
            None,
            cancel,
            deadline,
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
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!("{path} is over {} MB", MAX_BYTES >> 20));
    }
    Ok(bytes)
}

/// The desktop's opener, left running on its own: a viewer (or the file
/// manager, given a folder) outlives the call.
fn open(p: &Path) -> Result<(), String> {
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
            r"cat -- '/tmp/it'\''s a.png'"
        );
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
        let job = |p: &Path| Job {
            path: p.display().to_string(),
            ssh: None,
            want: Want::Open,
            kinds: defaults(),
            last: false,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        assert!(
            work(&job(&fake))
                .unwrap_err()
                .contains("not what its name says")
        );
        assert!(
            work(&job(&script))
                .unwrap_err()
                .contains("`sh` is not in open_here_kinds")
        );
        let real = dir.join("real.png");
        std::fs::write(&real, b"\x89PNG\r\n\x1a\nrest").unwrap();
        assert_eq!(work(&job(&real)).unwrap(), real);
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
        };
        // Not the last machine: only checked, left where it is to pass on.
        assert_eq!(bring(&job(&src, false), None).unwrap(), src);
        let folder = bring(&job(&dir, false), None);
        assert!(folder.is_err(), "a folder: {folder:?}");
        let copy = bring(&job(&src, true), Some(&downloads)).unwrap();
        assert_eq!(copy, downloads.join("run.sh"));
        assert_eq!(std::fs::read(&copy).unwrap(), b"#!/bin/sh\n");
        // An open still refuses the same file.
        let open = Job {
            want: Want::Open,
            ..job(&src, true)
        };
        assert!(
            bring(&open, None)
                .unwrap_err()
                .contains("not in open_here_kinds")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_downloads_folder_is_somewhere_absolute() {
        assert!(downloads_dir().is_absolute());
    }
}
