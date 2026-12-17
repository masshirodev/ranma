//! Pasting files into a pane that runs ssh (DESIGN.md, "Pasting files into
//! a pane that runs ssh"). The parsing is pure and tested; [`work`] is the
//! body of the thread that reads the clipboard, uploads and answers with the
//! paths to type. Nothing here runs on the render or PTY path.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub const MAX_BYTES: u64 = 50 * 1024 * 1024;
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// How long `paste.image_command` may take. It may be a picker a person
/// browses in (Android's, through `termux-storage-get`), so it gets its own
/// time, and the upload its [`TIMEOUT`] after it.
pub const PICK_TIMEOUT: Duration = Duration::from_secs(300);

/// A file a paste or the clipboard names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Named {
    Local(PathBuf),
    /// `C:\...`, under WSL: `wslpath` turns it into a local one.
    Windows(String),
}

/// The files a paste names, when that is all it is: every word or line one
/// absolute path (plain, quoted, backslash-escaped, or a `file://` URI) of a
/// file that `is_file` says is there. A line that is one path with spaces in
/// it counts as one, as a file manager copies it. Text that merely contains a
/// path is not one. A Windows path cannot be looked at before `wslpath`, so it
/// counts as there.
pub fn paths(text: &str, wsl: bool, is_file: impl Fn(&Path) -> bool) -> Option<Vec<Named>> {
    let there = |n: &Named| match n {
        Named::Local(p) => is_file(p),
        Named::Windows(_) => true,
    };
    let mut out = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(n) = one_path(line, wsl).filter(there) {
            out.push(n);
            continue;
        }
        for w in words(line)? {
            out.push(one_path(&w, wsl).filter(there)?);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// One path, the whole of `t`.
fn one_path(t: &str, wsl: bool) -> Option<Named> {
    let t = unquote(t);
    let named = if let Some(rest) = t.strip_prefix("file://") {
        let path = rest.strip_prefix("localhost").unwrap_or(rest);
        if !path.starts_with('/') {
            return None;
        }
        Named::Local(PathBuf::from(percent_decode(path)?))
    } else if t.starts_with('/') {
        Named::Local(PathBuf::from(unescape(t)))
    } else if wsl && is_windows_path(t) && !t.contains('"') {
        // No Windows name has a `"` in it, so one means several quoted paths.
        Named::Windows(t.to_string())
    } else {
        return None;
    };
    let named_something = match &named {
        Named::Local(p) => p.file_name().is_some(),
        Named::Windows(w) => !w.ends_with('\\'),
    };
    named_something.then_some(named)
}

/// A line split where a shell would split it, each word kept as it was
/// written (its quotes and backslashes are [`one_path`]'s to read). `None`
/// for a quote left open.
fn words(line: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                cur.push(c);
                if c == q {
                    quote = None;
                }
            }
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                cur.push(c);
            }
            None if c == '\\' => {
                cur.push(c);
                cur.extend(chars.next());
            }
            None if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    Some(out)
}

fn unquote(t: &str) -> &str {
    for q in ['\'', '"'] {
        if t.len() >= 2 && t.starts_with(q) && t.ends_with(q) {
            return &t[1..t.len() - 1];
        }
    }
    t
}

/// `my\ file.png` as a shell-quoting terminal drops it: a backslash takes the
/// next character as it is.
fn unescape(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut chars = t.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            c => out.push(c),
        }
    }
    out
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn is_windows_path(t: &str) -> bool {
    let b = t.as_bytes();
    b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\'
}

/// Whether this server runs under WSL, where the clipboard is Windows'.
pub fn wsl() -> bool {
    let release = crate::os::kernel_release();
    is_wsl(|v| std::env::var(v).ok(), release.as_deref())
}

/// WSL by its variable, else by the kernel's release (`...-microsoft-standard-WSL2`,
/// WSL1's `...-Microsoft`). The variable alone is not enough: a server started
/// by WSL's boot-time `login` inherits a scrubbed environment with no `WSL_*`
/// in it, though Windows interop works there all the same.
fn is_wsl(env: impl Fn(&str) -> Option<String>, release: Option<&str>) -> bool {
    env("WSL_DISTRO_NAME").is_some_and(|v| !v.is_empty())
        || release.is_some_and(|r| r.to_ascii_lowercase().contains("microsoft"))
}

/// How the clipboard is read: files copied in a file manager, else an image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Clipboard {
    /// `powershell.exe`, saving an image to a file: WSLg's Wayland bridge
    /// carries text reliably and images not.
    Wsl,
    /// `osascript` running JavaScript for Automation against the pasteboard:
    /// file URLs when Finder copied files, else the image (PNG, or TIFF made
    /// PNG), with nothing to install.
    Mac,
    /// `wl-paste`.
    Wayland,
    /// `xclip`.
    X11,
    /// `paste.image_command`, through `sh -c`: PNG on stdout, or a `files`
    /// line and then absolute paths, one a line ([`shell_files`]).
    Shell(String),
}

/// The configured command, else the platform's: WSL's (`wsl`, from [`wsl`]),
/// macOS's (`mac`), else what the environment the server started in offers.
pub fn clipboard(
    custom: Option<&str>,
    wsl: bool,
    mac: bool,
    env: impl Fn(&str) -> Option<String>,
) -> Option<Clipboard> {
    let set = |v: &str| env(v).is_some_and(|s| !s.is_empty());
    if let Some(c) = custom {
        Some(Clipboard::Shell(c.to_string()))
    } else if wsl {
        Some(Clipboard::Wsl)
    } else if mac {
        Some(Clipboard::Mac)
    } else if set("WAYLAND_DISPLAY") {
        Some(Clipboard::Wayland)
    } else if set("DISPLAY") {
        Some(Clipboard::X11)
    } else {
        None
    }
}

