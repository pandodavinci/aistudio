//! Start worker processes in their own group and kill whole trees, on Linux and Windows.

use std::time::Duration;
use tokio::process::Command;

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
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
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
            .output()
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}
