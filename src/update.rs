//! Knowing when the source has moved on, and installing it.
//!
//! ranma updates from a clone of its own, kept in the data directory
//! (`~/.local/share/ranma/repo`) and cloned there the first time it is needed,
//! whatever checkout the binary happened to be built in: a path remembered at
//! build time broke as soon as that checkout moved, or the binary was built on
//! one machine and copied to another. `RANMA_SOURCE_DIR` points it at another
//! checkout instead, to try an update from a branch not pushed yet. The binary
//! remembers the commit it was built from (build.rs), so it can ask git how far
//! behind it is: commits upstream it has not pulled, and commits pulled into the
//! clone that were never installed. It asks at most once
//! per interval — the time of the last check is a file shared by every ranma, so
//! ten terminals do not fetch ten times — on a thread of its own, and a fetch
//! that cannot reach the remote (no network, no key) is a check that did not
//! happen, never a hang or a prompt.
//!
//! Installing is the clone's own pull ([`pull_step`]) and `./install.sh`, with
//! the install script's safety net: a new binary that rejects the config is
//! replaced by the old one again. A running ranma keeps its binary until it
//! exits.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};

use crate::pane::AppEvent;

/// The commit this binary was built from (`-dirty` if the tree had changes).
pub const BUILD_SHA: &str = env!("RANMA_GIT_SHA");

/// A build as a person is told it: the version, `+N` when it is N commits
/// past that release, and the short commit, as `0.7.0+5 (4e621ae)`. Without
/// a version (a job started by an older build recorded none) it is the short
/// commit alone; without a commit, the version alone.
pub fn build_label(version: &str, since: Option<u32>, sha: &str) -> String {
    let short = match sha.split_once('-') {
        Some((hash, rest)) => format!("{}-{rest}", &hash[..hash.len().min(7)]),
        None => sha[..sha.len().min(7)].to_string(),
    };
    if version.is_empty() {
        return short;
    }
    let version = match since {
        Some(n) if n > 0 => format!("{version}+{n}"),
        _ => version.to_string(),
    };
    if short.is_empty() {
        version
    } else {
        format!("{version} ({short})")
    }
}

/// This binary's `build_label`.
pub fn this_build() -> String {
    build_label(
        env!("CARGO_PKG_VERSION"),
        env!("RANMA_COMMITS_SINCE").parse().ok(),
        BUILD_SHA,
    )
}
/// Who built this binary, when a package did: the release workflow, the AUR
/// packages and the Nix flake set `RANMA_PACKAGED` at build time, and
/// `build.rs` sets it for a crate built from crates.io. Such a binary is
/// updated by whatever installed it: it never checks its source, and `ranma
/// update` and `leader U` say where to update instead of installing a second
/// ranma into `~/.cargo/bin` beside it.
pub const PACKAGED: Option<&str> = match option_env!("RANMA_PACKAGED") {
    Some(p) if p.is_empty() => None,
    p => p,
};

/// What a packaged ranma says when asked to update itself.
pub fn packaged_message(by: &str) -> String {
    format!("this ranma is from {by}: update it there, then `ranma upgrade --all`")
}

/// Whether to check the source for new commits: when updates are not off,
/// and never for a packaged build.
pub fn checks(updates_off: bool, packaged: Option<&str>) -> bool {
    !updates_off && packaged.is_none()
}

/// Where the managed clone comes from. Public, over HTTPS: no key needed on
/// any machine.
pub const REPO_URL: &str = "https://github.com/masshirodev/ranma.git";
/// Points updates at another checkout instead of the managed clone, to try
/// one from a branch not pushed yet. A variable and not a saved path, so it
/// cannot be set once and forgotten.
pub const SOURCE_ENV: &str = "RANMA_SOURCE_DIR";

/// Where updates come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// ranma's own clone, made on first use.
    Managed(PathBuf),
    /// A checkout named by `RANMA_SOURCE_DIR`; never cloned or moved.
    Override(PathBuf),
}

impl Source {
    pub fn dir(&self) -> &Path {
        match self {
            Source::Managed(d) | Source::Override(d) => d,
        }
    }

    /// The source for this process: `RANMA_SOURCE_DIR`, else the managed
    /// clone in the data directory.
    pub fn current() -> Result<Source> {
        Source::from(std::env::var_os(SOURCE_ENV), crate::os::data_home())
    }

