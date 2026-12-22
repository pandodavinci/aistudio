//! Start worker processes in their own group and kill whole trees, on Linux and Windows.

use std::time::Duration;
use tokio::process::{Child, Command};

/// For `creation_flags` on Windows: a console program started by the app opens no window.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Put the child in its own process group (Unix) / without a console window (Windows).
/// Required: the Flash engine `killpg`s its own group when its parent dies.
pub fn isolate(cmd: &mut Command) {
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
}

/// Windows: the child, and all it starts, end when this process does, however it ends (a crash runs no
/// `Drop`). They join a job object whose only handle is ours: Windows closes it with us, and that kills
/// the job. On Unix the engine watches its parent itself.
#[cfg(windows)]
fn end_with_us(child: &Child) {
    use std::sync::OnceLock;
    use windows_sys::Win32::System::JobObjects::*;
    // The handle as a number: a pointer can't be shared between threads. 0: there is no job.
    static JOB: OnceLock<usize> = OnceLock::new();
    let job = *JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = size_of_val(&limits) as u32;
        if job.is_null() || SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size) == 0 {
            tracing::warn!("no job object: {}", std::io::Error::last_os_error());
            return 0;
        }
        job as usize
    });
    let Some(process) = child.raw_handle().filter(|_| job != 0) else { return };
    if unsafe { AssignProcessToJobObject(job as _, process as _) } == 0 {
        tracing::warn!("process {:?} is not in the job object: {}", child.id(), std::io::Error::last_os_error());
    }
}

/// SIGTERM the group, wait, then SIGKILL it (Unix). `taskkill /T /F` on Windows.
pub async fn terminate_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(unix)]
    {
        let pgid = pid as i32;
        unsafe {
            libc::killpg(pgid, libc::SIGTERM);
        }
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if unsafe { libc::killpg(pgid, 0) } != 0 {
                return;
            }
        }
        tracing::debug!("process group {pgid} still alive after SIGTERM; sending SIGKILL");
        unsafe {
            libc::killpg(pgid, libc::SIGKILL);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// Kill the whole tree at once, without waiting (usable from `Drop`).
fn kill_tree_now(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::killpg(pid as i32, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill").args(["/T", "/F", "/PID", &pid.to_string()]).creation_flags(CREATE_NO_WINDOW).output();
    }
}

/// Kills an `isolate`d child and everything it started when dropped, unless disarmed. Tokio's
/// `kill_on_drop` only reaches the direct child (e.g. `uv`, not the Python it runs).
/// Declare it after the `Child`, so it is dropped first: Windows finds the tree via the parent.
pub struct TreeGuard(Option<u32>);

impl TreeGuard {
    pub fn new(child: &Child) -> Self {
        #[cfg(windows)]
        end_with_us(child);
        Self(child.id())
    }

    /// The child has exited and been waited for: its pid may be reused, so leave it alone.
    pub fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for TreeGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            kill_tree_now(pid);
        }
    }
}
