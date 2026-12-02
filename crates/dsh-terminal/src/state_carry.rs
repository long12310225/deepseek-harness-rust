//! A persistent-shell emulation without a pty.
//!
//! Each submitted command runs in a fresh `bash -c`, wrapped so the shell
//! resumes its carried working directory and exported environment and then
//! persists whatever the command changed. That preserves exactly the state the
//! model-facing contract promises ("the current directory and exported
//! environment variables persist across calls"); functions, aliases, and
//! non-exported shell variables do not survive, which is the documented
//! degradation relative to the pty backend.
//!
//! This backend is the fallback where no interactive terminal can serve the
//! persistent shell (a Windows host with no ConPTY-capable pty or no interactive
//! `bash`), and it is registered on every platform as `pipe` so the persistent
//! tool's behavior is testable without terminal hardware.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio_util::sync::CancellationToken;

use crate::scrollback::Scrollback;
use crate::{
    TerminalBackend, TerminalBackendSession, TerminalError, TerminalReadRequest,
    TerminalReadResult, TerminalSessionStatus, TerminalSpawnSpec,
};

/// Default retained scrollback per session.
pub const DEFAULT_SCROLLBACK_BYTES: usize = 2 * 1024 * 1024;

struct CarryState {
    scrollback: Mutex<Scrollback>,
    status: Mutex<TerminalSessionStatus>,
    cwd: Mutex<PathBuf>,
    /// The environment this session's commands start from: the harness
    /// process's own environment plus the spawn request's entries.
    base_env: BTreeMap<String, String>,
    /// Exported entries carried from the previous command.
    exports: Mutex<BTreeMap<String, String>>,
    /// State files as this process reads them.
    cwd_file: PathBuf,
    env_file: PathBuf,
    /// The same files as the shell script addresses them (WSL paths on
    /// Windows, identical paths elsewhere).
    script_cwd_file: String,
    script_env_file: String,
    kill: Mutex<CancellationToken>,
    closed: AtomicBool,
    /// Whether a submitted command's process is still running.
    busy: AtomicBool,
}

/// Variables a command's environment must never push back into the launcher:
/// the WSL interop entries belong to one running interop session, and the
/// shell-managed ones are re-derived by `cd` and the shell itself.
const NON_CARRIED: &[&str] = &[
    "WSL_INTEROP",
    "WSL_DISTRO_NAME",
    "WSLENV",
    "WSL_ROOTFS",
    "WSL_VERSION",
    "PWD",
    "OLDPWD",
    "SHLVL",
    "_",
];

/// A backend keeping one logical shell per session, carried across calls.
pub struct StateCarryBackend {
    name: String,
    scrollback_bytes: usize,
}

impl StateCarryBackend {
    /// Build the backend under an explicit terminal-backend name.
    #[must_use]
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            scrollback_bytes: DEFAULT_SCROLLBACK_BYTES,
        }
    }

    /// Override the retained scrollback budget.
    #[must_use]
    pub fn with_scrollback_bytes(mut self, bytes: usize) -> Self {
        self.scrollback_bytes = bytes.max(1);
        self
    }
}

impl TerminalBackend for StateCarryBackend {
    fn backend_type(&self) -> &str {
        &self.name
    }

    fn spawn(
        &self,
        spec: &TerminalSpawnSpec,
        signal: &CancellationToken,
    ) -> Result<Arc<dyn TerminalBackendSession>, TerminalError> {
        if signal.is_cancelled() {
            return Err(TerminalError::new(
                "PTY_SPAWN_CANCELLED",
                "terminal spawn cancelled before allocation",
            ));
        }
        if !spec.cwd.is_dir() {
            return Err(TerminalError::new(
                "PTY_SPAWN_FAILED",
                format!("cannot start the shell in {}", spec.cwd.display()),
            ));
        }
        let state_dir = std::env::temp_dir().join(format!(
            "dsh-shell-state-{}-{}",
            std::process::id(),
            uuid_simple()
        ));
        std::fs::create_dir_all(&state_dir).map_err(|error| {
            TerminalError::new(
                "PTY_SPAWN_FAILED",
                format!("cannot prepare the shell state directory: {error}"),
            )
        })?;
        let mut env = std::env::vars().collect::<BTreeMap<_, _>>();
        for (key, value) in &spec.env {
            env.insert(key.clone(), value.clone());
        }
        let cwd_file = state_dir.join("cwd");
        let env_file = state_dir.join("env");
        Ok(Arc::new(CarrySession {
            state: Arc::new(CarryState {
                scrollback: Mutex::new(Scrollback::new(self.scrollback_bytes)),
                status: Mutex::new(TerminalSessionStatus::Running),
                cwd: Mutex::new(spec.cwd.clone()),
                base_env: env,
                exports: Mutex::new(BTreeMap::new()),
                script_cwd_file: shell_path(&cwd_file),
                script_env_file: shell_path(&env_file),
                cwd_file,
                env_file,
                kill: Mutex::new(CancellationToken::new()),
                closed: AtomicBool::new(false),
                busy: AtomicBool::new(false),
            }),
        }))
    }
}