    fn from(over: Option<std::ffi::OsString>, data: Option<PathBuf>) -> Result<Source> {
        if let Some(o) = over.filter(|o| !o.is_empty()) {
            let dir = PathBuf::from(o);
            // The update pulls and builds in it: the wrong directory has to
            // fail here, not halfway through.
            for marker in ["Cargo.toml", ".git"] {
                if !dir.join(marker).exists() {
                    bail!(
                        "{SOURCE_ENV}={} is not a ranma checkout (no {marker})",
                        dir.display()
                    );
                }
            }
            return Ok(Source::Override(dir));
        }
        let data = data.context("no data directory (is HOME set?)")?;
        Ok(Source::Managed(data.join("ranma").join("repo")))
    }

    /// Its directory, cloning the managed one first if it is not there yet.
    /// A directory there that is not a checkout is someone's, never taken.
    pub fn ensure(&self) -> Result<&Path> {
        let dir = self.dir();
        if let Source::Managed(d) = self
            && !d.exists()
        {
            let parent = d.parent().context("the clone has no parent directory")?;
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
            let name = d.file_name().and_then(|n| n.to_str()).unwrap_or("repo");
            git(parent, &["clone", "--quiet", REPO_URL, name])?;
        }
        if !dir.join(".git").exists() {
            bail!(
                "{} is not a git checkout; move it aside and ranma clones it afresh",
                dir.display()
            );
        }
        Ok(dir)
    }
}

/// How far the binary is behind its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Behind {
    /// Commits on the upstream branch the binary does not have.
    pub upstream: u32,
    /// Commits in the checkout (HEAD) the binary does not have: built locally,
    /// never installed.
    pub local: u32,
}

impl Behind {
    pub fn commits(&self) -> u32 {
        self.upstream.max(self.local)
    }
}

/// Variables that point git at a repository other than `-C`'s. Git sets them
/// for its hooks (a push from a worktree carries GIT_DIR), so anything run
/// from one, the pre-push tests included, would act on the wrong repository.
const GIT_REDIRECTS: [&str; 3] = ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"];

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new("git");
    for v in GIT_REDIRECTS {
        cmd.env_remove(v);
    }
    let out = cmd
        .arg("-C")
        .arg(dir)
        .args(args)
        // Never ask for a password or a host key: a check nobody can answer is
        // simply not made.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env(
            "GIT_SSH_COMMAND",
            "ssh -o BatchMode=yes -o ConnectTimeout=10",
        )
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("running git {}", args.join(" ")))?;
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn count(dir: &Path, from: &str, to: &str) -> Result<u32> {
    Ok(
        git(dir, &["rev-list", "--count", &format!("{from}..{to}")])?
            .parse()
            .unwrap_or(0),
    )
}

/// How far a binary built from `sha` is behind the checkout at `dir`. With
/// `fetch`, the upstream branch is fetched first.
pub fn behind(dir: &Path, sha: &str, fetch: bool) -> Result<Behind> {
    let sha = sha.trim_end_matches("-dirty");
    if sha.is_empty() {
        bail!("this ranma was not built from a git checkout");
    }
    if fetch {
        git(dir, &["fetch", "--quiet"])?;
    }
    // Built from commits the source has never seen (a development build,
    // ahead of what is pushed): there is nothing it is behind.
    if git(dir, &["cat-file", "-e", &format!("{sha}^{{commit}}")]).is_err() {
        return Ok(Behind::default());
    }
    let local = count(dir, sha, "HEAD")?;
    // No upstream configured is not an error: only local commits count then.
    let upstream = match git(dir, &["rev-parse", "--abbrev-ref", "@{upstream}"]) {
        Ok(_) => count(dir, sha, "@{upstream}")?,
        Err(_) => 0,
    };
    Ok(Behind { upstream, local })
}

fn stamp_path() -> Option<PathBuf> {
    crate::os::cache_home().map(|d| d.join("ranma").join("update-check"))
}

/// Whether a check is due: none within `interval`, by any ranma.
pub fn due(interval: Duration) -> bool {
    stamp_path().is_none_or(|p| due_at(&p, interval, SystemTime::now()))
}

/// Due when the stamp at `p` is `interval` old, or missing or unreadable:
/// a check too many costs a fetch, a check never made costs the update.
fn due_at(p: &Path, interval: Duration, now: SystemTime) -> bool {
    match std::fs::metadata(p).and_then(|m| m.modified()) {
        Ok(t) => now.duration_since(t).map_or(true, |age| age >= interval),
        Err(_) => true,
    }
}

