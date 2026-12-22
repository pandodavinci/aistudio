//! GPU memory queries (NVIDIA via nvidia-smi, Linux and Windows). None elsewhere (e.g. macOS).

/// (free, total) VRAM of GPU 0 in MiB.
pub fn vram_mib() -> Option<(u32, u32)> {
    let mut cmd = std::process::Command::new("nvidia-smi");
    cmd.args(["--query-gpu=memory.free,memory.total", "--format=csv,noheader,nounits"]);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, crate::process::CREATE_NO_WINDOW);
    let out = cmd.output().ok()?;
    let line = String::from_utf8_lossy(&out.stdout).lines().next()?.to_string();
    let mut it = line.split(',').map(|v| v.trim().parse::<u32>().ok());
    Some((it.next()??, it.next()??))
}

pub fn free_mib() -> Option<u32> {
    vram_mib().map(|(f, _)| f)
}