fn uuid_simple() -> String {
    // A dependency-free unique-enough suffix: nanosecond time plus a counter.
    use std::sync::atomic::AtomicU64;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{now:x}{count:x}")
}

struct CarrySession {
    state: Arc<CarryState>,
}

impl CarrySession {
    fn run(&self, script: String) {
        let state = self.state.clone();
        let kill = match state.kill.lock() {
            Ok(token) => token.clone(),
            Err(_) => return,
        };
        if kill.is_cancelled() {
            return;
        }
        state.busy.store(true, Ordering::Release);
        let cwd = state
            .cwd
            .lock()
            .map(|cwd| cwd.clone())
            .unwrap_or_else(|_| PathBuf::from("."));
        let env = carried_environment(&state);
        let export_lines = export_lines(&state);
        let cwd_file = state.script_cwd_file.clone();
        let env_file = state.script_env_file.clone();
        let text = format!(
            // `exec 2>&1` merges the streams at the process level, so a
            // command's stderr keeps its position relative to stdout instead of
            // racing a second pump. A terminal merges them the same way.
            // The carried exports are also written into the script: the host's
            // WSL launcher does not forward this process's environment into the
            // distro, so an explicit `export` is what makes the state visible.
            "exec 2>&1\ncd {} 2>/dev/null || :\n{export_lines}\n{}\n__dsh_carry_status=$?\n{{ printf '%s' \"$PWD\" > {}; compgen -e | while IFS= read -r __dsh_name; do printf '%s=%s\\0' \"$__dsh_name\" \"${{!__dsh_name}}\"; done > {}; }} >/dev/null 2>&1\nexit $__dsh_carry_status\n",
            quote_shell_path(&cwd),
            script,
            quote_path_str(&cwd_file),
            quote_path_str(&env_file),
        );
        tokio::spawn(async move {
            let (program, args) = dsh_subprocess::bash_invocation(&text);
            let mut command = tokio::process::Command::new(program);
            command
                .args(&args)
                .current_dir(&cwd)
                .env_clear()
                .envs(&env)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            let mut child = match command.spawn() {
                Ok(child) => child,
                Err(error) => {
                    state.busy.store(false, Ordering::Release);
                    push(&state, &format!("bash: cannot start the shell: {error}\n"));
                    mark_exited(&state, None);
                    return;
                }
            };
            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let out_state = state.clone();
            let out_pump = stdout.map(|stream| tokio::spawn(pump(stream, out_state)));
            let err_state = state.clone();
            let err_pump = stderr.map(|stream| tokio::spawn(pump(stream, err_state)));
            let status = tokio::select! {
                status = child.wait() => status,
                () = kill.cancelled() => {
                    let _ = child.start_kill();
                    child.wait().await
                }
            };
            if let Some(pump) = out_pump {
                let _ = pump.await;
            }
            if let Some(pump) = err_pump {
                let _ = pump.await;
            }
            let code = status.ok().and_then(|status| status.code());
            persist(&state);
            state.busy.store(false, Ordering::Release);
            if state.closed.load(Ordering::Acquire) {
                mark_exited(&state, code);
                return;
            }
            // The persistent tool's wrapper always ends by printing its end
            // marker, so a nonzero process status means the command itself
            // ended the shell (an `exit`).
            match code {
                Some(0) | None => {}
                Some(code) => mark_exited(&state, Some(code)),
            }
        });
    }
}

fn push(state: &Arc<CarryState>, text: &str) {
    if let Ok(mut scrollback) = state.scrollback.lock() {
        scrollback.push(text);
    }
}

async fn pump<R>(mut stream: R, state: Arc<CarryState>)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    use tokio::io::AsyncReadExt;
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                let text = String::from_utf8_lossy(&chunk[..count]).into_owned();
                push(&state, &text);
            }
        }
    }
}

fn carried_environment(state: &Arc<CarryState>) -> BTreeMap<String, String> {
    let mut env = state.base_env.clone();
    for (key, value) in carried_exports(state) {
        env.insert(key, value);
    }
    env
}