fn mark_checked() {
    if let Some(p) = stamp_path() {
        mark_checked_at(&p);
    }
}

fn mark_checked_at(p: &Path) {
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(p, BUILD_SHA);
}

/// Check in the background now and then every `interval`, reporting an update
/// as `AppEvent::UpdateAvailable`. Sleeping costs nothing while idle.
pub fn spawn_checker(tx: Sender<AppEvent>, interval: Duration) {
    // Test harnesses set this: a test run must not fetch, nor touch the shared
    // stamp that decides when the user's own terminals check.
    if std::env::var_os("RANMA_NO_UPDATE_CHECK").is_some() {
        return;
    }
    let Ok(source) = Source::current() else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("update-check".into())
        .spawn(move || {
            loop {
                if due(interval) {
                    mark_checked();
                    // The first check clones, here, off the event loop.
                    if let Ok(dir) = source.ensure()
                        && let Ok(b) = behind(dir, BUILD_SHA, true)
                        && b.commits() > 0
                        && tx.send(AppEvent::UpdateAvailable(b)).is_err()
                    {
                        return;
                    }
                }
                std::thread::sleep(interval.min(Duration::from_secs(3600)));
            }
        });
}

/// The shell command line that updates and installs, run in a pane (or by
/// `ranma update`): clone the managed source if it is not there yet, pull what
/// is upstream, then its install script. Cloned here rather than before, so a
/// first update in a pane shows the clone too.
pub fn install_command(source: &Source) -> String {
    let dir = shell_quote(&source.dir().to_string_lossy());
    let clone = clone_step(source);
    format!(
        "{clone}{{ [ -d {dir}/.git ] || {{ echo {dir}' is not a git checkout; move it aside.'; false; }}; }} \
         && cd {dir} && {pull} && ./install.sh; status=$?; echo; \
         if [ $status -eq 0 ]; then echo 'Updated. Running servers moved to the new build \
         in place (anything that could not is named above).'; \
         else echo \"Update failed (exit $status); nothing was replaced.\"; fi",
        pull = pull_step(source),
    )
}

/// Bringing the checkout up to upstream, run inside it. A checkout of the
/// user's (`RANMA_SOURCE_DIR`) only ever fast-forwards: what is in it is
/// theirs. The managed clone is ranma's own and only ever pulled into, so when
/// upstream's history was rewritten (2026-10-30: a name taken out of every
/// commit, and force-pushed) and a fast-forward cannot reach it, it is reset
/// to upstream instead of failing every update from then on; the commit it
/// was on is said, for the reflog. One with changes in its files is left alone.
pub fn pull_step(source: &Source) -> String {
    match source {
        Source::Override(_) => "git pull --ff-only".to_string(),
        Source::Managed(_) => "git fetch \
             && { git merge --ff-only @{u} || { \
             if [ -n \"$(git status --porcelain)\" ]; then \
             echo 'It has changes of its own, so it was not reset: commit or drop them.'; false; \
             else echo \"Upstream's history was rewritten: moving ranma's own clone to it \
             (it was at $(git rev-parse --short HEAD)).\" && git reset -q --hard @{u}; fi; }; }"
            .to_string(),
    }
}

fn clone_step(source: &Source) -> String {
    let dir = shell_quote(&source.dir().to_string_lossy());
    match source {
        Source::Managed(_) => format!(
            "{{ [ -e {dir} ] || git clone {url} {dir}; }} && ",
            url = shell_quote(REPO_URL)
        ),
        Source::Override(_) => String::new(),
    }
}

// ---- an update in the background (`leader U`) ----------------------------------------
//
// `leader U` runs the update out of sight and says how it goes in a toast. The
// job outlives the server that started it in one way: `install.sh` ends with
// `ranma upgrade --all`, which exec's that very server into the new build, and
// the new image knows nothing of the old one's threads or pipes. So the job
// talks only through files in the cache directory: its output goes to a log,
// its step to `update.phase`, and its exit status to `update.status`, written
// last. `update.running` names the server that started it and the job's pid,
// so the server that comes back from the exec (the same pid, so still the
// job's parent) picks the toast up again, and no other server does.