/// macOS's pasteboard, read by `osascript -l JavaScript -e this PATH`: the
/// paths of copied files after a `files` line, else the image written to
/// PATH as PNG and `image` printed, else nothing.
const MAC_PASTEBOARD: &str = r#"ObjC.import("AppKit");
function run(argv) {
  var pb = $.NSPasteboard.generalPasteboard;
  var urls = pb.readObjectsForClassesOptions($([$.NSURL]), $({ NSPasteboardURLReadingFileURLsOnlyKey: true }));
  if (urls && urls.count > 0) {
    var out = ["files"];
    for (var i = 0; i < urls.count; i++) out.push(urls.objectAtIndex(i).path.js);
    return out.join("\n");
  }
  var png = pb.dataForType("public.png");
  if (png.isNil()) {
    var tiff = pb.dataForType("public.tiff");
    if (tiff.isNil()) return "";
    png = $.NSBitmapImageRep.imageRepWithData(tiff).representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $());
  }
  png.writeToFileAtomically(argv[0], true);
  return "image";
}"#;

/// The argv reading the clipboard as `mime` (`TARGETS` lists what it holds).
fn read_argv(c: &Clipboard, mime: &str) -> Vec<String> {
    let v: &[&str] = match (c, mime) {
        (Clipboard::Wayland, "TARGETS") => &["wl-paste", "--list-types"],
        (Clipboard::Wayland, m) => &["wl-paste", "--no-newline", "--type", m],
        (_, m) => &["xclip", "-selection", "clipboard", "-t", m, "-o"],
    };
    v.iter().map(|s| s.to_string()).collect()
}

/// The local files a `text/uri-list` names; other schemes are left out.
fn file_uris(list: &str) -> Vec<Named> {
    list.lines()
        .map(str::trim)
        .filter(|l| l.starts_with("file://"))
        .filter_map(|l| one_path(l, false))
        .collect()
}

/// The ssh command that runs `remote` over the same connection as the `ssh`
/// whose argv is `args`: its options and destination, its own remote command
/// dropped. Options that would make it wait on a prompt, fight the session's
/// forwards, give binary input a tty, run no command or go to the background
/// are overridden; the `-o`s come first because ssh keeps the first value.
pub fn upload_argv(args: &[String], remote: &str) -> Option<Vec<String>> {
    let rest: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    let dest = crate::pane::ssh_destination_at(&rest)?;
    let mut v = vec![
        args.first()?.clone(),
        "-o".into(),
        "BatchMode=yes".into(),
        "-o".into(),
        "ClearAllForwardings=yes".into(),
        "-T".into(),
    ];
    let mut i = 0;
    while i < dest {
        let a = rest[i];
        if a == "--" {
            break;
        }
        match a.strip_prefix('-') {
            Some(flags) if !flags.is_empty() => {
                let (kept, takes_next) = strip_flags(flags);
                if !kept.is_empty() {
                    v.push(format!("-{kept}"));
                }
                if takes_next && i + 1 < dest {
                    i += 1;
                    v.push(rest[i].to_string());
                }
            }
            _ => v.push(a.to_string()),
        }
        i += 1;
    }
    v.push("--".into());
    v.push(rest[dest].to_string());
    v.push(remote.to_string());
    Some(v)
}

/// A cluster of ssh flags without `t`, `N` and `f`, and whether its last flag
/// takes the next argument as its value. A value glued on (`-p22`) is kept as
/// it is.
fn strip_flags(flags: &str) -> (String, bool) {
    const WITH_VALUE: &str = "BbcDEeFIiJLlmOoPpQRSWw";
    let mut kept = String::new();
    for (i, c) in flags.char_indices() {
        if WITH_VALUE.contains(c) {
            kept.push_str(&flags[i..]);
            return (kept, i + c.len_utf8() == flags.len());
        }
        if !matches!(c, 't' | 'N' | 'f') {
            kept.push(c);
        }
    }
    (kept, false)
}

/// The far side's half: a directory only this user can use, the file from
/// stdin, and its absolute path on stdout (the program across may not expand
/// `~`). Through `sh -c`, since the login shell there may not be a POSIX one.
/// `hash` and `name` come from [`hash_of`] and [`safe_name`], so they need no
/// quoting.
pub fn remote_command(hash: &str, name: &str) -> String {
    format!(
        "sh -c 'd=\"${{TMPDIR:-/tmp}}/ranma-paste-$(id -u)\"; mkdir -p -m 700 \"$d\" && [ -O \"$d\" ] && mkdir -p \"$d/{hash}\" && cat > \"$d/{hash}/{name}\" && printf %s \"$d/{hash}/{name}\"'"
    )
}

/// The directory these bytes go in: the same file is the same directory, on
/// every machine of a chain, so pasting it again replaces the copy.
pub fn hash_of(bytes: &[u8]) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// A file's name as the far side gets it: letters (any script), digits and
/// `._+-`, everything else `_`. It travels inside a shell command, and the
/// program across reads it, so the name stays recognisable but inert.
pub fn safe_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '_' | '+' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(150)
        .collect();
    if s.starts_with('-') {
        s.insert(0, '_');
    }
    if s.is_empty() || s.chars().all(|c| c == '.') {
        s = "file".into();
    }
    s
}

