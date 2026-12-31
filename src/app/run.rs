//! The event loop, in its two forms.
//!
//! **Server** (`ranma server`, what `ranma` starts): the window manager draws
//! into a buffer that goes to every client attached, and keeps running with
//! none. Closing the terminal, or losing the SSH connection, only detaches.
//! **Standalone** (`ranma --standalone`): the same loop drawing to its own
//! terminal, ending with it; for tests and for when a server is not wanted.
//!
//! Everything but where the bytes go and who the input comes from is shared,
//! so the two cannot drift apart.

use std::io::{Stdout, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use crossterm::cursor::SetCursorStyle;
use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, MouseEventKind,
};
use crossterm::execute;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect as RRect;
use ratatui::{Terminal, TerminalOptions, Viewport};

use super::{App, FRAME, cursor_style, spawn_input_thread, watch_config};
use crate::config::Config;
use crate::layout::PaneId;
use crate::pane::AppEvent;
use crate::proto::{self, ToClient};
use crate::render::{self, CursorState};

/// Where a frame's bytes go: the terminal ranma runs in, or a buffer the
/// server sends to its client after each round of the loop.
enum Sink {
    Stdout(Stdout),
    /// Shared with the loop, which takes what was written after each round
    /// (ratatui keeps its backend's writer to itself).
    Buffer(Arc<Mutex<Vec<u8>>>),
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Sink::Stdout(s) => s.write(buf),
            Sink::Buffer(b) => b.lock().expect("buffer lock").write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Sink::Stdout(s) => s.flush(),
            Sink::Buffer(_) => Ok(()),
        }
    }
}

type Term = Terminal<CrosstermBackend<Sink>>;

fn terminal(sink: Sink, cols: u16, rows: u16) -> Result<Term> {
    // A fixed viewport sized by hand: a server has no terminal of its own to
    // ask, and the standalone loop resizes on the same events.
    Ok(Terminal::with_options(
        CrosstermBackend::new(sink),
        TerminalOptions {
            viewport: Viewport::Fixed(RRect::new(0, 0, cols.max(1), rows.max(1))),
        },
    )?)
}