/// How long a claimed marker with no pid yet counts as a job starting: a
/// spawn takes milliseconds, so one older than this is left from a crash.
const CLAIM_FOR: Duration = Duration::from_secs(30);

/// An update refused because one is already running, started by the server
/// named (empty when it could not be read).
#[derive(Debug)]
pub struct AlreadyRunning(pub String);

impl std::fmt::Display for AlreadyRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() {
            f.write_str("ranma is already updating")
        } else {
            write!(
                f,
                "ranma is already updating (server {} started it)",
                self.0
            )
        }
    }
}

impl std::error::Error for AlreadyRunning {}

/// The files of a background update, in `dir` (`~/.cache/ranma`).
#[derive(Debug, Clone)]
pub struct JobFiles {
    pub dir: PathBuf,
}

/// How a background update is going.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    /// Still running, at this step (`clone`, `pull`, `build`).
    Running(String),
    /// Finished with this exit status.
    Done(i32),
}

impl JobFiles {
    pub fn new() -> Option<JobFiles> {
        crate::os::cache_home().map(|d| JobFiles {
            dir: d.join("ranma"),
        })
    }

    pub fn log(&self) -> PathBuf {
        self.dir.join("update.log")
    }
    fn marker(&self) -> PathBuf {
        self.dir.join("update.running")
    }
    fn phase(&self) -> PathBuf {
        self.dir.join("update.phase")
    }
    fn status(&self) -> PathBuf {
        self.dir.join("update.status")
    }
    fn commit(&self) -> PathBuf {
        self.dir.join("update.commit")
    }

