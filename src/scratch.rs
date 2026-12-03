//! Directories of a test's own, gone when the test process ends.
//!
//! Tests that write files make a directory under the temp dir, named for the
//! test and the process. Most never removed it, and where `/tmp` is a tmpfs
//! every one stays in memory until a reboot: a few hundred kilobytes a run,
//! a thousand directories after twenty runs. `dir` makes the directory fresh
//! and has it removed when the process exits, which a test that fails
//! halfway still reaches (the harness catches the panic), and without the
//! test carrying a guard through every call that takes a path.

use std::path::PathBuf;
use std::sync::Mutex;

static MADE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// `$TMPDIR/ranma-<tag>-<pid>`, empty and created, removed at exit.
pub fn dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ranma-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("creating a test's directory");
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    if made.is_empty() {
        // SAFETY: `remove_all` is an `extern "C" fn()` that does not unwind.
        unsafe { libc::atexit(remove_all) };
    }
    made.push(dir.clone());
    dir
}

extern "C" fn remove_all() {
    let made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    for d in made.iter() {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_directory_is_made_fresh_and_listed_for_removal() {
        let d = super::dir("scratch-self");
        std::fs::write(d.join("x"), "1").unwrap();
        let again = super::dir("scratch-self");
        assert_eq!(d, again);
        assert!(again.is_dir() && !again.join("x").exists(), "fresh");
        assert!(super::MADE.lock().unwrap().contains(&d));
    }
}
