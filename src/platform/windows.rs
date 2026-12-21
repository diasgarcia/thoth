use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const DETACHED_FLAGS: u32 = 0x0000_0200 | 0x0000_0008 | CREATE_NO_WINDOW;

const CP_UTF8: u32 = 65_001;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetConsoleProcessList(lpdw_process_list: *mut u32, dw_process_count: u32) -> u32;
    fn GetConsoleCP() -> u32;
    fn GetConsoleOutputCP() -> u32;
    fn SetConsoleCP(w_code_page_id: u32) -> i32;
    fn SetConsoleOutputCP(w_code_page_id: u32) -> i32;
}

pub struct Utf8ConsoleGuard {
    prev_in: u32,
    prev_out: u32,
}

impl Drop for Utf8ConsoleGuard {
    fn drop(&mut self) {
        // SAFETY: Restoring previously queried console code pages on exit.
        unsafe {
            if self.prev_in != 0 && self.prev_in != CP_UTF8 {
                let _ = SetConsoleCP(self.prev_in);
            }
            if self.prev_out != 0 && self.prev_out != CP_UTF8 {
                let _ = SetConsoleOutputCP(self.prev_out);
            }
        }
    }
}

pub fn enable_utf8_console() -> Utf8ConsoleGuard {
    // SAFETY: Standard Win32 kernel32 console code page getters/setters.
    unsafe {
        let prev_in = GetConsoleCP();
        let prev_out = GetConsoleOutputCP();
        if prev_in != 0 && prev_in != CP_UTF8 {
            let _ = SetConsoleCP(CP_UTF8);
        }
        if prev_out != 0 && prev_out != CP_UTF8 {
            let _ = SetConsoleOutputCP(CP_UTF8);
        }
        Utf8ConsoleGuard { prev_in, prev_out }
    }
}

pub fn is_own_console_window() -> bool {
    let mut pids = [0u32; 2];
    // SAFETY: `pids` is a valid stack buffer of length 2 for `GetConsoleProcessList`.
    let count = unsafe { GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) };
    count == 1
}

pub fn configure_background_cmd(cmd: &mut Command) {
    cmd.creation_flags(CREATE_NO_WINDOW);
}

pub fn configure_detached_daemon_cmd(cmd: &mut Command) {
    cmd.creation_flags(DETACHED_FLAGS);
}

pub fn set_executable_permission(_path: &Path) {}

pub fn configure_shared_lib_env(_cmd: &mut Command, _lib_dir: &Path) {}

pub fn is_process_alive(pid: u32) -> bool {
    let output = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match output {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout);
            text.contains(&format!("\"{pid}\""))
        }
        Err(_) => false,
    }
}

pub fn kill_process_tree(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

pub fn schedule_deferred_removal(path: &Path) {
    let script = concat!(
        "Start-Sleep -Milliseconds 600; ",
        "for ($i = 0; $i -lt 15; $i++) { ",
        "  if (-not (Test-Path -LiteralPath $env:THOTH_CLEANUP_TARGET)) { break }; ",
        "  Remove-Item -LiteralPath $env:THOTH_CLEANUP_TARGET -Recurse -Force -ErrorAction SilentlyContinue; ",
        "  Start-Sleep -Milliseconds 400 ",
        "}"
    );
    let _ = Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", script])
        .env("THOTH_CLEANUP_TARGET", path.as_os_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_FLAGS)
        .spawn();
}

pub fn stop_processes_under_root(tools_root: &Path) {
    if !tools_root.exists() {
        return;
    }
    let self_pid = std::process::id().to_string();
    let script = concat!(
        "$root = $env:THOTH_TOOLS_ROOT.TrimEnd('\\') + '\\'; ",
        "$self = [int]$env:THOTH_SELF_PID; ",
        "Get-Process -ErrorAction SilentlyContinue | ",
        "  Where-Object { $_.Id -ne $self -and $_.Id -ne $PID -and $_.Path -and $_.Path.StartsWith($root, [System.StringComparison]::OrdinalIgnoreCase) } | ",
        "  ForEach-Object { Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue }"
    );
    let _ = Command::new("powershell")
        .args(["-NoProfile", "-Command", script])
        .env("THOTH_TOOLS_ROOT", tools_root.as_os_str())
        .env("THOTH_SELF_PID", &self_pid)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}