    /// The build a finished update installed, as `build_label` names it. The
    /// file holds the short commit, then the checkout's version and the
    /// commits since its tag; a job started by an older build wrote only the
    /// commit, and the server reading it may be the new one.
    pub fn installed(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.commit()).ok()?;
        let mut lines = text.lines().map(str::trim);
        let sha = lines.next().filter(|c| !c.is_empty())?;
        let version = lines.next().unwrap_or("");
        let since = lines.next().and_then(|n| n.parse().ok());
        Some(build_label(version, since, sha))
    }

    /// The shell script the job runs: `install_command`'s steps, each saying
    /// where it is, and the status written last (renamed into place, so a
    /// reader never sees half of it).
    fn script(&self, source: &Source) -> String {
        let q = |p: PathBuf| shell_quote(&p.to_string_lossy());
        let (phase, status, commit) = (q(self.phase()), q(self.status()), q(self.commit()));
        let dir = shell_quote(&source.dir().to_string_lossy());
        format!(
            "echo clone > {phase}; {{ {clone}{{ [ -d {dir}/.git ] || {{ echo {dir}' is not a git checkout; move it aside.'; false; }}; }} \
             && cd {dir} && echo pull > {phase} && {pull} \
             && echo build > {phase} && ./install.sh; }}; s=$?; \
             v=$(sed -n 's/^version *= *\"\\([^\"]*\\)\".*/\\1/p' {dir}/Cargo.toml 2>/dev/null | head -n 1); \
             {{ git -C {dir} rev-parse --short HEAD; echo \"$v\"; \
             [ -z \"$v\" ] || git -C {dir} rev-list --count \"v$v..HEAD\"; }} > {commit} 2>/dev/null; \
             echo $s > {status}.tmp && mv {status}.tmp {status}",
            clone = clone_step(source),
            pull = pull_step(source),
        )
    }

    /// Starts the update in the background for the server `server`, and
    /// returns the job's pid. Its output goes to the log, replacing the last.
    ///
    /// One job at a time across every server, since they share these files
    /// and the checkout: while one is on record and running, another is
    /// refused (`AlreadyRunning`), whichever server asks. The marker is
    /// claimed with `create_new`, so two servers asking at once cannot both
    /// start.
    pub fn start(&self, source: &Source, server: &str) -> Result<u32> {
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        if let Some(by) = self.running() {
            return Err(AlreadyRunning(by).into());
        }
        for f in [self.phase(), self.status(), self.commit(), self.marker()] {
            let _ = std::fs::remove_file(f);
        }
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.marker())
        {
            Ok(mut f) => {
                use std::io::Write;
                let _ = writeln!(f, "{server}");
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let by = self.running().unwrap_or_default();
                return Err(AlreadyRunning(by).into());
            }
            Err(e) => {
                return Err(e).with_context(|| format!("writing {}", self.marker().display()));
            }
        }
        match self.spawn(source, server) {
            Ok(pid) => Ok(pid),
            Err(e) => {
                let _ = std::fs::remove_file(self.marker());
                Err(e)
            }
        }
    }

    /// The server whose job is running now, if one is: its marker names a
    /// live pid, or names none yet and was claimed moments ago (between the
    /// claim and the spawn). A marker whose job is gone is not a job.
    pub fn running(&self) -> Option<String> {
        let path = self.marker();
        let text = std::fs::read_to_string(&path).ok()?;
        let mut lines = text.lines();
        let server = lines.next().unwrap_or("").trim().to_string();
        match lines.next().and_then(|l| l.trim().parse::<u32>().ok()) {
            Some(pid) => alive(pid).then_some(server),
            None => std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age < CLAIM_FOR)
                .then_some(server),
        }
    }

    fn spawn(&self, source: &Source, server: &str) -> Result<u32> {
        let log = std::fs::File::create(self.log())
            .with_context(|| format!("creating {}", self.log().display()))?;
        let child = {
            use std::os::unix::process::CommandExt;
            let mut cmd = Command::new("sh");
            for v in GIT_REDIRECTS {
                cmd.env_remove(v);
            }
            cmd.arg("-c")
                .arg(self.script(source))
                .stdin(Stdio::null())
                .stdout(log.try_clone()?)
                .stderr(log)
                // Its own group: a signal meant for the server's foreground
                // never reaches the build.
                .process_group(0)
                .spawn()
                .context("starting the update")?
        };
        let pid = child.id();
        // Reaped by pid when it finishes (`reap`), maybe by the next image.
        std::mem::forget(child);
        std::fs::write(self.marker(), format!("{server}\n{pid}\n"))
            .with_context(|| format!("writing {}", self.marker().display()))?;
        Ok(pid)
    }

    /// The job this server started, if one is still on record: its pid.
    pub fn owned_by(&self, server: &str) -> Option<u32> {
        let text = std::fs::read_to_string(self.marker()).ok()?;
        let mut lines = text.lines();
        (lines.next()? == server)
            .then(|| lines.next()?.trim().parse().ok())
            .flatten()
    }

    pub fn progress(&self) -> Progress {
        if let Ok(s) = std::fs::read_to_string(self.status())
            && let Ok(code) = s.trim().parse()
        {
            return Progress::Done(code);
        }
        let phase = std::fs::read_to_string(self.phase()).unwrap_or_default();
        Progress::Running(phase.trim().to_string())
    }

    /// The job is over: forget it (the log stays, for reading).
    pub fn clear(&self) {
        for f in [self.phase(), self.status(), self.commit(), self.marker()] {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// Whether a process with this pid exists.
pub fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// Collects a finished job, so it does not stay a zombie. Not our child (a
/// server started afresh since) is fine: there is nothing to collect.
pub fn reap(pid: u32) {
    let wait = move |flags| {
        let mut status = 0;
        // SAFETY: waiting on one pid of ours.
        unsafe { libc::waitpid(pid as libc::pid_t, &mut status, flags) }
    };
    // The status is written just before the shell exits: if it has not yet,
    // a thread waits the last moment out rather than the UI.
    if wait(libc::WNOHANG) == 0 {
        std::thread::spawn(move || wait(0));
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_is_named_by_its_version_then_a_short_commit() {
        let sha = "2fa31e9d0c1b2a3f4e5d6c7b8a9f0e1d2c3b4a59";
        assert_eq!(build_label("0.7.0", Some(0), sha), "0.7.0 (2fa31e9)");
        assert_eq!(build_label("0.7.0", Some(5), sha), "0.7.0+5 (2fa31e9)");
        assert_eq!(
            build_label("0.7.0", None, &format!("{sha}-dirty")),
            "0.7.0 (2fa31e9-dirty)",
            "uncommitted changes stay said"
        );
        assert_eq!(
            build_label("0.7.0", Some(2), ""),
            "0.7.0+2",
            "no git, no commit"
        );
        assert_eq!(
            build_label("", Some(3), sha),
            "2fa31e9",
            "no version: the commit"
        );
        assert_eq!(build_label("", None, "4e621ae"), "4e621ae");
        assert!(this_build().starts_with(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn a_check_is_due_when_the_stamp_is_old_or_missing() {
        let dir = std::env::temp_dir().join(format!("ranma-due-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let stamp = dir.join("ranma/update-check");
        let day = Duration::from_secs(86_400);
        assert!(due_at(&stamp, day, SystemTime::now()), "never checked");
        mark_checked_at(&stamp);
        let now = std::fs::metadata(&stamp).unwrap().modified().unwrap();
        assert_eq!(std::fs::read_to_string(&stamp).unwrap(), BUILD_SHA);
        assert!(!due_at(&stamp, day, now), "just checked, by any ranma");
        assert!(due_at(&stamp, day, now + day), "a day on");
        assert!(!due_at(&stamp, day, now + day / 2));
        // A clock set back is not a reason to wait forever.
        assert!(due_at(&stamp, day, now - day));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_packaged_build_never_checks_and_names_its_package() {
        assert!(checks(false, None));
        assert!(!checks(true, None));
        assert!(!checks(false, Some("the AUR (ranma-bin)")));
        let m = packaged_message("the AUR (ranma-bin)");
        assert!(m.contains("from the AUR (ranma-bin)"), "{m}");
        assert!(m.contains("ranma upgrade --all"), "{m}");
    }

    fn run(dir: &Path, args: &[&str]) {
        let mut cmd = Command::new("git");
        for v in GIT_REDIRECTS {
            cmd.env_remove(v);
        }
        let ok = cmd
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    fn head(dir: &Path) -> String {
        git(dir, &["rev-parse", "HEAD"]).unwrap()
    }

    #[test]
    fn a_background_update_reports_its_steps_and_status_through_files() {
        let root = std::env::temp_dir().join(format!("ranma-job-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (up, co) = (root.join("upstream"), root.join("checkout"));
        std::fs::create_dir_all(&up).unwrap();
        run(&up, &["init", "-q", "-b", "main"]);
        std::fs::write(
            up.join("install.sh"),
            "#!/bin/sh\necho built\nexit ${STATUS:-0}\n",
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            let f = up.join("install.sh");
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(
            up.join("Cargo.toml"),
            "[package]\nname = \"x\"\nversion = \"0.1.0\"\n\n[dependencies]\nfoo = { version = \"9\" }\n",
        )
        .unwrap();
        run(&up, &["add", "install.sh", "Cargo.toml"]);
        run(&up, &["commit", "-q", "-m", "one"]);
        run(&up, &["tag", "v0.1.0"]);
        run(&up, &["commit", "-q", "--allow-empty", "-m", "two"]);
        run(&root, &["clone", "-q", up.to_str().unwrap(), "checkout"]);
        let files = JobFiles {
            dir: root.join("cache"),
        };
        let source = Source::Override(co.clone());

        let wait = |files: &JobFiles| {
            for _ in 0..200 {
                if let Progress::Done(c) = files.progress() {
                    return c;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            panic!("the job never finished");
        };
        let pid = files.start(&source, "work").unwrap();
        assert_eq!(files.owned_by("work"), Some(pid));
        // Not twice at once, from any server.
        if crate::update::alive(pid) {
            assert!(files.start(&source, "other").is_err());
            assert_eq!(files.owned_by("work"), Some(pid));
        }
        assert_eq!(
            files.owned_by("other"),
            None,
            "only its own server picks it up"
        );
        assert_eq!(wait(&files), 0);
        reap(pid);
        let installed = files.installed().expect("the installed build is on record");
        assert_eq!(
            installed,
            format!("0.1.0+1 ({})", &head(&co)[..7]),
            "the checkout's version, one commit past its tag, and its HEAD"
        );
        // A job an older build started wrote the commit alone, and the
        // server reading it may be the new one.
        std::fs::write(files.commit(), "4e621ae\n").unwrap();
        assert_eq!(files.installed().as_deref(), Some("4e621ae"));
        let log = std::fs::read_to_string(files.log()).unwrap();
        assert!(log.contains("built"), "the output is in the log: {log:?}");
        files.clear();
        assert_eq!(files.owned_by("work"), None);
        assert_eq!(files.progress(), Progress::Running(String::new()));

        // A failing install is a status, and the log keeps what it said.
        std::fs::write(co.join("install.sh"), "#!/bin/sh\necho broke\nexit 3\n").unwrap();
        let pid = files.start(&source, "work").unwrap();
        assert_eq!(wait(&files), 3);
        reap(pid);
        assert!(
            std::fs::read_to_string(files.log())
                .unwrap()
                .contains("broke")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// One update at a time across servers: `leader U` in a second
    /// terminal while the first one's runs used to wipe its record and
    /// start another build in the same checkout.
    #[test]
    fn a_running_job_refuses_a_second_from_any_server() {
        let dir = crate::scratch::dir("update-once");
        let files = JobFiles { dir: dir.clone() };
        let source = Source::Override(dir.join("nowhere"));
        assert_eq!(files.running(), None);

        // A live job, this test process standing in for it.
        std::fs::write(files.marker(), format!("1\n{}\n", std::process::id())).unwrap();
        assert_eq!(files.running().as_deref(), Some("1"));
        let err = files.start(&source, "2").unwrap_err();
        assert_eq!(
            err.to_string(),
            "ranma is already updating (server 1 started it)"
        );
        assert!(err.downcast_ref::<AlreadyRunning>().is_some());
        assert!(files.marker().exists(), "the running job's record is kept");

        // A job whose process is gone is not one.
        std::fs::write(files.marker(), "1\n999999999\n").unwrap();
        assert_eq!(files.running(), None);

        // Claimed, no pid yet: starting, unless the claim is old (a crash).
        std::fs::write(files.marker(), "1\n").unwrap();
        assert_eq!(files.running().as_deref(), Some("1"));
        let old = SystemTime::now() - Duration::from_secs(120);
        std::fs::File::options()
            .write(true)
            .open(files.marker())
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(files.running(), None);
        assert_eq!(
            AlreadyRunning(String::new()).to_string(),
            "ranma is already updating"
        );
    }

    /// Upstream's history rewritten under the managed clone: it is moved to
    /// the new history, unless it has changes of its own; a checkout of the
    /// user's never is.
    #[test]
    fn the_managed_clone_follows_a_rewritten_upstream() {
        let root = std::env::temp_dir().join(format!("ranma-rewrite-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let up = root.join("upstream");
        std::fs::create_dir_all(&up).unwrap();
        run(&up, &["init", "-q", "-b", "main"]);
        std::fs::write(up.join("Cargo.toml"), "author = a name\n").unwrap();
        run(&up, &["add", "Cargo.toml"]);
        run(&up, &["commit", "-q", "-m", "one"]);
        run(&up, &["commit", "-q", "--allow-empty", "-m", "two"]);
        for co in ["managed", "dirty", "mine"] {
            run(&root, &["clone", "-q", up.to_str().unwrap(), co]);
        }
        // The rewrite: the same commits, the name gone, then one more.
        run(&up, &["checkout", "-q", "--orphan", "new"]);
        std::fs::write(up.join("Cargo.toml"), "author = masshirodev\n").unwrap();
        run(&up, &["add", "Cargo.toml"]);
        run(&up, &["commit", "-q", "-m", "one"]);
        run(&up, &["commit", "-q", "--allow-empty", "-m", "two"]);
        run(&up, &["commit", "-q", "--allow-empty", "-m", "three"]);
        run(&up, &["branch", "-q", "-M", "new", "main"]);
        let pull = |co: &str, source: &Source| {
            let mut cmd = Command::new("sh");
            for v in GIT_REDIRECTS {
                cmd.env_remove(v);
            }
            cmd.arg("-c")
                .arg(pull_step(source))
                .current_dir(root.join(co))
                .output()
                .unwrap()
        };

        let managed = Source::Managed(root.join("managed"));
        let out = pull("managed", &managed);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(head(&root.join("managed")), head(&up));
        assert!(String::from_utf8_lossy(&out.stdout).contains("history was rewritten"));
        // Up to date now: a plain fast-forward, nothing said.
        let out = pull("managed", &managed);
        assert!(out.status.success());
        assert!(!String::from_utf8_lossy(&out.stdout).contains("rewritten"));

        std::fs::write(root.join("dirty").join("Cargo.toml"), "edited\n").unwrap();
        let out = pull("dirty", &Source::Managed(root.join("dirty")));
        assert!(!out.status.success(), "changes of its own: not reset");
        assert!(String::from_utf8_lossy(&out.stdout).contains("changes of its own"));
        assert_ne!(head(&root.join("dirty")), head(&up));

        let out = pull("mine", &Source::Override(root.join("mine")));
        assert!(
            !out.status.success(),
            "the user's checkout only fast-forwards"
        );
        assert_ne!(head(&root.join("mine")), head(&up));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn counts_commits_the_binary_lacks_upstream_and_locally() {
        let root = std::env::temp_dir().join(format!("ranma-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (up, co) = (root.join("upstream"), root.join("checkout"));
        std::fs::create_dir_all(&up).unwrap();
        run(&up, &["init", "-q", "-b", "main"]);
        run(&up, &["commit", "-q", "--allow-empty", "-m", "one"]);
        run(&root, &["clone", "-q", up.to_str().unwrap(), "checkout"]);
        let built = head(&co);

        assert_eq!(behind(&co, &built, true).unwrap(), Behind::default());
        // Two commits upstream, one local and never installed.
        run(&up, &["commit", "-q", "--allow-empty", "-m", "two"]);
        run(&up, &["commit", "-q", "--allow-empty", "-m", "three"]);
        run(&co, &["commit", "-q", "--allow-empty", "-m", "local"]);
        let b = behind(&co, &format!("{built}-dirty"), true).unwrap();
        assert_eq!(
            b,
            Behind {
                upstream: 2,
                local: 1
            }
        );
        assert_eq!(b.commits(), 2);
        // Without fetching, upstream is only as new as the last fetch.
        run(&up, &["commit", "-q", "--allow-empty", "-m", "four"]);
        assert_eq!(behind(&co, &built, false).unwrap().upstream, 2);

        assert!(behind(&co, "", false).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_install_command_quotes_the_directory() {
        assert_eq!(shell_quote("/a b/it's"), "'/a b/it'\\''s'");
        let managed = install_command(&Source::Managed("/d/ranma/repo".into()));
        assert!(managed.contains("git fetch"));
        assert!(managed.contains("git reset -q --hard @{u}; fi; }; } && ./install.sh"));
        assert!(
            managed
                .contains("git clone 'https://github.com/masshirodev/ranma.git' '/d/ranma/repo'")
        );
        let over = install_command(&Source::Override("/src/ranma".into()));
        assert!(over.contains("cd '/src/ranma' && git pull --ff-only && ./install.sh"));
        assert!(
            !over.contains("reset"),
            "a checkout of the user's is never reset"
        );
        assert!(
            !over.contains("git clone"),
            "a checkout of the user's is never cloned"
        );
    }

    /// The managed clone lives in the data directory; `RANMA_SOURCE_DIR`
    /// replaces it only with something that is a ranma checkout.
    #[test]
    fn the_source_is_the_managed_clone_unless_overridden() {
        let data = PathBuf::from("/home/u/.local/share");
        assert_eq!(
            Source::from(None, Some(data.clone())).unwrap(),
            Source::Managed(data.join("ranma/repo"))
        );
        assert_eq!(
            Source::from(Some("".into()), Some(data.clone())).unwrap(),
            Source::Managed(data.join("ranma/repo"))
        );
        let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        if here.join(".git").exists() {
            assert_eq!(
                Source::from(Some(here.clone().into()), None).unwrap(),
                Source::Override(here)
            );
        }
        let err = Source::from(Some("/nonexistent".into()), Some(data))
            .unwrap_err()
            .to_string();
        assert!(err.contains("not a ranma checkout"), "{err}");
    }

    /// The first use clones the managed source; a directory there that is
    /// not a checkout is refused, not taken over.
    #[test]
    fn ensure_refuses_a_directory_that_is_not_a_checkout() {
        let root = std::env::temp_dir().join(format!("ranma-ensure-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let d = root.join("ranma").join("repo");
        std::fs::create_dir_all(&d).unwrap();
        let err = Source::Managed(d.clone()).ensure().unwrap_err().to_string();
        assert!(err.contains("not a git checkout"), "{err}");
        run(&d, &["init", "-q"]);
        assert_eq!(Source::Managed(d.clone()).ensure().unwrap(), d.as_path());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A build from commits the source has never seen is behind nothing.
    #[test]
    fn a_build_the_source_has_not_seen_is_not_behind() {
        let root = std::env::temp_dir().join(format!("ranma-unseen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        run(&root, &["init", "-q", "-b", "main"]);
        run(&root, &["commit", "-q", "--allow-empty", "-m", "one"]);
        let b = behind(&root, "0123456789abcdef0123456789abcdef01234567", false).unwrap();
        assert_eq!(b, Behind::default());
        let _ = std::fs::remove_dir_all(&root);
    }
}