/// Paths as they are typed: one word each, quoted only when they need it.
pub fn typed<S: AsRef<str>>(paths: &[S]) -> String {
    let quote = |p: &str| {
        let plain = !p.is_empty()
            && p.chars()
                .all(|c| c.is_alphanumeric() || "/._+-:@%,=".contains(c));
        if plain {
            p.to_string()
        } else {
            format!("'{}'", p.replace('\'', r"'\''"))
        }
    };
    paths
        .iter()
        .map(|p| quote(p.as_ref()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// This machine's paste directory, made if missing and refused unless it is
/// ours: in `/tmp` the name is predictable, so somebody may have made it first.
pub fn local_dir() -> Result<PathBuf, String> {
    private_dir("ranma-paste")
}

/// `$TMPDIR/<prefix>-UID`, made if missing and refused unless it is ours.
pub fn private_dir(prefix: &str) -> Result<PathBuf, String> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let uid = unsafe { libc::getuid() };
    let dir = std::env::temp_dir().join(format!("{prefix}-{uid}"));
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    }
    let m = std::fs::symlink_metadata(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !m.is_dir() || m.uid() != uid || m.mode() & 0o077 != 0 {
        return Err(format!(
            "{} is not a private directory of yours",
            dir.display()
        ));
    }
    Ok(dir)
}

/// How far a transfer has got, counted on its thread and read by the window
/// manager for the toast's bar (DESIGN.md, "A transfer shows how far it
/// has got").
#[derive(Debug, Default)]
pub struct Meter {
    done: AtomicU64,
    /// 0 while the size is not known.
    total: AtomicU64,
}

impl Meter {
    pub fn progress(&self) -> crate::toast::Progress {
        crate::toast::Progress {
            done: self.done.load(Ordering::Relaxed),
            total: Some(self.total.load(Ordering::Relaxed)).filter(|t| *t > 0),
        }
    }

    pub(crate) fn add(&self, n: u64) {
        self.done.fetch_add(n, Ordering::Relaxed);
    }

    fn done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }

    /// Back to `n` done: a try that failed and goes again counts afresh.
    pub(crate) fn rewind(&self, n: u64) {
        self.done.store(n, Ordering::Relaxed);
    }

    pub(crate) fn set_total(&self, n: u64) {
        self.total.store(n, Ordering::Relaxed);
    }
}

/// Which way a metered command's bytes are counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Count {
    /// What it reads from its stdin (an upload).
    Sent,
    /// What it prints, whose first line is the size of what follows (a
    /// download: `wc -c` before `cat`).
    ReceivedSized,
}

/// Where the files come from.
#[derive(Debug, Clone)]
pub enum Source {
    Clipboard(Clipboard),
    Files(Vec<Named>),
}

/// One paste to carry out, on its own thread.
pub struct Job {
    pub source: Source,
    /// The pane's `ssh` argv; `None` leaves the files here and types their
    /// paths.
    pub ssh: Option<Vec<String>>,
    pub cancel: Arc<AtomicBool>,
    /// Bytes sent so far, of all the files' sizes together.
    pub meter: Arc<Meter>,
}

/// What to type, or why there is nothing.
pub fn work(job: &Job) -> Result<String, String> {
    let (named, deadline) = match &job.source {
        // A configured command may be a picker someone browses in: its own
        // time, then the upload's whole TIMEOUT.
        Source::Clipboard(c @ Clipboard::Shell(_)) => {
            let named = from_clipboard(c, &job.cancel, Instant::now() + PICK_TIMEOUT)?;
            (named, Instant::now() + TIMEOUT)
        }
        Source::Clipboard(c) => {
            let deadline = Instant::now() + TIMEOUT;
            (from_clipboard(c, &job.cancel, deadline)?, deadline)
        }
        Source::Files(named) => (named.clone(), Instant::now() + TIMEOUT),
    };
    let mut files = Vec::with_capacity(named.len());
    for n in named {
        let p = match n {
            Named::Local(p) => p,
            Named::Windows(w) => {
                let mut cmd = Command::new("wslpath");
                cmd.arg("-u").arg(&w);
                crate::wslinterop::apply(&mut cmd);
                let out = run(&mut cmd, None, &job.cancel, deadline)?;
                PathBuf::from(String::from_utf8_lossy(&out).trim())
            }
        };
        check_file(&p)?;
        files.push(p);
    }
    let Some(ssh) = &job.ssh else {
        let local: Vec<String> = files.iter().map(|p| p.display().to_string()).collect();
        return Ok(typed(&local));
    };
    let host = crate::pane::ssh_destination(ssh.iter().skip(1).map(String::as_str))
        .unwrap_or_else(|| "the far side".into());
    job.meter.set_total(
        files
            .iter()
            .filter_map(|p| std::fs::metadata(p).ok())
            .map(|m| m.len())
            .sum(),
    );
    let mut far = Vec::with_capacity(files.len());
    for p in &files {
        far.push(upload(p, ssh, &host, &job.cancel, deadline, &job.meter)?);
    }
    Ok(typed(&far))
}

/// One file to the far side; its path there.
fn upload(
    path: &Path,
    ssh: &[String],
    host: &str,
    cancel: &AtomicBool,
    deadline: Instant,
    meter: &Arc<Meter>,
) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let name = path
        .file_name()
        .map(|n| safe_name(&n.to_string_lossy()))
        .unwrap_or_else(|| "file".into());
    let argv = upload_argv(ssh, &remote_command(&hash_of(&bytes), &name))
        .ok_or("cannot tell where the ssh in this pane goes")?;
    let mut tries = 0;
    let before = meter.done();
    let out = loop {
        tries += 1;
        meter.rewind(before);
        let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        match run_metered(
            Command::new(&argv[0]).args(&argv[1..]),
            Some(file),
            cancel,
            deadline,
            Some((meter.clone(), Count::Sent)),
        ) {
            Ok(out) => break out,
            // 255 is ssh's own failure, not the command's: no connection. A
            // tunnel that is reconnecting is back a moment later, so once more.
            Err(Failed::Exit(Some(255), _))
                if tries == 1 && wait(cancel, RETRY_AFTER, deadline) => {}
            Err(Failed::Exit(Some(255), err)) => {
                return Err(format!("could not reach {host}: {}", ssh_reason(&err)));
            }
            Err(f) => return Err(f.message(&argv[0])),
        }
    };
    let far = String::from_utf8_lossy(&out).trim().to_string();
    if !far.starts_with('/') {
        return Err(format!("the far side answered `{far}`, not a path"));
    }
    Ok(far)
}

