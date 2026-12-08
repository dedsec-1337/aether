//! Host side: launch the helper inside the sandbox and treat its answer as untrusted.

use std::path::Path;
use std::time::Duration;

use aether_platform::sandbox::{run, RunLimits, Sandbox, SandboxSpec};

use crate::generate::Reply;
use crate::model::{Preview, PreviewError};

/// First argument the helper executable is started with; followed by the file path.
pub const HELPER_ARG: &str = "__preview";

const HELPER_LIMITS: RunLimits = RunLimits {
    timeout: Duration::from_secs(10),
    max_output: 1024 * 1024,
};

/// Preview `file` by running `helper_exe` under `sandbox`. The child sees the helper binary and
/// the one file, read-only, with no network and no inherited environment.
pub fn preview_sandboxed(sandbox: &dyn Sandbox, helper_exe: &Path, file: &Path) -> Result<Preview, PreviewError> {
    let at = |p: &Path| {
        let name = crate::sanitize(&p.display().to_string());
        move |e: std::io::Error| PreviewError::Io(format!("{name}: {e}"))
    };
    // Resolve symlinks so the path we expose is the real file.
    let file = file.canonicalize().map_err(at(file))?;
    let exe = helper_exe.canonicalize().map_err(at(helper_exe))?;
    let spec = SandboxSpec::new(&exe)
        .arg(HELPER_ARG)
        .arg(&file)
        .read_only(&exe)
        .read_only(&file);
    let mut spec = spec;
    spec.env.push(("RUST_BACKTRACE".into(), "0".into()));

    let out = run(&mut sandbox.command(&spec)?, HELPER_LIMITS)?;
    if out.timed_out {
        return Err(PreviewError::TimedOut);
    }
    if out.truncated {
        return Err(PreviewError::TooMuchOutput);
    }
    let reply: Reply = serde_json::from_slice(&out.stdout).map_err(|e| {
        let stderr = String::from_utf8_lossy(&out.stderr);
        match out.status {
            Some(s) if !s.success() => PreviewError::HelperFailed(format!("{s}: {}", crate::sanitize(stderr.trim()))),
            _ => PreviewError::Malformed(e.to_string()),
        }
    })?;
    match reply {
        Reply::Ok(p) => Ok(p.sanitized()),
        Reply::Err(m) => Err(PreviewError::HelperFailed(crate::sanitize(&m))),
    }
}
