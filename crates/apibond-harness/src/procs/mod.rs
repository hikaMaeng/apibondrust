//! Child processes: start, stop gracefully (Ctrl-C), kill, wait for a port.
//!
//! A graceful stop on Windows is a console Ctrl-C: the child is started in a
//! console of its own (`CREATE_NEW_CONSOLE`), and a short PowerShell helper
//! attaches to that console and raises `CTRL_C_EVENT` there, so only that
//! child receives it. Elsewhere it is `kill -INT`.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A child killed when dropped (unless it already exited).
pub struct Proc {
    pub child: Child,
}

impl Drop for Proc {
    fn drop(&mut self) {
        self.kill();
    }
}

impl Proc {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Hard kill (a crash) of the process and its children.
    pub fn kill(&mut self) {
        if let Ok(Some(_)) = self.child.try_wait() {
            return;
        }
        #[cfg(windows)]
        let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &self.pid().to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Ctrl-C, then waits up to `within` for the exit; returns the exit code.
    pub fn interrupt(&mut self, within: Duration) -> Option<i32> {
        ctrl_c(self.pid());
        let started = Instant::now();
        while started.elapsed() < within {
            if let Ok(Some(status)) = self.child.try_wait() {
                return status.code();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }
}

/// Starts `program` with `args`, stdout and stderr appended to `log`, in a console of its own.
pub fn start(name: &str, program: &Path, args: &[&str], env: &[(&str, &str)], log: &Path) -> Proc {
    let out = std::fs::OpenOptions::new().create(true).append(true).open(log).expect("log file");
    let err = out.try_clone().expect("log file");
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(out).stderr(err);
    for (k, v) in env {
        command.env(k, v);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        command.creation_flags(CREATE_NEW_CONSOLE);
    }
    let child = command.spawn().unwrap_or_else(|e| panic!("cannot start {name} ({}): {e}", program.display()));
    Proc { child }
}

/// The launcher a Ctrl-C-stoppable child runs under on Windows.
///
/// A parent that ignores Ctrl-C (`SetConsoleCtrlHandler(NULL, TRUE)`, as
/// MSYS shells do) passes that to every child: `CTRL_C_EVENT` then reaches
/// no handler and the child never stops gracefully. The launcher clears the
/// inherited flag in its own console and starts the program there, so the
/// program inherits a console that delivers Ctrl-C. Its exit code is the
/// program's.
#[cfg(windows)]
const LAUNCHER: &str = r#"param([string]$exe, [string]$arg)
$s=@'
using System; using System.Runtime.InteropServices;
public static class L { [DllImport("kernel32.dll")] public static extern bool SetConsoleCtrlHandler(IntPtr h, bool add); }
'@
Add-Type $s
[L]::SetConsoleCtrlHandler([IntPtr]::Zero, $false) | Out-Null
$p = Start-Process -FilePath $exe -ArgumentList $arg -NoNewWindow -PassThru
$p.WaitForExit()
exit $p.ExitCode
"#;

/// [`start`], for a program that must stop gracefully on [`Proc::interrupt`].
pub fn start_interruptible(name: &str, program: &Path, arg: &str, log: &Path) -> Proc {
    #[cfg(windows)]
    {
        let launcher = log.with_extension("launch.ps1");
        std::fs::write(&launcher, LAUNCHER).expect("launcher");
        let program = program.to_string_lossy().into_owned();
        let launcher = launcher.to_string_lossy().into_owned();
        start(name, Path::new("powershell"), &["-NoProfile", "-NonInteractive", "-File", &launcher, "-exe", &program, "-arg", arg], &[], log)
    }
    #[cfg(not(windows))]
    start(name, program, &[arg], &[], log)
}

#[cfg(windows)]
fn ctrl_c(pid: u32) {
    let script = format!(
        r#"$s=@'
using System; using System.Runtime.InteropServices;
public static class C {{
 [DllImport("kernel32.dll")] public static extern bool FreeConsole();
 [DllImport("kernel32.dll")] public static extern bool AttachConsole(uint p);
 [DllImport("kernel32.dll")] public static extern bool SetConsoleCtrlHandler(IntPtr h, bool add);
 [DllImport("kernel32.dll")] public static extern bool GenerateConsoleCtrlEvent(uint e, uint g);
}}
'@
Add-Type $s
[C]::FreeConsole() | Out-Null
if (-not [C]::AttachConsole({pid})) {{ exit 2 }}
[C]::SetConsoleCtrlHandler([IntPtr]::Zero, $true) | Out-Null
[C]::GenerateConsoleCtrlEvent(0, 0) | Out-Null
exit 0"#
    );
    let _ = Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

#[cfg(not(windows))]
fn ctrl_c(pid: u32) {
    let _ = Command::new("kill").args(["-INT", &pid.to_string()]).status();
}

/// A free loopback port (bound and released).
pub fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("loopback");
    listener.local_addr().expect("bound").port()
}

/// Waits until `address` accepts TCP connections.
pub async fn wait_port(address: &str, within: Duration) -> bool {
    let started = Instant::now();
    while started.elapsed() < within {
        if tokio::net::TcpStream::connect(address).await.is_ok() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

/// SHA-256 of a file (the binaries that ran).
pub fn sha256(path: &Path) -> String {
    let bytes = std::fs::read(path).unwrap_or_default();
    Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Working set and CPU of processes, read from the OS (Windows: PowerShell).
pub fn process_memory(pids: &[u32]) -> serde_json::Value {
    let mut rows = Vec::new();
    for pid in pids {
        #[cfg(windows)]
        {
            let script = format!(
                "$p=Get-Process -Id {pid}; [PSCustomObject]@{{pid={pid};working_set_bytes=$p.WorkingSet64;peak_working_set_bytes=$p.PeakWorkingSet64;cpu_seconds=$p.CPU}} | ConvertTo-Json -Compress"
            );
            if let Ok(output) = Command::new("powershell").args(["-NoProfile", "-Command", &script]).output() {
                rows.push(serde_json::from_slice(&output.stdout).unwrap_or(serde_json::Value::Null));
            }
        }
        #[cfg(not(windows))]
        rows.push(serde_json::json!({ "pid": pid }));
    }
    serde_json::Value::Array(rows)
}

pub fn exe(dir: &Path, name: &str) -> PathBuf {
    dir.join(if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() })
}
