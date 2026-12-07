//! End-to-end: the real `aether` binary, the real sandbox, hostile content.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};

use aether_platform::sandbox::Bubblewrap;

fn sandbox_ok() -> bool {
    Bubblewrap::detect().is_some_and(|b| b.is_functional())
}

fn aether(data: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_aether"));
    c.arg("--data").arg(data);
    c
}

fn text(o: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

#[test]
fn text_preview_runs_inside_bubblewrap() {
    if !sandbox_ok() {
        eprintln!("skipped: no functional bubblewrap");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("notes.txt");
    fs::write(&f, "alpha\nbeta\ngamma\n").unwrap();
    let o = aether(d.path()).arg("preview").arg(&f).output().unwrap();
    let (out, err) = text(&o);
    assert!(o.status.success(), "{err}");
    assert!(out.contains("sandbox: bubblewrap"), "{out}");
    assert!(out.contains("3 lines") && out.contains("alpha"), "{out}");
}

#[test]
fn symlinked_file_is_previewed_via_its_real_path() {
    if !sandbox_ok() || !cfg!(unix) {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let real = d.path().join("real.txt");
    fs::write(&real, "linked\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, d.path().join("link.txt")).unwrap();
    let o = aether(d.path())
        .arg("preview")
        .arg(d.path().join("link.txt"))
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", text(&o).1);
    assert!(text(&o).0.contains("linked"));
}

#[test]
fn terminal_escape_sequences_never_reach_the_output() {
    if !sandbox_ok() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("evil.txt");
    fs::write(&f, b"safe\n\x1b]0;pwned\x07\x1b[2Jred\n").unwrap();
    let o = aether(d.path()).arg("preview").arg(&f).output().unwrap();
    assert!(o.status.success());
    assert!(
        !o.stdout.contains(&0x1b) && !o.stdout.contains(&0x07),
        "control bytes leaked"
    );
}

#[test]
fn archive_listing_comes_from_the_sandbox_too() {
    if !sandbox_ok() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.zip");
    let mut w = zip::ZipWriter::new(fs::File::create(&p).unwrap());
    let o = zip::write::SimpleFileOptions::default();
    w.start_file("docs/readme.md", o).unwrap();
    w.write_all(b"# hi").unwrap();
    w.start_file("../escape.txt", o).unwrap(); // must never appear
    w.write_all(b"x").unwrap();
    w.finish().unwrap();
    let out = aether(d.path()).arg("preview").arg(&p).output().unwrap();
    let (stdout, err) = text(&out);
    assert!(out.status.success(), "{err}");
    assert!(stdout.contains("archive (Zip)") && stdout.contains("docs/"), "{stdout}");
    assert!(!stdout.contains("escape"), "{stdout}");
}

#[test]
fn fails_closed_when_isolation_is_required_but_unavailable() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("x.txt");
    fs::write(&f, "x").unwrap();
    let empty = tempfile::tempdir().unwrap();
    let o = aether(d.path())
        .env("PATH", empty.path())
        .arg("preview")
        .arg(&f)
        .output()
        .unwrap();
    let (out, err) = text(&o);
    assert!(!o.status.success(), "must refuse, not fall back");
    assert!(err.contains("sandbox"), "{err}");
    assert!(!out.contains("text"), "no preview may be produced: {out}");
}

#[test]
fn explicit_opt_out_runs_unsandboxed_and_says_so() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("settings.toml"), "[security]\nsandbox_previews = false\n").unwrap();
    let f = d.path().join("x.txt");
    fs::write(&f, "hello\n").unwrap();
    let empty = tempfile::tempdir().unwrap();
    let o = aether(d.path())
        .env("PATH", empty.path())
        .arg("preview")
        .arg(&f)
        .output()
        .unwrap();
    let (out, err) = text(&o);
    assert!(o.status.success(), "{err}");
    assert!(out.contains("sandbox: none") && out.contains("hello"), "{out}");
}

#[test]
fn helper_needs_no_environment_at_all() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("x.txt");
    fs::write(&f, "env-free\n").unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_aether"))
        .env_clear()
        .arg("__preview")
        .arg(&f)
        .output()
        .unwrap();
    let (out, err) = text(&o);
    assert!(o.status.success(), "{err}");
    assert!(out.contains("\"ok\"") && out.contains("env-free"), "{out}");
}

#[test]
fn missing_file_is_a_clean_error() {
    if !sandbox_ok() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let o = aether(d.path())
        .arg("preview")
        .arg(d.path().join("nope"))
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(!text(&o).1.contains("panicked"));
}
