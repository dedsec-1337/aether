//! Zero-trust process launching. Anything that parses untrusted bytes (previews, archive
//! helpers, remote-mount handlers) runs through a `Sandbox`: no network, no home directory,
//! no inherited environment, killed with its parent, bounded in time and output.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};

/// What to run and what it may see. Everything not listed here is invisible to the child.
#[derive(Debug, Clone)]
pub struct SandboxSpec {
    /// Absolute path of the program as seen inside the sandbox.
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// Host paths exposed read-only at the same location (the file being previewed).
    pub read_only: Vec<PathBuf>,
    /// Host paths exposed writable at the same location (scratch space).
    pub read_write: Vec<PathBuf>,
    pub network: bool,
    /// The only environment the child gets, besides a minimal `PATH`.
    pub env: Vec<(String, String)>,
    pub cwd: Option<PathBuf>,
}

impl SandboxSpec {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            read_only: Vec::new(),
            read_write: Vec::new(),
            network: false,
            env: Vec::new(),
            cwd: None,
        }
    }

    pub fn arg(mut self, a: impl Into<OsString>) -> Self {
        self.args.push(a.into());
        self
    }

    pub fn read_only(mut self, p: impl Into<PathBuf>) -> Self {
        self.read_only.push(p.into());
        self
    }

    pub fn read_write(mut self, p: impl Into<PathBuf>) -> Self {
        self.read_write.push(p.into());
        self
    }

    pub fn validate(&self) -> Result<()> {
        let bad = |m: String| Err(Error::InvalidSpec(m));
        if !self.program.is_absolute() {
            return bad(format!("program must be absolute: {:?}", self.program));
        }
        for p in self.read_only.iter().chain(&self.read_write).chain(self.cwd.iter()) {
            if !p.is_absolute() || p.parent().is_none() {
                return bad(format!("path must be absolute and not the filesystem root: {p:?}"));
            }
            if p.components().any(|c| c == Component::ParentDir) {
                return bad(format!("path must not contain '..': {p:?}"));
            }
        }
        for (k, v) in &self.env {
            if k.is_empty() || k.contains(['=', '\0']) || v.contains('\0') {
                return bad(format!("bad environment entry {k:?}"));
            }
        }
        Ok(())
    }
}

pub trait Sandbox: Send + Sync {
    fn name(&self) -> &'static str;
    /// False only for the explicit opt-out backend.
    fn is_isolating(&self) -> bool;
    /// Build the command. Does not spawn it.
    fn command(&self, spec: &SandboxSpec) -> Result<Command>;
}

/// Explicit opt-out, used only when the user has switched sandboxing off in settings.
#[derive(Debug, Default)]
pub struct Unsandboxed;

impl Sandbox for Unsandboxed {
    fn name(&self) -> &'static str {
        "none"
    }

    fn is_isolating(&self) -> bool {
        false
    }

    fn command(&self, spec: &SandboxSpec) -> Result<Command> {
        spec.validate()?;
        let mut c = Command::new(&spec.program);
        c.args(&spec.args).env_clear().envs(spec.env.iter().cloned());
        if let Some(cwd) = &spec.cwd {
            c.current_dir(cwd);
        }
        Ok(c)
    }
}

/// Linux sandbox built on bubblewrap: fresh user, mount, pid, ipc, uts and net namespaces.
#[derive(Debug, Clone)]
pub struct Bubblewrap {
    bwrap: PathBuf,
}

/// Top-level directories a dynamically linked program needs. Merged-usr systems expose
/// most of these as symlinks into `/usr`, which we recreate rather than bind.
const SYSTEM_DIRS: [&str; 6] = ["usr", "bin", "sbin", "lib", "lib32", "lib64"];

impl Bubblewrap {
    pub fn with_binary(path: impl Into<PathBuf>) -> Self {
        Self { bwrap: path.into() }
    }