/// Start over at `cols` x `rows`: a new terminal with no previous frame, and
/// the screen cleared, so the next draw paints everything. Used on attach and on
/// every resize instead of ratatui's resize/clear, which ask the backend for the
/// terminal's size — and a server has no terminal to ask.
fn restart(
    term: &mut Term,
    buffer: Option<&Arc<Mutex<Vec<u8>>>>,
    cols: u16,
    rows: u16,
) -> Result<()> {
    let sink = match buffer {
        Some(b) => Sink::Buffer(b.clone()),
        None => Sink::Stdout(std::io::stdout()),
    };
    *term = terminal(sink, cols, rows)?;
    term.backend_mut().write_all(b"\x1b[H\x1b[2J")?;
    Ok(())
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// How long a write to a client may block before that client is dropped. A
/// terminal that stopped reading (a tablet asleep behind an SSH connection)
/// must not freeze the screen of every other terminal on the server.
const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(1);

/// A client attached to a server.
struct Client {
    id: u64,
    writer: UnixStream,
    /// Its build: only a client that knows `ToClient::Switch` is sent one.
    build: String,
    /// What it said when it attached, its size kept current: handed over with
    /// it on an upgrade.
    hello: proto::Hello,
    /// The press that made it drive is being swallowed, with the drag and
    /// release that follow it (see [`Clients::arrive`]).
    swallowing: bool,
    /// What tells it from every other terminal, on any machine (see `loops`).
    mark: String,
    /// The marks last written to it, so only a change is.
    marks_sent: Vec<String>,
    /// It is shown in one of this server's own panes, and a question asks
    /// which end goes: nothing is drawn on it meanwhile, which is what stops
    /// the loop (see `marks`).
    held: bool,
    /// The pane its mark came out of while that pane's title named no ranma,
    /// which the loop detection passes over: logged when it changes.
    passed_over: Option<PaneId>,
    /// Why a write to it failed. Its stream may be cut mid-frame, so nothing
    /// more is written and the event loop drops it.
    failed: Option<String>,
}

impl Client {
    fn new(id: u64, writer: UnixStream, hello: proto::Hello) -> Client {
        let _ = writer.set_write_timeout(Some(CLIENT_WRITE_TIMEOUT));
        Client {
            id,
            writer,
            build: hello.build.clone(),
            hello,
            swallowing: false,
            mark: crate::nestbar::new_click_token(),
            marks_sent: Vec::new(),
            held: false,
            passed_over: None,
            failed: None,
        }
    }

    fn send(&mut self, m: &ToClient) {
        if self.failed.is_none()
            && let Err(e) = proto::send_to_client(&mut self.writer, m)
        {
            self.failed = Some(write_failure(&e));
        }
    }

    /// Log that it left and why, once: what takes it off the list says so.
    fn left(&self, why: &str, still: usize) {
        crate::journal::info(format!(
            "a terminal left: {why} ({still} still attached, mark {})",
            crate::nestbar::short_mark(&self.mark)
        ));
    }

    /// Close its connection outright, since its reader thread holds a clone of
    /// it: after a write that timed out, the stream is mid-frame and useless.
    fn hang_up(&self) {
        let _ = self.writer.shutdown(std::net::Shutdown::Both);
    }
}

/// Why a client was dropped, from the error its write gave.
fn write_failure(e: &std::io::Error) -> String {
    use std::io::ErrorKind::{TimedOut, WouldBlock};
    if matches!(e.kind(), WouldBlock | TimedOut) {
        format!(
            "dropped, it took no output for {} s",
            CLIENT_WRITE_TIMEOUT.as_secs()
        )
    } else {
        format!("dropped, writing to it failed: {e}")
    }
}

/// The clients of a server, most recently active first (DESIGN.md, "Several
/// terminals on one server"). The front one **drives**: the screen has its
/// size, its colours and its title. Every client is sent the same bytes.
#[derive(Default)]
struct Clients {
    list: Vec<Client>,
    /// The client the screen was last set up for.
    driving: Option<u64>,
}

impl Clients {
    fn position(&self, id: u64) -> Option<usize> {
        self.list.iter().position(|c| c.id == id)
    }

    fn get(&self, id: u64) -> Option<&Client> {
        self.list.iter().find(|c| c.id == id)
    }

    fn remove(&mut self, id: u64) -> Option<Client> {
        let at = self.position(id)?;
        Some(self.list.remove(at))
    }

    /// The round's output to every client drawn on: the same bytes, but for
    /// the image placeholders, which only one that shows images can draw.
    fn send_frame(&mut self, bytes: Vec<u8>) {
        let plain = self
            .list
            .iter()
            .any(|c| !c.hello.graphics)
            .then(|| crate::graphics::without_placeholders(&bytes))
            .flatten()
            .map(ToClient::Output);
        let full = ToClient::Output(bytes);
        for c in self.list.iter_mut().filter(|c| !c.held) {
            let out = plain.as_ref().filter(|_| !c.hello.graphics);
            c.send(out.unwrap_or(&full));
        }
    }

    /// Hang up every client a write failed on, whichever write it was.
    fn drop_failed(&mut self) {
        while let Some(at) = self.list.iter().position(|c| c.failed.is_some()) {
            let c = self.list.remove(at);
            c.hang_up();
            c.left(c.failed.as_deref().unwrap_or_default(), self.list.len());
        }
    }

    /// Input from the client at `at`: it is the most recently active now.
    fn touch(&mut self, at: usize) {
        let c = self.list.remove(at);
        self.list.insert(0, c);
    }

    /// Input from the client at `at`: someone at a terminal that is not driving
    /// makes it drive. Returns whether the event goes on to the app. A click
    /// that takes the drive does not: its position was read off the screen as
    /// it was before the resize, so it would land on whatever is there after
    /// it. The drag and release that follow it are swallowed with it. A key or
    /// a paste has no position and goes through.
    fn arrive(&mut self, at: usize, ev: &Event) -> bool {
        if let Event::Mouse(m) = ev
            && self.list[at].swallowing
        {
            if matches!(m.kind, MouseEventKind::Up(_)) {
                self.list[at].swallowing = false;
            }
            return false;
        }
        if at == 0 {
            return true;
        }
        if !is_presence(ev) {
            // The pointer passing over a terminal that is not driving: its
            // position is on a screen of another size, so it hovers nothing.
            // A release still ends a drag that began there before it lost the
            // screen, so that drag is not left held.
            return !matches!(ev, Event::Mouse(m) if !matches!(m.kind, MouseEventKind::Up(_)));
        }
        self.touch(at);
        match ev {
            Event::Mouse(m) => {
                self.list[0].swallowing = matches!(m.kind, MouseEventKind::Down(_));
                false
            }
            _ => true,
        }
    }

    /// The front client's hello when the screen is not set up for it yet:
    /// after it typed, or after the one driving left.
    fn new_driver(&mut self) -> Option<proto::Hello> {
        let front = self.list.first().map(|c| c.id);
        if front == self.driving {
            return None;
        }
        self.driving = front;
        self.list.first().map(|c| c.hello.clone())
    }

    /// Where the screen is drawn, and so the size every client is sent.
    fn size(&self) -> Option<(u16, u16)> {
        self.list.first().map(|c| (c.hello.cols, c.hello.rows))
    }
}

/// Input that means someone is at that terminal, and so moves the screen to
/// it. Not a resize, and not a focus report: every terminal answers the
/// focus-reporting mode with one as it is (re)enabled on each attach. Of the
/// mouse, only a press or the wheel: with motion reporting on, the pointer
/// crossing a terminal on its way elsewhere (a desk seen through VNC) would
/// otherwise take the screen from the one being typed in.
fn is_presence(ev: &Event) -> bool {
    match ev {
        Event::Key(_) | Event::Paste(_) => true,
        Event::Mouse(m) => !matches!(
            m.kind,
            MouseEventKind::Moved | MouseEventKind::Drag(_) | MouseEventKind::Up(_)
        ),
        _ => false,
    }
}

/// Standalone: ranma in this terminal, ending with it.
pub fn run(config: Config) -> Result<()> {
    crate::journal::start("standalone");
    let (tx, rx) = mpsc::channel();
    // Raw mode, the alternate screen, and a panic hook that puts the terminal
    // back before the panic message prints.
    drop(ratatui::try_init().context("setting up the terminal")?);
    let (cols, rows) = crossterm::terminal::size()?;
    let mut term = terminal(Sink::Stdout(std::io::stdout()), cols, rows)?;
    let result = (|| -> Result<()> {
        execute!(term.backend_mut(), EnableBracketedPaste, EnableFocusChange)?;
        // Keep the host's title to give back on exit (xterm's title stack).
        term.backend_mut().write_all(b"\x1b[22;0t")?;
        // Before the input thread exists: the replies are read straight off the
        // terminal here, and none may be left for crossterm to take for keys.
        let replies = crate::hostcolors::query_all(Duration::from_millis(300));
        let typed_early = replies.typed_early;
        let mut app = App::new(config, tx.clone(), cols, rows);
        app.host_colors = replies.colors;
        app.set_outer(replies.outer);
        app.set_outer_colors(replies.outer_colors);
        app.host_graphics = replies.graphics;
        if let Some((w, h)) = crate::client::cell_px() {
            crate::graphics::set_cell_px(w, h);
        }
        if replies.kitty_keys {
            crate::input::push_keyboard_flags();
        }
        let _ipc = listen(&mut app, &tx, None);
        app.driven_by(crate::client::mobile_env(), crate::pane::over_ssh());
        app.open_pane(None).context("starting the first pane")?;
        if !typed_early.is_empty()
            && let Some(p) = app.focused_pane()
        {
            p.write(typed_early);
        }
        app.after_event();
        spawn_input_thread(tx.clone());
        start_background(&app, &tx);
        app.watcher = watch_config(tx, &app.config.packages);
        event_loop(&mut app, &rx, &mut term, None, None, Vec::new())
    })();
    crate::input::pop_keyboard_flags();
    let out = term.backend_mut();
    let _ = out.write_all(b"\x1b[23;0t");
    let _ = execute!(
        out,
        DisableMouseCapture,
        DisableBracketedPaste,
        DisableFocusChange,
        SetCursorStyle::DefaultUserShape
    );
    let _ = out.flush();
    ratatui::restore();
    result
}

/// Server: ranma with no terminal of its own, serving clients on the socket
/// named `name`, until its last pane closes or it is quit.
pub fn run_server(config: Config, name: &str) -> Result<()> {
    remember_exe();
    crate::journal::start(name);
    crate::journal::info(format!("server started, {}", crate::update::BUILD_SHA));
    let (tx, rx) = mpsc::channel();
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let mut term = terminal(Sink::Buffer(buffer.clone()), 80, 24)?;
    let mut app = App::new(config, tx.clone(), 80, 24);
    let path = crate::ipc::server_socket(name);
    let _ipc = listen(&mut app, &tx, Some(path));
    if _ipc.is_none() {
        anyhow::bail!("could not listen; see the status above");
    }
    start_background(&app, &tx);
    watch_termination(&tx);
    app.watcher = watch_config(tx, &app.config.packages);
    app.server_name = Some(name.to_string());
    // A server started, not upgraded: it offers what the last one of its
    // name left (after a reboot, say).
    app.start_snapshots(name, true);
    app.resume_update();
    let result = event_loop(
        &mut app,
        &rx,
        &mut term,
        Some(name),
        Some(&buffer),
        Vec::new(),
    );
    // Ended by an error, the loop left its panes as they were: write what
    // they hold. (Ended well, it wrote the snapshot before closing them.)
    if result.is_err() {
        app.write_snapshot();
    }
    result
}

/// The binary a server was started from. After `install.sh` replaces it, this
/// path holds the new build, while `/proc/self/exe` still reads the old one.
static SERVER_EXE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

fn remember_exe() {
    crate::os::keep_running_binary();
    if let Ok(p) = std::env::current_exe() {
        // A path that was already replaced reads "… (deleted)": not ours.
        let p = std::path::PathBuf::from(
            p.to_string_lossy()
                .trim_end_matches(" (deleted)")
                .to_string(),
        );
        let _ = SERVER_EXE.set(p);
    }
}

/// A server that took a new build: everything the old one handed over,
/// taken back. If it cannot be, the old build (kept aside by the old server)
/// is exec'd with the same handover, so no shell is lost to a bad build.
pub fn run_server_resume(
    mut config: Config,
    name: &str,
    file: &std::path::Path,
    fallback: Option<&std::path::Path>,
) -> Result<()> {
    remember_exe();
    crate::journal::start(name);
    let fail = |e: anyhow::Error, h: Option<&super::upgrade::Handover>| -> anyhow::Error {
        eprintln!("ranma: taking over from the old build failed: {e:#}");
        crate::journal::error(format!(
            "upgrade: taking over from the old build failed: {e:#}"
        ));
        if let Some(prev) = fallback {
            // Keep every descriptor for the old build, as the old server did.
            if let Some(h) = h {
                keep_across_exec(h);
            }
            eprintln!("ranma: going back to the old build ({})", prev.display());
            use std::os::unix::process::CommandExt;
            let err = std::process::Command::new(prev)
                .args(["server", "--name", name, "--resume"])
                .arg(file)
                .exec();
            eprintln!("ranma: could not go back: {err}");
        }
        e
    };
    let h = match super::upgrade::check(file) {
        Ok(h) => h,
        Err(e) => return Err(fail(e, None)),
    };
    // The one the old build was using, not the `profile` setting: that names
    // what a start begins in, and a switch since (to none too) holds.
    if let Some(p) = &h.state.profile {
        config = config.in_profile(crate::config::config_dir().as_deref(), p);
    }
    let (tx, rx) = mpsc::channel();
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let mut term = terminal(Sink::Buffer(buffer.clone()), h.cols, h.rows)?;
    let alt: Vec<std::os::fd::RawFd> = h
        .state
        .panes
        .iter()
        .filter(|p| p.was_full_screen())
        .map(|p| p.fd)
        .collect();
    // Kept aside in case: the descriptors must stay open for a fallback.
    let listener_fd = h.listener_fd;
    let clients_h: Vec<_> = h
        .client
        .iter()
        .chain(&h.others)
        .map(|c| (c.fd, c.hello.clone(), c.mark.clone()))
        .collect();
    let (cols, rows) = (h.cols, h.rows);
    // SAFETY: the descriptors in the handover are the ones the old server
    // kept open across its exec for exactly this.
    let mut app = match unsafe { App::take_over(config, tx.clone(), h.state, cols, rows) } {
        Ok(app) => app,
        Err(e) => {
            // The handover was consumed; read it again for the fallback's sake.
            let again = super::upgrade::read(file).ok();
            return Err(fail(e, again.as_ref()));
        }
    };
    let path = crate::ipc::server_socket(name);
    // SAFETY: as above.
    let _ipc = match unsafe { crate::ipc::adopt_listener(tx.clone(), listener_fd, path) } {
        Ok(l) => Some(l),
        Err(e) => {
            app.status = Some(format!("ranma notify unavailable: {e:#}"));
            None
        }
    };
    // The one that drove first: the event loop sets the screen up for it.
    let mut clients = Vec::new();
    for (fd, hello, mark) in clients_h {
        use std::os::fd::FromRawFd;
        let _ = crate::pty::set_cloexec(fd, true);
        // SAFETY: as above.
        let stream = unsafe { UnixStream::from_raw_fd(fd) };
        if let Some((id, writer)) = crate::ipc::resume_client(stream, &tx) {
            let mut c = Client::new(id, writer, hello);
            // The ranmas around it know it by this one.
            if let Some(m) = mark {
                c.mark = m;
            }
            clients.push(c);
        }
    }
    // The screen's size is the frame the handover was taken at. The hello of the
    // one driving says the size it attached with, which an older build never
    // kept current: drawn at that, a resize since left every border doubled.
    if let Some(c) = clients.first_mut() {
        c.hello.cols = cols;
        c.hello.rows = rows;
    }
    // What a full-screen program had drawn was not handed over: it draws again.
    for fd in alt {
        crate::pty::redraw(fd);
    }
    let _ = std::fs::remove_file(file);
    if let Some(prev) = fallback {
        let _ = std::fs::remove_file(prev);
    }
    // The journal keeps the whole commit; the toast, what a person reads.
    crate::journal::info(format!(
        "upgraded in place to {}, commit {}",
        crate::update::this_build(),
        crate::update::BUILD_SHA
    ));
    app.toast(
        format!("ranma upgraded to {}", crate::update::this_build()),
        crate::toast::Level::Normal,
        None,
    );
    app.after_event();
    start_background(&app, &tx);
    watch_termination(&tx);
    app.watcher = watch_config(tx, &app.config.packages);
    app.server_name = Some(name.to_string());
    // Taking a new build keeps the snapshots going and asks nothing.
    app.start_snapshots(name, false);
    // `leader U` exec'd this server halfway through: its toast goes on.
    app.resume_update();
    let result = event_loop(&mut app, &rx, &mut term, Some(name), Some(&buffer), clients);
    // Ended by an error, the loop left its panes as they were: write what
    // they hold. (Ended well, it wrote the snapshot before closing them.)
    if result.is_err() {
        app.write_snapshot();
    }
    result
}

/// Clear close-on-exec on everything a new build takes over: the PTY masters,
/// the listening socket, every client's connection.
fn keep_across_exec(h: &super::upgrade::Handover) {
    for p in &h.state.panes {
        let _ = crate::pty::set_cloexec(p.fd, false);
    }
    let _ = crate::pty::set_cloexec(h.listener_fd, false);
    for c in h.client.iter().chain(&h.others) {
        let _ = crate::pty::set_cloexec(c.fd, false);
    }
}

/// Take the new build in place (DESIGN.md, "Upgrading a server in place").
/// Returns only if it did not happen, with why; the server then goes on as
/// before, only full-screen programs asked to draw again.
fn upgrade(
    app: &mut App,
    clients: &[Client],
    name: &str,
    cols: u16,
    rows: u16,
    reply: &Sender<std::result::Result<String, String>>,
    written: &Receiver<()>,
) -> std::result::Result<(), String> {
    use std::os::fd::AsRawFd;
    let exe = SERVER_EXE
        .get()
        .cloned()
        .ok_or("the binary this server started from is unknown")?;
    if !exe.is_file() {
        return Err(format!("{} is not there any more", exe.display()));
    }
    let dir = crate::ipc::server_dir();
    let file = dir.join(format!("handover-{name}.json"));
    let prev = dir.join(format!("previous-{name}"));
    let listener_fd = crate::ipc::listener_fd().ok_or("this server has no socket")?;

    super::upgrade::hold_output();
    let state = app.hand_over();
    let alt: Vec<_> = state
        .panes
        .iter()
        .filter(|p| p.was_full_screen())
        .map(|p| p.fd)
        .collect();
    let give_up = |why: String| {
        super::upgrade::release_output();
        for fd in &alt {
            crate::pty::redraw(*fd);
        }
        let _ = std::fs::remove_file(&file);
        why
    };
    let h = super::upgrade::Handover {
        version: super::upgrade::VERSION,
        name: name.to_string(),
        listener_fd,
        client: clients.first().map(|c| super::upgrade::ClientHandover {
            fd: c.writer.as_raw_fd(),
            hello: c.hello.clone(),
            mark: Some(c.mark.clone()),
        }),
        others: clients
            .iter()
            .skip(1)
            .map(|c| super::upgrade::ClientHandover {
                fd: c.writer.as_raw_fd(),
                hello: c.hello.clone(),
                mark: Some(c.mark.clone()),
            })
            .collect(),
        cols,
        rows,
        state,
    };
    super::upgrade::write(&file, &h).map_err(|e| give_up(format!("{e:#}")))?;
    // The new build reads it first, in a process of its own: if it cannot,
    // nothing is exec'd and nothing is lost.
    let check = std::process::Command::new(&exe)
        .arg("--check-handover")
        .arg(&file)
        .output()
        .map_err(|e| give_up(format!("running the new build: {e}")))?;
    if !check.status.success() {
        let why = String::from_utf8_lossy(&check.stderr).trim().to_string();
        return Err(give_up(format!(
            "the new build refused the handover: {why}"
        )));
    }
    // The old build, kept to go back to if the new one fails anyway.
    std::fs::copy(crate::os::running_binary(), &prev)
        .map_err(|e| give_up(format!("keeping the old build: {e}")))?;
    let _ = reply.send(Ok(format!(
        "server {name} is taking the new build
"
    )));
    let _ = written.recv_timeout(Duration::from_secs(2));
    keep_across_exec(&h);
    use std::os::unix::process::CommandExt;
    let err = std::process::Command::new(&exe)
        .args(["server", "--name", name, "--resume"])
        .arg(&file)
        .arg("--fallback")
        .arg(&prev)
        .exec();
    // Still here: the exec failed. Everything goes back to how it was.
    for p in &h.state.panes {
        let _ = crate::pty::set_cloexec(p.fd, true);
    }
    let _ = crate::pty::set_cloexec(listener_fd, true);
    for c in h.client.iter().chain(&h.others) {
        let _ = crate::pty::set_cloexec(c.fd, true);
    }
    let _ = std::fs::remove_file(&prev);
    Err(give_up(format!("exec {}: {err}", exe.display())))
}

fn listen(
    app: &mut App,
    tx: &Sender<AppEvent>,
    path: Option<std::path::PathBuf>,
) -> Option<crate::ipc::Listening> {
    let res = match path {
        Some(p) => crate::ipc::listen_at(tx.clone(), p),
        None => crate::ipc::listen(tx.clone()),
    };
    match res {
        Ok(l) => Some(l),
        // Not fatal standalone: only `ranma notify` and friends are lost.
        Err(e) => {
            app.status = Some(format!("ranma notify unavailable: {e:#}"));
            eprintln!("ranma: {e:#}");
            None
        }
    }
}

/// A server told to end (a shutdown's SIGTERM, a session's SIGHUP, `kill`)
/// quits through the event loop, which writes its snapshot on the way out.
/// Left to the default, the signal killed it where it stood. Not standalone:
/// that one ends with its terminal, and keeps no snapshot.
fn watch_termination(tx: &Sender<AppEvent>) {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let mut signals = match signal_hook::iterator::Signals::new([SIGTERM, SIGHUP, SIGINT]) {
        Ok(s) => s,
        Err(e) => {
            crate::journal::error(format!("cannot watch for SIGTERM: {e}"));
            return;
        }
    };
    let tx = tx.clone();
    let _ = std::thread::Builder::new()
        .name("terminate".into())
        .spawn(move || {
            for sig in signals.forever() {
                if tx.send(AppEvent::Terminate(sig)).is_err() {
                    return;
                }
            }
        });
}

fn start_background(app: &App, tx: &Sender<AppEvent>) {
    let off = app.config.settings.updates == crate::config::UpdateMode::Off;
    if crate::update::checks(off, crate::update::PACKAGED) {
        let hours = app.config.settings.update_check_hours;
        crate::update::spawn_checker(tx.clone(), Duration::from_secs_f64(hours * 3600.0));
    }
}

fn event_loop(
    app: &mut App,
    rx: &Receiver<AppEvent>,
    term: &mut Term,
    server: Option<&str>,
    buffer: Option<&Arc<Mutex<Vec<u8>>>>,
    resumed: Vec<Client>,
) -> Result<()> {
    let mut clients = Clients {
        list: resumed,
        driving: None,
    };
    if let Some(hello) = clients.new_driver() {
        drive(app, term, buffer, &hello)?;
    }
    let mut last_active = now_secs();
    let mut last_draw = Instant::now() - FRAME;
    let mut last_cursor: Option<CursorState> = None;
    let mut mouse = false;

    loop {
        // Idle means blocked here: no timeout unless a frame is owed or a timer
        // (a bar module, a pending reload) is due. Zero frames, zero wakeups.
        let can_draw = server.is_none() || !clients.list.is_empty();
        let frame_due = (app.dirty && can_draw).then(|| last_draw + FRAME);
        let deadline = [frame_due, app.next_deadline()].into_iter().flatten().min();
        let first = match deadline {
            Some(d) => match rx.recv_timeout(d.saturating_duration_since(Instant::now())) {
                Ok(ev) => Some(ev),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(ev) => Some(ev),
                Err(_) => break,
            },
        };
        let events = first
            .into_iter()
            .chain(std::iter::from_fn(|| rx.try_recv().ok()));
        for ev in events.collect::<Vec<_>>() {
            match ev {
                AppEvent::Attach { id, writer, hello } => {
                    crate::wslinterop::attached(hello.wsl_interop.as_deref());
                    if hello.steal {
                        for mut old in clients.list.drain(..) {
                            old.send(&ToClient::Detached("taken over by another terminal".into()));
                            old.left("taken over by another terminal", 0);
                        }
                    }
                    let joining = !clients.list.is_empty();
                    let mut client = Client::new(id, writer, (*hello).clone());
                    // Its terminal has none of the images the panes show.
                    if hello.graphics && !app.graphics.is_empty() {
                        client.send(&ToClient::Output(app.graphics.replay().concat()));
                    }
                    clients.list.push(client);
                    last_active = now_secs();
                    if joining {
                        // A peek moves nothing: the screen keeps the size of the
                        // terminal that drives it, drawn whole again for everyone.
                        repaint(app, term, buffer, &clients)?;
                        let n = clients.list.len();
                        app.toast(
                            format!(
                                "{n} terminals show this server; it takes the size of the one last typed in"
                            ),
                            crate::toast::Level::Normal,
                            Some(Duration::from_secs(6)),
                        );
                    } else if let Some(hello) = clients.new_driver() {
                        drive(app, term, buffer, &hello)?;
                    }
                    if let Some(c) = clients.get(id) {
                        attached(app, &hello, &c.mark)?;
                    }
                    // Modes and cursor are re-sent to the new terminal below.
                    mouse = !app.wants_mouse();
                    last_cursor = None;
                    execute!(term.backend_mut(), EnableBracketedPaste, EnableFocusChange)?;
                }
                AppEvent::ClientInput(id, ev) => {
                    let Some(at) = clients.position(id) else {
                        continue;
                    };
                    last_active = now_secs();
                    match ev {
                        Event::Resize(w, h) => {
                            clients.list[at].hello.cols = w;
                            clients.list[at].hello.rows = h;
                            if at == 0 {
                                input(app, term, buffer, ev)?;
                            } else {
                                // Its terminal redrew what it had: send it the
                                // screen again, at the size it already had.
                                repaint(app, term, buffer, &clients)?;
                            }
                        }
                        // Only the terminal the screen follows is focused, as far
                        // as the programs in it can tell.
                        Event::FocusGained | Event::FocusLost if at != 0 => {}
                        _ => {
                            let pass = clients.arrive(at, &ev);
                            if let Some(hello) = clients.new_driver() {
                                drive(app, term, buffer, &hello)?;
                            }
                            if pass {
                                input(app, term, buffer, ev)?;
                            }
                        }
                    }
                    requests(app, &mut clients, Some(id), server);
                }
                AppEvent::ClientGone(id, error) => {
                    // Not on the list: it was sent away, and that was logged.
                    if let Some(c) = clients.remove(id) {
                        let why = match error {
                            Some(e) => format!("its connection failed: {e}"),
                            None => "it closed its connection".into(),
                        };
                        c.left(&why, clients.list.len());
                    }
                }
                AppEvent::Status(reply) => {
                    let _ = reply.send(proto::Status {
                        name: server.unwrap_or("standalone").to_string(),
                        attached: !clients.list.is_empty(),
                        clients: clients.list.len(),
                        panes: app.panes.len(),
                        sessions: app.session_list().into_iter().map(|s| s.1).collect(),
                        last_active,
                        build: crate::update::BUILD_SHA.to_string(),
                    });
                }
                AppEvent::Upgrade { reply, written } => {
                    let result = match server {
                        None => Err("a standalone ranma cannot take a new build in place".into()),
                        Some(name) => {
                            let size = term.get_frame().area();
                            upgrade(
                                app,
                                &clients.list,
                                name,
                                size.width,
                                size.height,
                                &reply,
                                &written,
                            )
                        }
                    };
                    if let Err(why) = result {
                        app.toast(format!("upgrade: {why}"), crate::toast::Level::Urgent, None);
                        let _ = reply.send(Err(why));
                    }
                }
                AppEvent::Input(ev) => input(app, term, buffer, ev)?,
                other => app.handle(other),
            }
        }
        app.run_timers(Instant::now());
        app.after_event();
        app.follow_inner_colors();
        app.follow_inner_bar();
        app.report_outward();
        app.toasts_outward();
        match server {
            // Drawn whole again, with the modes set meanwhile, for the one
            // that was held.
            Some(name) => {
                if marks(app, &mut clients, name) {
                    repaint(app, term, buffer, &clients)?;
                    mouse = !app.wants_mouse();
                    last_cursor = None;
                }
            }
            None => app.terminals_outward(),
        }
        if !app.host_out.is_empty() {
            let out = term.backend_mut();
            for bytes in app.host_out.drain(..) {
                out.write_all(&bytes)?;
            }
            out.flush()?;
        }
        // Images go only to terminals that can show them: to one that
        // cannot, they would be bytes on screen.
        if server.is_some() {
            app.host_graphics = clients.list.iter().any(|c| c.hello.graphics);
        }
        if !app.graphics_out.is_empty() {
            let bytes = app.graphics_out.concat();
            app.graphics_out.clear();
            if server.is_some() {
                let out = ToClient::Output(bytes);
                for c in clients
                    .list
                    .iter_mut()
                    .filter(|c| c.hello.graphics && !c.held)
                {
                    c.send(&out);
                }
            } else if app.host_graphics {
                let out = term.backend_mut();
                out.write_all(&bytes)?;
                out.flush()?;
            }
        }
        if app.quit {
            break;
        }
        // Asked for by something other than a terminal (`ranma action`, a Lua
        // hook): it is the terminal the screen follows that goes.
        let front = clients.list.first().map(|c| c.id);
        requests(app, &mut clients, front, server);
        // The one driving left: the screen moves to the next most recent.
        if let Some(hello) = clients.new_driver() {
            drive(app, term, buffer, &hello)?;
        }
        if app.wants_mouse() != mouse {
            mouse = app.wants_mouse();
            if mouse {
                execute!(term.backend_mut(), EnableMouseCapture)?;
            } else {
                execute!(term.backend_mut(), DisableMouseCapture)?;
            }
        }
        let can_draw = server.is_none() || !clients.list.is_empty();
        if app.dirty && can_draw && last_draw.elapsed() >= FRAME {
            app.begin_frame();
            let mut cursor = None;
            term.draw(|f| cursor = render::draw(f, app))?;
            app.screen_drawn_now();
            if cursor != last_cursor {
                if let Some(c) = cursor {
                    execute!(term.backend_mut(), cursor_style(c))?;
                }
                last_cursor = cursor;
            }
            last_draw = Instant::now();
        }
        // A server sends what the round wrote, the same bytes to every client;
        // with none it goes nowhere.
        if let Some(buf) = buffer {
            let bytes = std::mem::take(&mut *buf.lock().expect("buffer lock"));
            if !bytes.is_empty() {
                clients.send_frame(bytes);
            }
            clients.drop_failed();
        }
    }
    for mut c in clients.list.drain(..) {
        c.send(&ToClient::Exited("ranma exited".into()));
    }
    // The last snapshot, while the panes are still there to ask: written
    // after `close_all`, every pane in it had lost its directory and its
    // command, and a quit server came back as bare shells in home.
    app.write_snapshot();
    app.forget_snapshot_if_asked();
    close_all(app);
    Ok(())
}

/// Stop every loop, then tell the terminals inside a ranma which terminals
/// are shown here (see `loops`). A terminal this server shows in one of its
/// own panes is **held**, drawn on no more, while the one being typed in is
/// asked which end goes. When that one is itself in the loop there is no
/// screen to ask on, and it is sent away.
///
/// In that order: a server that has just cut a loop passes on nothing of it,
/// or the one at its other side would cut its end as well.
///
/// Returns whether a held terminal is let go on: it missed what was drawn.
fn marks(app: &mut App, clients: &mut Clients, server: &str) -> bool {
    let looping: Vec<(u64, PaneId)> = clients
        .list
        .iter()
        .filter_map(|c| Some((c.id, app.pane_showing(&c.mark)?)))
        .collect();
    let in_loop = |id: u64| looping.iter().any(|(l, _)| *l == id);
    let can_ask = clients.list.first().is_some_and(|c| !in_loop(c.id));
    let mut released = false;
    for c in &mut clients.list {
        let hold = in_loop(c.id);
        released |= c.held && !hold;
        if hold != c.held {
            crate::journal::info(format!(
                "a loop: terminal {} is {}",
                crate::nestbar::short_mark(&c.mark),
                if hold {
                    "shown inside this server, and held"
                } else {
                    "out of it, and drawn on again"
                }
            ));
        }
        c.held = hold;
        let passed_over = app.pane_passed_over(&c.mark);
        if passed_over != c.passed_over
            && let Some(pane) = passed_over
        {
            crate::journal::warn(format!(
                "a loop not acted on: pane {pane} carries terminal {}, but its title names no ranma",
                crate::nestbar::short_mark(&c.mark)
            ));
        }
        c.passed_over = passed_over;
    }
    let mut left = None;
    for (id, pane) in looping {
        if can_ask && !app.loop_cut(pane) {
            left = left.or(Some(pane));
            continue;
        }
        let why = app.loop_stopped(server, pane);
        if let Some(mut c) = clients.remove(id) {
            c.send(&ToClient::Detached(why));
            c.left("sent away, it was in a loop", clients.list.len());
        }
    }
    // An answer is for the loop it was asked about, never a later one.
    app.loop_cut = None;
    match left {
        Some(pane) => app.ask_loop(pane),
        None => app.drop_loop_question(),
    }
    let telling = |c: &&mut Client| c.hello.outer.is_some() && !c.held;
    for c in clients.list.iter_mut().filter(telling) {
        let list = app.terminals_for(Some(&c.mark));
        if c.marks_sent != list {
            c.send(&ToClient::Output(crate::nestbar::terminals_osc(&list)));
            crate::journal::info(format!(
                "told terminal {} which terminals are shown here: {}",
                crate::nestbar::short_mark(&c.mark),
                crate::nestbar::short_marks(&list)
            ));
            c.marks_sent = list;
        }
    }
    released
}

/// What the input of client `id` asked for (`detach`, `attach NAME`), done to
/// that client only, not to every terminal showing the server.
fn requests(app: &mut App, clients: &mut Clients, id: Option<u64>, server: Option<&str>) {
    if std::mem::take(&mut app.detach_requested) {
        match id.and_then(|id| clients.remove(id)) {
            Some(mut c) => {
                c.send(&ToClient::Detached("detached".into()));
                c.left("detached", clients.list.len());
            }
            None => {
                app.status = Some("nothing to detach from (ranma --standalone)".into());
            }
        }
    }
    if let Some(to) = app.switch_requested.take() {
        let c = id.and_then(|id| clients.get(id));
        let inside = c.and_then(|c| c.hello.inside.clone());
        match refuse_switch(&to, c, server, inside.as_deref()) {
            Some(why) => app.status = Some(why),
            None => {
                if let Some(mut c) = id.and_then(|id| clients.remove(id)) {
                    let why = format!("switched to server {to}");
                    c.send(&ToClient::Switch(to));
                    c.left(&why, clients.list.len());
                }
            }
        }
    }
}

/// The screen follows this client now: its size, colours and title.
fn drive(
    app: &mut App,
    term: &mut Term,
    buffer: Option<&Arc<Mutex<Vec<u8>>>>,
    hello: &proto::Hello,
) -> Result<()> {
    restart(term, buffer, hello.cols, hello.rows)?;
    app.host_colors = hello.colors.clone();
    if let Some((w, h)) = hello.cell_px {
        let before = crate::graphics::known_cell_px();
        crate::graphics::set_cell_px(w, h);
        // A terminal with another cell size: every pane's size in pixels
        // changed, though its rows and columns may not have.
        if before != Some((w, h)) {
            app.resend_pane_sizes();
        }
    }
    app.client_inside = hello.inside.clone();
    app.set_outer(hello.outer);
    app.set_outer_colors(hello.outer_colors.clone());
    app.handle(AppEvent::Input(Event::Resize(hello.cols, hello.rows)));
    app.driven_by(hello.mobile, hello.remote);
    // The title is this terminal's now: say who we are again (and where, if it
    // came over SSH), even with nothing else changed.
    app.host_title.clear();
    app.announce();
    app.dirty = true;
    Ok(())
}

/// Draw everything again, at the size the screen already has: every client
/// is sent the whole screen.
fn repaint(
    app: &mut App,
    term: &mut Term,
    buffer: Option<&Arc<Mutex<Vec<u8>>>>,
    clients: &Clients,
) -> Result<()> {
    if let Some((cols, rows)) = clients.size() {
        restart(term, buffer, cols, rows)?;
    }
    app.host_title.clear();
    app.announce();
    app.dirty = true;
    Ok(())
}

/// Hang up every pane's program and wait (briefly) until they have gone, so
/// quitting ranma takes their shells, and those shells' jobs, with it.
fn close_all(app: &mut App) {
    let handles: Vec<_> = app.panes.drain().filter_map(|(_, p)| p.close()).collect();
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        for h in handles {
            let _ = h.join();
        }
        let _ = done_tx.send(());
    });
    // A program that ignores its hangup does not get to keep ranma alive.
    let _ = done_rx.recv_timeout(Duration::from_secs(3));
}