/// A regular file, small enough to carry. A folder is refused, not packed.
pub(crate) fn check_file(p: &Path) -> Result<(), String> {
    let m = std::fs::metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
    if m.is_dir() {
        return Err(format!(
            "{} is a folder; only files are carried",
            p.display()
        ));
    }
    if !m.is_file() {
        return Err(format!("{} is not a file", p.display()));
    }
    if m.len() > MAX_BYTES {
        return Err(format!("{} is over {} MB", p.display(), MAX_BYTES >> 20));
    }
    Ok(())
}

/// The files `paste.image_command` named, when its output starts with a
/// `files` line (the protocol the macOS pasteboard script uses): each line
/// after it one absolute path. `None` for anything else, which is taken as
/// PNG; PNG starts with `\x89PNG`, so the two cannot be confused. A relative
/// path is refused rather than read against ranma's own directory, which is
/// not the command's.
pub fn shell_files(out: &[u8]) -> Option<Result<Vec<Named>, String>> {
    let text = std::str::from_utf8(out).ok()?;
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    if lines.next() != Some("files") {
        return None;
    }
    let mut named = Vec::new();
    for l in lines {
        if !l.starts_with('/') {
            return Some(Err(format!(
                "paste.image_command named `{l}`, not an absolute path"
            )));
        }
        named.push(Named::Local(PathBuf::from(l)));
    }
    if named.is_empty() {
        return Some(Err("paste.image_command named no files".into()));
    }
    Some(Ok(named))
}

/// What the clipboard holds: the files copied in a file manager when there
/// are any, else its image, saved under [`local_dir`] by its hash.
fn from_clipboard(
    c: &Clipboard,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<Vec<Named>, String> {
    const NOTHING: &str = "the clipboard holds no image and no files";
    let bytes = match c {
        Clipboard::Wsl => {
            let dir = local_dir()?;
            let tmp = dir.join(format!(".clipboard-{}.png", std::process::id()));
            let mut cmd = Command::new("wslpath");
            cmd.arg("-w").arg(&tmp);
            crate::wslinterop::apply(&mut cmd);
            let win = run(&mut cmd, None, cancel, deadline)?;
            let win = String::from_utf8_lossy(&win).trim().replace('\'', "''");
            let script = format!(
                "[Console]::OutputEncoding = [Text.Encoding]::UTF8; \
                 Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; \
                 if ([Windows.Forms.Clipboard]::ContainsFileDropList()) {{ 'files'; [Windows.Forms.Clipboard]::GetFileDropList(); exit 0 }}; \
                 $i = [Windows.Forms.Clipboard]::GetImage(); if ($i -eq $null) {{ exit 3 }}; \
                 $i.Save('{win}', [System.Drawing.Imaging.ImageFormat]::Png)"
            );
            let mut cmd = Command::new("powershell.exe");
            cmd.args(["-NoProfile", "-NonInteractive", "-STA", "-Command", &script]);
            crate::wslinterop::apply(&mut cmd);
            let r = run(&mut cmd, None, cancel, deadline);
            let out = match r {
                Ok(out) => out,
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e);
                }
            };
            let out = String::from_utf8_lossy(&out);
            let mut lines = out.lines().map(str::trim).filter(|l| !l.is_empty());
            if lines.next() == Some("files") {
                return Ok(lines.map(|w| Named::Windows(w.to_string())).collect());
            }
            let bytes = std::fs::read(&tmp).map_err(|_| NOTHING.to_string());
            let _ = std::fs::remove_file(&tmp);
            bytes?
        }
        Clipboard::Mac => {
            let dir = local_dir()?;
            let tmp = dir.join(format!(".clipboard-{}.png", std::process::id()));
            let r = run(
                Command::new("osascript")
                    .args(["-l", "JavaScript", "-e", MAC_PASTEBOARD])
                    .arg(&tmp),
                None,
                cancel,
                deadline,
            );
            let out = match r {
                Ok(out) => out,
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e);
                }
            };
            let out = String::from_utf8_lossy(&out);
            let mut lines = out.lines().map(str::trim).filter(|l| !l.is_empty());
            if lines.next() == Some("files") {
                return Ok(lines.map(|p| Named::Local(PathBuf::from(p))).collect());
            }
            let bytes = std::fs::read(&tmp).map_err(|_| NOTHING.to_string());
            let _ = std::fs::remove_file(&tmp);
            bytes?
        }
        Clipboard::Wayland | Clipboard::X11 => {
            let argv = read_argv(c, "TARGETS");
            let types = run(
                Command::new(&argv[0]).args(&argv[1..]),
                None,
                cancel,
                deadline,
            )?;
            let types = String::from_utf8_lossy(&types);
            let has = |t: &str| types.lines().any(|l| l.trim() == t);
            if has("text/uri-list") {
                let argv = read_argv(c, "text/uri-list");
                let list = run(
                    Command::new(&argv[0]).args(&argv[1..]),
                    None,
                    cancel,
                    deadline,
                )?;
                let files = file_uris(&String::from_utf8_lossy(&list));
                if !files.is_empty() {
                    return Ok(files);
                }
            }
            if !has("image/png") {
                return Err(NOTHING.into());
            }
            let argv = read_argv(c, "image/png");
            run(
                Command::new(&argv[0]).args(&argv[1..]),
                None,
                cancel,
                deadline,
            )?
        }
        Clipboard::Shell(s) => {
            let out = match run_raw(Command::new("sh").arg("-c").arg(s), None, cancel, deadline) {
                Ok(out) => out,
                Err(Failed::TimedOut) => {
                    return Err(format!(
                        "paste.image_command took over {}s",
                        PICK_TIMEOUT.as_secs()
                    ));
                }
                Err(f) => return Err(f.message("paste.image_command")),
            };
            if let Some(files) = shell_files(&out) {
                return files;
            }
            out
        }
    };
    if bytes.is_empty() {
        return Err(NOTHING.into());
    }
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!(
            "the clipboard's image is over {} MB",
            MAX_BYTES >> 20
        ));
    }
    let dir = local_dir()?.join(hash_of(&bytes));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join("clipboard.png");
    std::fs::write(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(vec![Named::Local(path)])
}