fn carried_exports(state: &Arc<CarryState>) -> BTreeMap<String, String> {
    let Ok(exports) = state.exports.lock() else {
        return BTreeMap::new();
    };
    exports
        .iter()
        .filter(|(key, _)| !NON_CARRIED.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// `export NAME='value'` lines restoring the carried environment inside the
/// shell, since the host launcher does not forward this process's environment.
fn export_lines(state: &Arc<CarryState>) -> String {
    let mut lines = String::new();
    for (key, value) in carried_exports(state) {
        // Names come from the shell's own `compgen -e`, so they are already
        // valid identifiers; the value is quoted for the shell.
        lines.push_str(&format!("export {key}={}\n", quote_path_str(&value)));
    }
    lines
}

fn persist(state: &Arc<CarryState>) {
    if let Ok(cwd) = std::fs::read_to_string(&state.cwd_file) {
        let raw = PathBuf::from(cwd.trim_end_matches(['\r', '\n']));
        let cwd = from_shell_path(&raw);
        if cwd.is_dir() {
            if let Ok(mut slot) = state.cwd.lock() {
                *slot = cwd;
            }
        }
    }
    if let Ok(raw) = std::fs::read(&state.env_file) {
        let mut exports = BTreeMap::new();
        for entry in raw.split(|byte| *byte == 0) {
            if entry.is_empty() {
                continue;
            }
            let text = String::from_utf8_lossy(entry);
            if let Some((name, value)) = text.split_once('=') {
                if NON_CARRIED.contains(&name) {
                    continue;
                }
                exports.insert(name.to_owned(), value.to_owned());
            }
        }
        if !exports.is_empty() {
            if let Ok(mut slot) = state.exports.lock() {
                *slot = exports;
            }
        }
    }
}

impl TerminalBackendSession for CarrySession {
    fn write(&self, text: &str, submit: bool) -> Result<(), TerminalError> {
        if self.status().is_exited() {
            return Err(TerminalError::new(
                "PTY_SESSION_EXITED",
                "the terminal session already exited",
            ));
        }
        if !submit || text.is_empty() {
            // A re-poll of an already-submitted command needs no new process.
            return Ok(());
        }
        // A fresh kill token per command: `close` cancels the running one.
        if let Ok(mut token) = self.state.kill.lock() {
            *token = CancellationToken::new();
        }
        self.run(text.to_owned());
        Ok(())
    }

    fn read(&self, request: TerminalReadRequest) -> TerminalReadResult {
        let Ok(scrollback) = self.state.scrollback.lock() else {
            return TerminalReadResult::default();
        };
        let (text, total_lines, line_begin, line_end) =
            scrollback.read(request.offset, request.count.max(1));
        TerminalReadResult {
            text,
            total_lines,
            line_begin,
            line_end,
            truncated: scrollback.truncated(),
        }
    }

    fn status(&self) -> TerminalSessionStatus {
        self.state
            .status
            .lock()
            .map_or(TerminalSessionStatus::Running, |status| status.clone())
    }

    fn busy(&self) -> bool {
        self.state.busy.load(Ordering::Acquire)
    }

    fn total_bytes(&self) -> u64 {
        self.state
            .scrollback
            .lock()
            .map_or(0, |scrollback| scrollback.total_bytes())
    }

    fn text_since(&self, from_byte: u64) -> String {
        self.state.scrollback.lock().map_or_else(
            |_| String::new(),
            |scrollback| scrollback.text_since(from_byte),
        )
    }

    fn close(&self, _reason: &str) {
        self.state.closed.store(true, Ordering::Release);
        if let Ok(token) = self.state.kill.lock() {
            token.cancel();
        }
        if let Ok(mut status) = self.state.status.lock() {
            if !status.is_exited() {
                *status = TerminalSessionStatus::Exited {
                    exit_code: None,
                    signal: None,
                };
            }
        }
    }
}

fn mark_exited(state: &Arc<CarryState>, code: Option<i32>) {
    if let Ok(mut status) = state.status.lock() {
        if !status.is_exited() {
            *status = TerminalSessionStatus::Exited {
                exit_code: code,
                signal: None,
            };
        }
    }
}

fn quote_path_str(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The path as the shell sees it: WSL mounts Windows drives under `/mnt/<d>`,
/// so a Windows path must be translated before it can appear in a script.
fn shell_path(path: &std::path::Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    {
        let bytes = text.as_bytes();
        if bytes.len() > 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
            let drive = (bytes[0] as char).to_ascii_lowercase();
            let rest = &text[2..];
            return format!("/mnt/{drive}{rest}");
        }
    }
    text
}

fn quote_shell_path(path: &std::path::Path) -> String {
    quote_path_str(&shell_path(path))
}

/// Translate a `/mnt/<drive>/…` path back to its Windows form. Other paths are
/// returned unchanged.
fn from_shell_path(path: &std::path::Path) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        let rest = text.strip_prefix("/mnt/");
        if let Some(rest) = rest {
            let bytes = rest.as_bytes();
            if bytes.len() >= 2 && bytes[1] == b'/' && bytes[0].is_ascii_alphabetic() {
                let drive = (bytes[0] as char).to_ascii_uppercase();
                let tail = rest[1..].replace('/', "\\");
                return PathBuf::from(format!("{drive}:{tail}"));
            }
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_is_shell_safe() {
        let quoted = quote_path_str(&shell_path(std::path::Path::new("C:\\a b\\it's")));
        #[cfg(windows)]
        assert_eq!(quoted, "'/mnt/c/a b/it'\\''s'");
        #[cfg(not(windows))]
        assert_eq!(quoted, "'C:/a b/it'\\''s'");
    }
}