    /// Find `bwrap` on `PATH`. Always `None` off Linux.
    pub fn detect() -> Option<Self> {
        if !cfg!(target_os = "linux") {
            return None;
        }
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .map(|d| d.join("bwrap"))
            .find(|p| is_executable(p))
            .map(Self::with_binary)
    }

    /// Installed is not enough: unprivileged user namespaces can be disabled by the kernel
    /// or an LSM. Actually run something.
    pub fn is_functional(&self) -> bool {
        let spec = SandboxSpec::new("/usr/bin/true");
        let Ok(mut cmd) = self.command(&spec) else { return false };
        let limits = RunLimits {
            timeout: Duration::from_secs(5),
            max_output: 4096,
        };
        run(&mut cmd, limits).is_ok_and(|o| o.status.is_some_and(|s| s.success()))
    }
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

impl Sandbox for Bubblewrap {
    fn name(&self) -> &'static str {
        "bubblewrap"
    }

    fn is_isolating(&self) -> bool {
        true
    }

    fn command(&self, spec: &SandboxSpec) -> Result<Command> {
        spec.validate()?;
        let mut c = Command::new(&self.bwrap);
        c.args([
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--cap-drop",
            "ALL",
            "--clearenv",
        ]);
        if spec.network {
            c.arg("--share-net");
        }
        for name in SYSTEM_DIRS {
            let p = Path::new("/").join(name);
            match std::fs::symlink_metadata(&p) {
                Ok(m) if m.file_type().is_symlink() => {
                    if let Ok(target) = std::fs::read_link(&p) {
                        c.arg("--symlink").arg(target).arg(&p);
                    }
                }
                Ok(m) if m.is_dir() => {
                    c.arg("--ro-bind").arg(&p).arg(&p);
                }
                _ => {}
            }
        }
        c.args([
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
        ]);
        for (k, v) in &spec.env {
            c.args(["--setenv", k, v]);
        }
        for p in &spec.read_only {
            c.arg("--ro-bind").arg(p).arg(p);
        }
        for p in &spec.read_write {
            c.arg("--bind").arg(p).arg(p);
        }
        if let Some(cwd) = &spec.cwd {
            c.arg("--chdir").arg(cwd);
        }
        c.arg("--").arg(&spec.program).args(&spec.args);
        Ok(c)
    }
}

/// Pick a backend. When isolation is required and nothing works, fail closed.
pub fn select_sandbox(isolation_required: bool) -> Result<Box<dyn Sandbox>> {
    if !isolation_required {
        tracing::warn!("sandboxing disabled by settings; untrusted content will run unisolated");
        return Ok(Box::new(Unsandboxed));
    }
    match Bubblewrap::detect().filter(Bubblewrap::is_functional) {
        Some(b) => Ok(Box::new(b)),
        None => Err(Error::SandboxUnavailable),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RunLimits {
    pub timeout: Duration,
    /// Per stream. Anything beyond this is discarded and `truncated` is set.
    pub max_output: usize,
}

impl Default for RunLimits {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(10),
            max_output: 4 * 1024 * 1024,
        }
    }
}

#[derive(Debug)]
pub struct RunOutput {
    /// `None` if the child was killed for exceeding the timeout.
    pub status: Option<ExitStatus>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
    pub truncated: bool,
}

/// Output collected by a reader thread. Shared so it can be read without joining the thread.
#[derive(Default)]
struct Capture {
    data: Mutex<Vec<u8>>,
    truncated: AtomicBool,
}

fn spawn_reader(mut r: impl Read + Send + 'static, max: usize) -> (Arc<Capture>, thread::JoinHandle<()>) {
    let cap = Arc::new(Capture::default());
    let shared = Arc::clone(&cap);
    let handle = thread::spawn(move || {
        let mut buf = [0u8; 8192];
        // Keep draining past the cap so the child never blocks on a full pipe.
        while let Ok(n) = r.read(&mut buf) {
            if n == 0 {
                break;
            }
            let Ok(mut data) = shared.data.lock() else { break };
            let room = max.saturating_sub(data.len());
            data.extend_from_slice(&buf[..n.min(room)]);
            if n > room {
                shared.truncated.store(true, Ordering::Relaxed);
            }
        }
    });
    (cap, handle)
}