/// How long a failed connection waits before its one retry.
pub(crate) const RETRY_AFTER: Duration = Duration::from_secs(1);

/// Sleep, unless cancelled or past the deadline first; whether it slept.
pub(crate) fn wait(cancel: &AtomicBool, d: Duration, deadline: Instant) -> bool {
    let until = Instant::now() + d;
    if until >= deadline {
        return false;
    }
    while Instant::now() < until {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// Why ssh failed, from its stderr: its last two lines that say something.
/// The very last is often only "Connection closed by UNKNOWN port 65535"
/// (a ProxyJump's placeholder), with the reason on the line before.
pub fn ssh_reason(stderr: &str) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("Killed by signal"))
        .collect();
    let why = lines[lines.len().saturating_sub(2)..].join("; ");
    if why.is_empty() {
        "ssh gave no reason".into()
    } else {
        why
    }
}

/// How a command failed.
#[derive(Debug)]
pub(crate) enum Failed {
    Cancelled,
    TimedOut,
    Spawn(String),
    /// Its exit code (none if a signal ended it) and its stderr.
    Exit(Option<i32>, String),
}

impl Failed {
    pub(crate) fn message(self, name: &str) -> String {
        match self {
            Failed::Cancelled => "cancelled".into(),
            Failed::TimedOut => format!("{name} took over {}s", TIMEOUT.as_secs()),
            Failed::Spawn(e) => format!("{name}: {e}"),
            Failed::Exit(Some(3), _) if name == "powershell.exe" => {
                "the clipboard holds no image and no files".into()
            }
            Failed::Exit(_, err) if crate::wslinterop::unreachable(&err) => {
                format!("{name}: {}", crate::wslinterop::UNREACHABLE)
            }
            Failed::Exit(code, err) => match err.lines().map(str::trim).rfind(|l| !l.is_empty()) {
                Some(why) => format!("{name}: {why}"),
                None => format!(
                    "{name} failed (exit {})",
                    code.map_or("by a signal".into(), |c| c.to_string())
                ),
            },
        }
    }
}

/// How much a metered copy moves at a time.
const CHUNK: usize = 64 * 1024;

/// The most a size line may take before the bytes it sizes.
pub(crate) const HEADER_MAX: usize = 32;

/// The size a download's first line gives, and where the file starts after
/// it: `wc -c` prints `1234` (`    1234` on a BSD) and a newline. `None`
/// while the line has not all come, or when it is not a size.
pub(crate) fn sized_header(b: &[u8]) -> Option<(u64, usize)> {
    let end = b.iter().take(HEADER_MAX).position(|&c| c == b'\n')?;
    let size = std::str::from_utf8(&b[..end]).ok()?.trim().parse().ok()?;
    Some((size, end + 1))
}

/// Run a command to its end, its stdout collected (up to [`MAX_BYTES`]), unless
/// it is cancelled or the deadline passes, which kill it.
fn run(
    cmd: &mut Command,
    stdin: Option<std::fs::File>,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<Vec<u8>, String> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    run_raw(cmd, stdin, cancel, deadline).map_err(|f| f.message(&name))
}