/// Why this terminal cannot move to server `to`, or `None` when it can.
fn refuse_switch(
    to: &str,
    client: Option<&Client>,
    server: Option<&str>,
    inside: Option<&str>,
) -> Option<String> {
    let Some(me) = server else {
        return Some("ranma --standalone has no other servers to move to".into());
    };
    let Some(c) = client else {
        return Some("no terminal is attached to move".into());
    };
    let sock = crate::ipc::server_socket(to);
    if to == me {
        return Some(format!("this terminal is on server {to} already"));
    }
    if c.build != crate::update::BUILD_SHA {
        return Some(format!(
            "this terminal runs an older ranma that cannot switch: detach (leader d) \
             and run `ranma attach {to}`"
        ));
    }
    if inside == sock.to_str() {
        return Some(format!("this terminal runs inside server {to}"));
    }
    if UnixStream::connect(&sock).is_err() {
        return Some(format!("no ranma server named {to} (ranma ls lists them)"));
    }
    None
}

/// A client attached (the screen already set up, for it or for the one
/// driving): its early keys, and the first pane of a new server.
fn attached(app: &mut App, hello: &proto::Hello, mark: &str) -> Result<()> {
    crate::journal::info(format!(
        "a terminal attached: {}x{}{}{}{} (mark {})",
        hello.cols,
        hello.rows,
        if hello.remote { ", over ssh" } else { "" },
        if hello.outer.is_some() {
            ", inside a ranma"
        } else {
            ""
        },
        if hello.graphics { ", shows images" } else { "" },
        crate::nestbar::short_mark(mark),
    ));
    // The first client of a new server: its first pane opens now, at the size
    // the client's terminal gives it.
    if app.panes.is_empty() {
        app.open_pane(None).context("starting the first pane")?;
    }
    if !hello.typed_early.is_empty()
        && let Some(p) = app.focused_pane()
    {
        p.write(hello.typed_early.clone());
    }
    if hello.build != crate::update::BUILD_SHA {
        app.toast(
            "this ranma server runs a different build than the ranma you started; \
             quit it (leader Delete) and start again to switch",
            crate::toast::Level::Normal,
            Some(Duration::from_secs(15)),
        );
    }
    app.dirty = true;
    app.after_event();
    Ok(())
}