fn take(cap: &Capture) -> Vec<u8> {
    cap.data.lock().map(|mut d| std::mem::take(&mut *d)).unwrap_or_default()
}

/// Run to completion under a deadline and an output cap. stdin is closed.
///
/// A descendant that outlives the child and keeps its pipes open cannot hang the caller:
/// readers get until the deadline (or a short grace after a kill), then are detached and
/// the run is reported as `timed_out`.
pub fn run(cmd: &mut Command, limits: RunLimits) -> Result<RunOutput> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let mut readers = Vec::new();
    let out = child.stdout.take().map(|s| spawn_reader(s, limits.max_output));
    let err = child.stderr.take().map(|s| spawn_reader(s, limits.max_output));
    readers.extend(out.iter().chain(err.iter()).map(|(_, h)| h));

    let deadline = Instant::now() + limits.timeout;
    let (status, mut timed_out) = loop {
        if let Some(s) = child.try_wait()? {
            break (Some(s), false);
        }
        if Instant::now() >= deadline {
            // Best effort; the child may have exited in the gap.
            let _ = child.kill();
            let _ = child.wait();
            break (None, true);
        }
        thread::sleep(Duration::from_millis(5));
    };

    let reader_deadline = if timed_out {
        Instant::now() + Duration::from_millis(100)
    } else {
        deadline
    };
    while readers.iter().any(|h| !h.is_finished()) {
        if Instant::now() >= reader_deadline {
            timed_out = true;
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }

    let mut truncated = false;
    let mut collect = |c: Option<(Arc<Capture>, thread::JoinHandle<()>)>| {
        c.map(|(cap, _)| {
            truncated |= cap.truncated.load(Ordering::Relaxed);
            take(&cap)
        })
        .unwrap_or_default()
    };
    let stdout = collect(out);
    let stderr = collect(err);
    Ok(RunOutput {
        status,
        stdout,
        stderr,
        timed_out,
        truncated,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn args_of(c: &Command) -> Vec<String> {
        c.get_args().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn spec_validation() {
        assert!(SandboxSpec::new("relative").validate().is_err());
        assert!(SandboxSpec::new("/bin/x").read_only("rel").validate().is_err());
        assert!(SandboxSpec::new("/bin/x").read_only("/").validate().is_err());
        assert!(SandboxSpec::new("/bin/x").read_only("/a/../etc").validate().is_err());
        let mut s = SandboxSpec::new("/bin/x");
        s.env.push(("A=B".into(), "v".into()));
        assert!(s.validate().is_err());
        assert!(SandboxSpec::new("/bin/x").read_only("/tmp/file").validate().is_ok());
    }

    #[test]
    fn bwrap_argv_is_locked_down_by_default() {
        let bw = Bubblewrap::with_binary("/usr/bin/bwrap");
        let spec = SandboxSpec::new("/usr/bin/cat")
            .arg("/tmp/in.txt")
            .read_only("/tmp/in.txt");
        let args = args_of(&bw.command(&spec).unwrap());
        for flag in ["--unshare-all", "--die-with-parent", "--new-session", "--clearenv"] {
            assert!(args.iter().any(|a| a == flag), "missing {flag}");
        }
        assert!(
            !args.iter().any(|a| a == "--share-net"),
            "network must be off by default"
        );
        let sep = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(&args[sep + 1..], ["/usr/bin/cat", "/tmp/in.txt"]);
        assert!(args
            .windows(3)
            .any(|w| w == ["--ro-bind", "/tmp/in.txt", "/tmp/in.txt"]));
    }

    #[test]
    fn network_is_opt_in() {
        let bw = Bubblewrap::with_binary("/usr/bin/bwrap");
        let mut spec = SandboxSpec::new("/usr/bin/true");
        spec.network = true;
        assert!(args_of(&bw.command(&spec).unwrap()).iter().any(|a| a == "--share-net"));
    }

    #[test]
    fn invalid_spec_is_refused_by_every_backend() {
        let bad = SandboxSpec::new("nope");
        assert!(Bubblewrap::with_binary("/usr/bin/bwrap").command(&bad).is_err());
        assert!(Unsandboxed.command(&bad).is_err());
    }

    #[test]
    fn opt_out_is_explicit_and_flagged() {
        let s = select_sandbox(false).unwrap();
        assert!(!s.is_isolating());
    }

    #[cfg(unix)]
    #[test]
    fn run_enforces_timeout_and_output_cap() {
        let mut sleeper = Command::new("sh");
        sleeper.args(["-c", "sleep 30"]);
        let t = Instant::now();
        let out = run(
            &mut sleeper,
            RunLimits {
                timeout: Duration::from_millis(100),
                max_output: 16,
            },
        )
        .unwrap();
        assert!(out.timed_out && out.status.is_none());
        assert!(t.elapsed() < Duration::from_secs(5));

        let mut flood = Command::new("sh");
        flood.args(["-c", "yes | head -c 100000"]);
        let out = run(
            &mut flood,
            RunLimits {
                timeout: Duration::from_secs(10),
                max_output: 1000,
            },
        )
        .unwrap();
        assert_eq!(out.stdout.len(), 1000);
        assert!(out.truncated && !out.timed_out);
    }

    /// Real isolation check. Skips where bubblewrap is absent or user namespaces are blocked.
    #[cfg(target_os = "linux")]
    #[test]
    fn bubblewrap_really_isolates() {
        let Some(bw) = Bubblewrap::detect().filter(Bubblewrap::is_functional) else {
            eprintln!("skipped: no functional bubblewrap");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("in.txt");
        std::fs::write(&input, b"visible").unwrap();
        let secret = dir.path().join("secret.txt");
        std::fs::write(&secret, b"hidden").unwrap();
        let limits = RunLimits {
            timeout: Duration::from_secs(10),
            max_output: 4096,
        };

        // The exposed file is readable.
        let spec = SandboxSpec::new("/usr/bin/cat")
            .arg(input.as_os_str())
            .read_only(&input);
        let out = run(&mut bw.command(&spec).unwrap(), limits).unwrap();
        assert_eq!(out.stdout, b"visible");

        // A sibling file that was not exposed is not there.
        let spec = SandboxSpec::new("/usr/bin/cat")
            .arg(secret.as_os_str())
            .read_only(&input);
        let out = run(&mut bw.command(&spec).unwrap(), limits).unwrap();
        assert!(!out.status.unwrap().success());
        assert!(out.stdout.is_empty());

        // Host environment does not leak in.
        let spec = SandboxSpec::new("/usr/bin/env");
        let out = run(&mut bw.command(&spec).unwrap(), limits).unwrap();
        let env = String::from_utf8_lossy(&out.stdout);
        assert!(!env.contains("HOME=") && !env.contains("USER="), "leaked: {env}");

        // Read-only means read-only: the bound file cannot be modified, and nothing reaches the host.
        let spec = SandboxSpec::new("/usr/bin/touch")
            .arg(input.as_os_str())
            .read_only(&input);
        let out = run(&mut bw.command(&spec).unwrap(), limits).unwrap();
        assert!(!out.status.unwrap().success());
        let spec = SandboxSpec::new("/usr/bin/touch")
            .arg(dir.path().join("x").as_os_str())
            .read_only(&input);
        run(&mut bw.command(&spec).unwrap(), limits).unwrap();
        assert!(!dir.path().join("x").exists(), "sandbox writes must not reach the host");
    }
}