pub(crate) fn run_raw(
    cmd: &mut Command,
    stdin: Option<std::fs::File>,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<Vec<u8>, Failed> {
    run_metered(cmd, stdin, cancel, deadline, None)
}

/// [`run_raw`], its bytes counted on `meter` the way `Count` says as they
/// go. An upload's stdin then goes through a pipe this side fills, so what
/// ssh has taken is what is counted: ssh takes no more than its window
/// ahead of what the far side has, so the count keeps up with the network.
pub(crate) fn run_metered(
    cmd: &mut Command,
    stdin: Option<std::fs::File>,
    cancel: &AtomicBool,
    deadline: Instant,
    meter: Option<(Arc<Meter>, Count)>,
) -> Result<Vec<u8>, Failed> {
    let sent = meter
        .as_ref()
        .filter(|(_, c)| *c == Count::Sent)
        .map(|(m, _)| m.clone());
    let (stdin, feed) = match (stdin, sent) {
        (Some(file), Some(m)) => (Stdio::piped(), Some((file, m))),
        (stdin, _) => (stdin.map_or(Stdio::null(), Stdio::from), None),
    };
    cmd.stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // A program written a moment ago can be "busy" while a child forked
    // meanwhile by another thread still holds the writer's descriptor, up to
    // its exec. It clears in microseconds.
    let mut tries = 0;
    let mut child = loop {
        match cmd.spawn() {
            Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) && tries < 50 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            r => break r.map_err(|e| Failed::Spawn(e.to_string()))?,
        }
    };
    let mut out = child.stdout.take().expect("piped");
    let mut err = child.stderr.take().expect("piped");
    // Fed and closed on a thread of its own: the child may print before it
    // has read all of it. A child that stops reading (killed, or gone) ends
    // the copy with a broken pipe.
    let feeder = feed.and_then(|(mut file, m)| {
        let mut to = child.stdin.take()?;
        Some(std::thread::spawn(move || {
            use std::io::Write;
            let mut chunk = vec![0; CHUNK];
            while let Ok(n @ 1..) = file.read(&mut chunk) {
                if to.write_all(&chunk[..n]).is_err() {
                    break;
                }
                m.add(n as u64);
            }
        }))
    });
    let received = meter
        .filter(|(_, c)| *c == Count::ReceivedSized)
        .map(|(m, _)| m);
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let limit = MAX_BYTES + 1 + HEADER_MAX as u64;
        let Some(m) = received else {
            let _ = (&mut out).take(limit).read_to_end(&mut buf);
            return buf;
        };
        let mut chunk = vec![0; CHUNK];
        let mut sized = false;
        while (buf.len() as u64) < limit {
            let Ok(n @ 1..) = out.read(&mut chunk) else {
                break;
            };
            buf.extend_from_slice(&chunk[..n]);
            if !sized && let Some((size, header)) = sized_header(&buf) {
                sized = true;
                m.set_total(size);
                m.add((buf.len() - header) as u64);
            } else if sized {
                m.add(n as u64);
            }
        }
        buf
    });
    let err_reader = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = (&mut err).take(4096).read_to_string(&mut buf);
        buf
    });
    let status = loop {
        if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if cancel.load(Ordering::Relaxed) {
                Failed::Cancelled
            } else {
                Failed::TimedOut
            });
        }
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(Failed::Spawn(e.to_string())),
        }
    };
    let out = reader.join().unwrap_or_default();
    let err = err_reader.join().unwrap_or_default();
    if let Some(f) = feeder {
        let _ = f.join();
    }
    if !status.success() {
        return Err(Failed::Exit(status.code(), err));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn a_paste_names_files_only_when_that_is_all_it_is() {
        let there = [
            "/tmp/a.png",
            "/tmp/my shot.jpg",
            "/tmp/b.zip",
            "/tmp/page.html",
        ];
        let is_file = |p: &Path| there.iter().any(|t| Path::new(t) == p);
        let at = |t: &str, wsl| paths(t, wsl, is_file);
        let local = |ps: &[&str]| Some(ps.iter().map(|p| Named::Local(p.into())).collect());
        assert_eq!(at("/tmp/a.png", false), local(&["/tmp/a.png"]));
        assert_eq!(at("  /tmp/b.zip\n", false), local(&["/tmp/b.zip"]));
        assert_eq!(
            at("/tmp/page.html", false),
            local(&["/tmp/page.html"]),
            "any file"
        );
        assert_eq!(
            at("/tmp/my shot.jpg", false),
            local(&["/tmp/my shot.jpg"]),
            "a file manager's plain path, spaces and all"
        );
        assert_eq!(
            at("'/tmp/my shot.jpg'", false),
            local(&["/tmp/my shot.jpg"])
        );
        assert_eq!(
            at("/tmp/my\\ shot.jpg", false),
            local(&["/tmp/my shot.jpg"])
        );
        assert_eq!(
            at("file:///tmp/my%20shot.jpg", false),
            local(&["/tmp/my shot.jpg"])
        );
        assert_eq!(
            at("file://localhost/tmp/b.zip", false),
            local(&["/tmp/b.zip"])
        );
        assert_eq!(
            at("/tmp/b.zip '/tmp/my shot.jpg' /tmp/a.png", false),
            local(&["/tmp/b.zip", "/tmp/my shot.jpg", "/tmp/a.png"]),
            "several dropped at once"
        );
        assert_eq!(
            at("/tmp/a.png\n/tmp/b.zip", false),
            local(&["/tmp/a.png", "/tmp/b.zip"]),
            "one a line"
        );
        assert_eq!(at("/tmp/gone.png", false), None, "not there");
        assert_eq!(at("/tmp", false), None, "a folder is not a file");
        assert_eq!(at("see /tmp/a.png", false), None, "more than paths");
        assert_eq!(at("/tmp/a.png /tmp/gone.png", false), None, "one not there");
        assert_eq!(at("'/tmp/a.png", false), None, "a quote left open");
        assert_eq!(at("a.png", false), None, "relative");
        assert_eq!(at("", false), None);
        assert_eq!(at("file://box/tmp/a.png", false), None, "another host");
        assert_eq!(at(r"C:\Users\me\a.zip", false), None, "not under WSL");
        assert_eq!(
            at(r"C:\Users\me\My Files\a.zip", true),
            Some(vec![Named::Windows(r"C:\Users\me\My Files\a.zip".into())])
        );
        assert_eq!(
            at(r#""C:\a b.zip" C:\c.html"#, true),
            Some(vec![
                Named::Windows(r"C:\a b.zip".into()),
                Named::Windows(r"C:\c.html".into())
            ]),
            "Windows Terminal quotes the ones with spaces"
        );
    }

    #[test]
    fn a_uri_list_names_only_local_files() {
        assert_eq!(
            file_uris(
                "# copied\r\nfile:///home/me/a%20b.zip\r\nhttps://x.org/c\r\nfile:///home/me/d.html\n"
            ),
            vec![
                Named::Local("/home/me/a b.zip".into()),
                Named::Local("/home/me/d.html".into())
            ]
        );
    }

    #[test]
    fn names_travel_inert_and_paths_are_typed_as_words() {
        assert_eq!(
            safe_name("report v2 (final).html"),
            "report_v2__final_.html"
        );
        assert_eq!(safe_name("日本語.txt"), "日本語.txt");
        assert_eq!(safe_name("a'b;$(x).zip"), "a_b___x_.zip");
        assert_eq!(safe_name("-rf"), "_-rf");
        assert_eq!(safe_name(".."), "file");
        assert_eq!(safe_name(".env"), ".env");
        assert_eq!(
            typed(&["/tmp/a.zip", "/tmp/my shot.png", "/tmp/it's"]),
            r"/tmp/a.zip '/tmp/my shot.png' '/tmp/it'\''s'"
        );
    }

    #[test]
    fn the_upload_keeps_the_connection_and_drops_what_would_hang_it() {
        let argv = upload_argv(
            &s(&["ssh", "-tt", "-p", "2222", "-A", "me@vps", "tmux", "a"]),
            "R",
        )
        .unwrap();
        assert_eq!(
            argv,
            s(&[
                "ssh",
                "-o",
                "BatchMode=yes",
                "-o",
                "ClearAllForwardings=yes",
                "-T",
                "-p",
                "2222",
                "-A",
                "--",
                "me@vps",
                "R"
            ])
        );
        // Glued values stay, flags beside a value lose only t, N and f.
        let argv = upload_argv(
            &s(&["/usr/bin/ssh", "-Ntp22", "-J", "jump", "-L8080:x:80", "pc"]),
            "R",
        )
        .unwrap();
        assert_eq!(
            &argv[6..],
            s(&["-p22", "-J", "jump", "-L8080:x:80", "--", "pc", "R"]).as_slice()
        );
        let argv = upload_argv(&s(&["ssh", "--", "vps"]), "R").unwrap();
        assert_eq!(&argv[6..], s(&["--", "vps", "R"]).as_slice());
        assert_eq!(
            upload_argv(&s(&["ssh", "-p", "22"]), "R"),
            None,
            "no destination"
        );
    }

    #[test]
    fn the_clipboard_is_read_with_what_the_platform_has() {
        let env = |vars: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                vars.iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert_eq!(
            clipboard(None, true, false, env(&[("WAYLAND_DISPLAY", "wayland-0")])),
            Some(Clipboard::Wsl),
            "WSLg sets WAYLAND_DISPLAY too"
        );
        assert_eq!(
            clipboard(
                None,
                false,
                false,
                env(&[("WAYLAND_DISPLAY", "wayland-1"), ("DISPLAY", ":0")])
            ),
            Some(Clipboard::Wayland)
        );
        assert_eq!(
            clipboard(None, false, false, env(&[("DISPLAY", ":0")])),
            Some(Clipboard::X11)
        );
        assert_eq!(
            read_argv(&Clipboard::Wayland, "text/uri-list"),
            s(&["wl-paste", "--no-newline", "--type", "text/uri-list"])
        );
        assert_eq!(
            read_argv(&Clipboard::X11, "TARGETS"),
            s(&["xclip", "-selection", "clipboard", "-t", "TARGETS", "-o"])
        );
        assert_eq!(clipboard(None, false, false, env(&[])), None);
        assert_eq!(
            clipboard(None, false, true, env(&[("DISPLAY", ":0")])),
            Some(Clipboard::Mac),
            "a Mac with XQuartz still has the pasteboard"
        );
        assert_eq!(
            clipboard(Some("pngpaste -"), true, false, env(&[("DISPLAY", ":0")])),
            Some(Clipboard::Shell("pngpaste -".into()))
        );
    }

    /// A server started by WSL's boot-time `login` has no `WSL_*` variables;
    /// the kernel still says it is WSL.
    #[test]
    fn wsl_is_known_by_its_kernel_when_the_environment_was_scrubbed() {
        let env = |vars: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                vars.iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert!(is_wsl(env(&[("WSL_DISTRO_NAME", "Arch")]), None));
        assert!(is_wsl(
            env(&[]),
            Some("6.18.33.1-microsoft-standard-WSL2\n")
        ));
        assert!(is_wsl(env(&[]), Some("4.4.0-19041-Microsoft")), "WSL1");
        assert!(!is_wsl(env(&[]), Some("6.18.51-1-lts")));
        assert!(!is_wsl(env(&[("WSL_DISTRO_NAME", "")]), None));
    }

    /// The reason ssh gives is on the line before its last, behind a ProxyJump.
    #[test]
    fn ssh_says_why_on_the_line_before_its_last() {
        assert_eq!(
            ssh_reason("stdio forwarding failed\nConnection closed by UNKNOWN port 65535\n"),
            "stdio forwarding failed; Connection closed by UNKNOWN port 65535"
        );
        assert_eq!(
            ssh_reason("Warning: x\nssh: Could not resolve hostname nope\nKilled by signal 1.\n"),
            "Warning: x; ssh: Could not resolve hostname nope"
        );
        assert_eq!(ssh_reason(""), "ssh gave no reason");
    }

    /// No connection (ssh's 255) is tried once more, then said plainly.
    #[test]
    fn an_unreachable_host_is_tried_twice_and_named() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ranma-paste-retry-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ssh = dir.join("fake-ssh");
        let count = dir.join("count");
        std::fs::write(
            &ssh,
            format!(
                "#!/bin/sh\necho x >> {}\necho 'stdio forwarding failed' >&2\necho 'Connection closed by UNKNOWN port 65535' >&2\nexit 255\n",
                count.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let img = dir.join("shot.png");
        std::fs::write(&img, b"png").unwrap();
        let job = Job {
            source: Source::Files(vec![Named::Local(img)]),
            ssh: Some(vec![ssh.display().to_string(), "work".into()]),
            cancel: Arc::new(AtomicBool::new(false)),
            meter: Default::default(),
        };
        let err = work(&job).unwrap_err();
        assert_eq!(
            err,
            "could not reach work: stdio forwarding failed; Connection closed by UNKNOWN port 65535"
        );
        assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_command_may_name_files_instead_of_an_image() {
        assert_eq!(shell_files(b"\x89PNG\r\n"), None);
        assert_eq!(shell_files(b""), None);
        assert_eq!(shell_files(b"filesystem\n/a\n"), None);
        assert_eq!(
            shell_files(b"files\n/a/b.pdf\n\n/c d.jpg\n"),
            Some(Ok(vec![
                Named::Local("/a/b.pdf".into()),
                Named::Local("/c d.jpg".into())
            ]))
        );
        assert_eq!(
            shell_files(b"files\nb.pdf\n"),
            Some(Err(
                "paste.image_command named `b.pdf`, not an absolute path".into()
            ))
        );
        assert_eq!(
            shell_files(b"files\n"),
            Some(Err("paste.image_command named no files".into()))
        );
    }

    /// `paste.image_command` naming a file: it is carried as a file, with its
    /// own name, not saved as `clipboard.png`; a failing command says so.
    #[test]
    fn a_command_naming_a_file_types_its_path() {
        let dir = std::env::temp_dir().join(format!("ranma-paste-shell-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pdf = dir.join("picked.pdf");
        std::fs::write(&pdf, b"%PDF-1.7").unwrap();
        let job = |cmd: String| Job {
            source: Source::Clipboard(Clipboard::Shell(cmd)),
            ssh: None,
            cancel: Arc::new(AtomicBool::new(false)),
            meter: Default::default(),
        };
        let typed_path = work(&job(format!("printf 'files\\n%s\\n' '{}'", pdf.display()))).unwrap();
        assert_eq!(typed_path, typed(&[pdf.display().to_string()]));
        let err = work(&job("echo nope >&2; exit 1".into())).unwrap_err();
        assert_eq!(err, "paste.image_command: nope");
        let err = work(&job(format!("printf 'files\\n%s\\n' '{}'", dir.display()))).unwrap_err();
        assert!(err.contains("is a folder"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_file_is_one_place() {
        assert_eq!(hash_of(b"abc"), hash_of(b"abc"));
        assert_ne!(hash_of(b"abc"), hash_of(b"abd"));
        assert_eq!(hash_of(b"abc").len(), 16);
    }

    #[test]
    fn a_size_line_is_read_off_the_front() {
        assert_eq!(sized_header(b"1234\nbody"), Some((1234, 5)));
        assert_eq!(sized_header(b"    1234\nbody"), Some((1234, 9)), "a BSD wc");
        assert_eq!(sized_header(b"12"), None, "not all here yet");
        assert_eq!(sized_header(b"cat: x: No such file\n"), None);
        assert_eq!(sized_header(&[b'1'; 40]), None, "too long to be a size");
    }

    /// What a download prints is counted as it comes, against the size its
    /// first line gives; an upload's stdin as the command takes it.
    #[test]
    fn a_metered_command_counts_both_ways() {
        let never = AtomicBool::new(false);
        let soon = Instant::now() + TIMEOUT;
        let m = Arc::new(Meter::default());
        let out = run_metered(
            Command::new("sh").args(["-c", "printf '5\nhello'"]),
            None,
            &never,
            soon,
            Some((m.clone(), Count::ReceivedSized)),
        )
        .unwrap();
        assert_eq!(out, b"5\nhello");
        assert_eq!(
            m.progress(),
            crate::toast::Progress {
                done: 5,
                total: Some(5)
            }
        );
        let dir = std::env::temp_dir().join(format!("ranma-meter-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("in");
        std::fs::write(&src, vec![7u8; 200_000]).unwrap();
        let m = Arc::new(Meter::default());
        let out = run_metered(
            Command::new("sh").args(["-c", "wc -c"]),
            Some(std::fs::File::open(&src).unwrap()),
            &never,
            soon,
            Some((m.clone(), Count::Sent)),
        )
        .unwrap();
        assert_eq!(String::from_utf8_lossy(&out).trim(), "200000");
        assert_eq!(m.progress().done, 200_000);
        assert_eq!(m.progress().total, None, "the caller says the size");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole upload, with a stand-in for ssh that runs the remote command
    /// here: the far side's half is real shell, so its quoting is tested.
    #[test]
    fn an_upload_types_the_far_paths() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ranma-paste-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // The far side's TMPDIR is this test's own: in the shared one, every
        // test process of the user writes the same `ranma-paste-UID/<hash>`
        // (the content is fixed) and removes it after, so two suites at once
        // (two worktrees) deleted each other's upload mid-read (card c518).
        let far_tmp = dir.join("far");
        std::fs::create_dir_all(&far_tmp).unwrap();
        let ssh = dir.join("fake-ssh");
        std::fs::write(
            &ssh,
            format!(
                "#!/bin/sh\nfor a; do last=$a; done\nTMPDIR={} exec sh -c \"$last\"\n",
                typed(&[far_tmp.display().to_string()])
            ),
        )
        .unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let zip = dir.join("build (1).zip");
        std::fs::write(&zip, b"PK not really").unwrap();
        let html = dir.join("page.html");
        std::fs::write(&html, b"<p>hi</p>").unwrap();
        let job = Job {
            source: Source::Files(vec![Named::Local(zip), Named::Local(html)]),
            ssh: Some(vec![ssh.display().to_string(), "-t".into(), "vps".into()]),
            cancel: Arc::new(AtomicBool::new(false)),
            meter: Default::default(),
        };
        let typed = work(&job).unwrap();
        let far: Vec<&str> = typed.split(' ').collect();
        assert_eq!(far.len(), 2, "{typed}");
        assert!(
            far[0].ends_with(&format!("/{}/build__1_.zip", hash_of(b"PK not really"))),
            "{typed}"
        );
        assert!(
            far.iter()
                .all(|f| f.starts_with(&format!("{}/ranma-paste-", far_tmp.display()))),
            "{typed}"
        );
        assert_eq!(std::fs::read(far[0]).unwrap(), b"PK not really");
        assert_eq!(std::fs::read(far[1]).unwrap(), b"<p>hi</p>");
        // Both files counted as they went, against both files' sizes.
        let all = (b"PK not really".len() + b"<p>hi</p>".len()) as u64;
        assert_eq!(
            job.meter.progress(),
            crate::toast::Progress {
                done: all,
                total: Some(all)
            }
        );

        // A folder is refused before anything is sent.
        let job = Job {
            source: Source::Files(vec![Named::Local(dir.clone())]),
            ssh: Some(vec![ssh.display().to_string(), "vps".into()]),
            cancel: Arc::new(AtomicBool::new(false)),
            meter: Default::default(),
        };
        assert!(work(&job).unwrap_err().contains("is a folder"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