fn input(
    app: &mut App,
    term: &mut Term,
    buffer: Option<&Arc<Mutex<Vec<u8>>>>,
    ev: Event,
) -> Result<()> {
    if let Event::Resize(w, h) = ev {
        restart(term, buffer, w, h)?;
    }
    app.handle(AppEvent::Input(ev));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(build: &str) -> Client {
        let (writer, _) = UnixStream::pair().unwrap();
        Client::new(
            1,
            writer,
            proto::Hello {
                build: build.into(),
                cols: 80,
                rows: 24,
                colors: Default::default(),
                typed_early: Vec::new(),
                inside: None,
                remote: false,
                outer: None,
                outer_colors: None,
                steal: false,
                mobile: false,
                graphics: false,
                cell_px: None,
                wsl_interop: None,
            },
        )
    }

    fn sized(id: u64, cols: u16) -> Client {
        let mut c = client(crate::update::BUILD_SHA);
        c.id = id;
        c.hello.cols = cols;
        c
    }

    #[test]
    fn the_screen_follows_the_terminal_last_typed_in() {
        let mut cs = Clients::default();
        cs.list.push(sized(1, 200));
        assert_eq!(
            cs.new_driver().map(|h| h.cols),
            Some(200),
            "the first one drives"
        );
        assert_eq!(cs.new_driver(), None, "and is set up once");
        // A second terminal joins: a peek changes nothing.
        cs.list.push(sized(2, 90));
        assert_eq!(cs.new_driver(), None);
        assert_eq!(cs.size(), Some((200, 24)));
        // It types: the screen is its size now.
        cs.touch(cs.position(2).unwrap());
        assert_eq!(cs.new_driver().map(|h| h.cols), Some(90));
        // It leaves: back to the one before.
        cs.remove(2);
        assert_eq!(cs.new_driver().map(|h| h.cols), Some(200));
        cs.remove(1);
        assert_eq!(cs.new_driver(), None, "nobody left to drive");
        assert_eq!(cs.size(), None);
    }

    #[test]
    fn only_someone_at_the_terminal_takes_the_screen() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let key = Event::Key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        assert!(is_presence(&key));
        assert!(is_presence(&Event::Paste("x".into())));
        // Answered by the terminal itself on every attach, or by the window
        // manager around it: not a person.
        assert!(!is_presence(&Event::FocusGained));
        assert!(!is_presence(&Event::Resize(80, 24)));
        let moved = Event::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Moved,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        });
        assert!(!is_presence(&moved), "a pointer passing over");
    }

    #[test]
    fn the_click_that_takes_the_screen_does_nothing_else() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent};
        let mouse = |kind| {
            Event::Mouse(MouseEvent {
                kind,
                column: 10,
                row: 5,
                modifiers: KeyModifiers::NONE,
            })
        };
        let down = mouse(MouseEventKind::Down(MouseButton::Left));
        let drag = mouse(MouseEventKind::Drag(MouseButton::Left));
        let up = mouse(MouseEventKind::Up(MouseButton::Left));
        let mut cs = Clients::default();
        cs.list.push(sized(1, 200));
        cs.list.push(sized(2, 52));
        cs.new_driver();
        // The driver's clicks go through.
        assert!(cs.arrive(0, &down));
        assert!(cs.arrive(0, &up));
        // The phone taps: it drives now, and the tap, read off the desk's
        // screen, lands nowhere, drag and release included.
        assert!(!cs.arrive(1, &down));
        assert_eq!(cs.new_driver().map(|h| h.cols), Some(52));
        assert!(!cs.arrive(0, &drag));
        assert!(!cs.arrive(0, &up));
        // The next tap is an ordinary one.
        assert!(cs.arrive(0, &down));
        assert!(cs.arrive(0, &up));
        // A key that takes the screen back is typed: it has no position.
        let key = Event::Key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        assert!(cs.arrive(1, &key));
        assert_eq!(cs.new_driver().map(|h| h.cols), Some(200));
        // A wheel from the one not driving takes it, and scrolls nothing.
        assert!(!cs.arrive(1, &mouse(MouseEventKind::ScrollUp)));
        assert!(
            cs.arrive(0, &mouse(MouseEventKind::ScrollUp)),
            "no release to wait for"
        );
    }

    #[test]
    fn a_pointer_passing_over_does_not_take_the_screen() {
        use crossterm::event::{KeyModifiers, MouseButton, MouseEvent};
        let mouse = |kind| {
            Event::Mouse(MouseEvent {
                kind,
                column: 140,
                row: 38,
                modifiers: KeyModifiers::NONE,
            })
        };
        let mut cs = Clients::default();
        cs.list.push(sized(1, 120));
        cs.list.push(sized(2, 150));
        cs.new_driver();
        // The desk's pointer moves or drags with nobody pressing there: the
        // screen stays, and positions read off the desk's size reach nothing.
        for kind in [
            MouseEventKind::Moved,
            MouseEventKind::Drag(MouseButton::Left),
        ] {
            assert!(!cs.arrive(1, &mouse(kind)), "{kind:?} went through");
            assert_eq!(cs.new_driver(), None, "{kind:?} took the screen");
        }
        // A release takes nothing either, but goes through: it may end a drag
        // begun there while that terminal still drove.
        assert!(cs.arrive(1, &mouse(MouseEventKind::Up(MouseButton::Left))));
        assert_eq!(cs.new_driver(), None);
        // The driver's own motion still hovers.
        assert!(cs.arrive(0, &mouse(MouseEventKind::Moved)));
        // A press is someone there.
        assert!(!cs.arrive(1, &mouse(MouseEventKind::Down(MouseButton::Left))));
        assert_eq!(cs.new_driver().map(|h| h.cols), Some(150));
    }

    /// The next message a client was sent, if one waits.
    fn sent(end: &mut UnixStream) -> Option<ToClient> {
        // macOS refuses the option on a socket whose other end is closed, and
        // there it is not needed: a read then ends without waiting.
        let _ = end.set_read_timeout(Some(Duration::from_millis(50)));
        proto::read_to_client(end).ok().flatten()
    }

    /// A server with a ranma in its one pane, and a desk, a terminal that
    /// ranma can show, and a phone attached, in that order.
    struct Looped {
        app: App,
        events: Receiver<AppEvent>,
        pane: PaneId,
        cs: Clients,
        desk: UnixStream,
        far: UnixStream,
        phone: UnixStream,
    }

    fn looped() -> Looped {
        use super::super::testing;
        let (mut app, events) = testing::app(None);
        let pane = testing::open(
            &mut app,
            &format!(
                "printf '\\033]2;{}@work · zsh\\007'; exec cat",
                crate::pane::NESTED_MARKER
            ),
        );
        testing::pump(&mut app, &events, |a| a.panes[&pane].hosts_ranma());
        let mut cs = Clients::default();
        let mut attach = |id: u64, outer: Option<u32>| {
            let (writer, end) = UnixStream::pair().unwrap();
            let mut c = Client::new(id, writer, client("b").hello);
            c.hello.outer = outer;
            c.mark = format!("mark{id}");
            cs.list.push(c);
            end
        };
        let (desk, far, phone) = (attach(1, None), attach(2, Some(5)), attach(3, Some(5)));
        Looped {
            app,
            events,
            pane,
            cs,
            desk,
            far,
            phone,
        }
    }

    fn says(m: &[&str]) -> Option<ToClient> {
        let m: Vec<String> = m.iter().map(|m| m.to_string()).collect();
        Some(ToClient::Output(crate::nestbar::terminals_osc(&m)))
    }

    fn ids(cs: &Clients) -> Vec<u64> {
        cs.list.iter().map(|c| c.id).collect()
    }

    fn asked(a: &App) -> bool {
        matches!(
            a.picker.as_ref().map(|p| &p.kind),
            Some(crate::picker::Kind::ConfirmLoop(_))
        )
    }

    #[test]
    fn a_loop_is_held_while_asked_and_r_disconnects_the_far_side() {
        let mut l = looped();
        // Each inside a ranma is told its own mark, once; the desk nothing.
        assert!(!marks(&mut l.app, &mut l.cs, "1"));
        assert!(!marks(&mut l.app, &mut l.cs, "1"));
        assert_eq!(sent(&mut l.desk), None);
        assert_eq!(sent(&mut l.far), says(&["mark2"]));
        assert_eq!(sent(&mut l.far), None, "said once");
        assert_eq!(sent(&mut l.phone), says(&["mark3"]));

        // The pane's ranma shows the second: held, and the desk is asked.
        l.app.terminals_came(l.pane, r#"["there","mark2"]"#);
        marks(&mut l.app, &mut l.cs, "1");
        assert!(asked(&l.app));
        assert_eq!(ids(&l.cs), [1, 2, 3], "nothing decided yet");
        assert!(l.cs.list[1].held && !l.cs.list[0].held && !l.cs.list[2].held);
        assert_eq!(sent(&mut l.far), None);
        assert_eq!(sent(&mut l.phone), says(&["mark3", "mark2", "there"]));

        l.app.picker = None;
        l.app.loop_answered(l.pane, false);
        assert!(!marks(&mut l.app, &mut l.cs, "1"));
        assert!(matches!(sent(&mut l.far), Some(ToClient::Detached(w)) if w.contains("loop")));
        assert_eq!(ids(&l.cs), [1, 3], "only that one");
        assert!(l.app.panes.contains_key(&l.pane), "the pane stays");
        assert!(!asked(&l.app));
        assert!(!l.app.loop_cut(l.pane), "the answer was for that loop only");
    }

    #[test]
    fn closing_the_pane_here_lets_the_held_terminal_go_on() {
        let mut l = looped();
        super::super::testing::open(&mut l.app, "exec cat");
        l.app.terminals_came(l.pane, r#"["mark2"]"#);
        marks(&mut l.app, &mut l.cs, "1");
        l.app.picker = None;
        l.app.loop_answered(l.pane, true);
        assert!(!l.app.panes.contains_key(&l.pane));
        assert!(marks(&mut l.app, &mut l.cs, "1"), "to be drawn whole");
        assert_eq!(ids(&l.cs), [1, 2, 3], "nobody was sent away");
        assert!(l.cs.list.iter().all(|c| !c.held));
        drop(l.events);
    }

    #[test]
    fn typed_in_from_inside_the_loop_there_is_nobody_to_ask() {
        let mut l = looped();
        l.cs.touch(1);
        l.app.terminals_came(l.pane, r#"["mark2"]"#);
        marks(&mut l.app, &mut l.cs, "1");
        assert!(!asked(&l.app));
        assert_eq!(ids(&l.cs), [1, 3]);
    }

    #[test]
    fn placeholders_go_only_to_a_terminal_that_shows_images() {
        let mut l = looped();
        l.cs.list[0].hello.graphics = true;
        let frame = "x\u{10EEEE}\u{305}\u{30D}y".as_bytes().to_vec();
        l.cs.send_frame(frame.clone());
        assert_eq!(sent(&mut l.desk), Some(ToClient::Output(frame)));
        assert_eq!(sent(&mut l.far), Some(ToClient::Output(b"x y".to_vec())));
        l.cs.send_frame(b"text".to_vec());
        assert_eq!(sent(&mut l.phone), Some(ToClient::Output(b"x y".to_vec())));
        assert_eq!(sent(&mut l.phone), Some(ToClient::Output(b"text".to_vec())));
        drop((l.app, l.events));
    }

    #[test]
    fn a_terminal_a_write_failed_on_is_dropped_and_nothing_more_is_written() {
        let mut l = looped();
        // Its own end, shut for writing: that fails the write everywhere. A
        // dropped far end may live on in a child another test is forking
        // (c586), and macOS still takes a write to one only shut down.
        let writer = &l.cs.list[1].writer;
        writer.shutdown(std::net::Shutdown::Write).unwrap();
        // Any write counts, not only the frame's: these ignored it once.
        l.cs.list[1].send(&ToClient::Output(b"x".to_vec()));
        let why = l.cs.list[1].failed.clone().unwrap();
        assert!(why.contains("writing to it failed"), "{why}");
        l.cs.list[0].send(&ToClient::Output(b"x".to_vec()));
        l.cs.drop_failed();
        assert_eq!(ids(&l.cs), [1, 3]);
        assert_eq!(sent(&mut l.desk), Some(ToClient::Output(b"x".to_vec())));
        drop((l.app, l.events, l.phone));
    }

    #[test]
    fn a_terminal_that_stops_reading_is_said_to_have() {
        let (writer, _unread) = UnixStream::pair().unwrap();
        let mut c = Client::new(1, writer, client("b").hello);
        c.writer
            .set_write_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        c.send(&ToClient::Output(vec![b'x'; 4 << 20]));
        assert_eq!(
            c.failed.as_deref(),
            Some("dropped, it took no output for 1 s")
        );
    }

    #[test]
    fn a_switch_is_refused_with_the_reason() {
        let here = client(crate::update::BUILD_SHA);
        let why = |to, c: Option<&Client>, server, inside| {
            refuse_switch(to, c, server, inside).unwrap_or_default()
        };
        assert!(why("2", Some(&here), None, None).contains("standalone"));
        assert!(why("2", None, Some("1"), None).contains("no terminal"));
        assert!(why("1", Some(&here), Some("1"), None).contains("already"));
        assert!(why("2", Some(&client("older")), Some("1"), None).contains("ranma attach 2"));
        let inside = crate::ipc::server_socket("2");
        assert!(why("2", Some(&here), Some("1"), inside.to_str()).contains("inside"));
        // Nobody listens on a name no server has.
        assert!(
            why("no-such-server-here", Some(&here), Some("1"), None).contains("no ranma server")
        );
    }
}
