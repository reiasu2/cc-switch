// Called only after a successful native exchange and explicit selection in the setup dialog.
// Leave the old program and its keys intact, and save the exact login item for rollback.
#[cfg(windows)]
pub(super) fn retire() -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    let shell = std::path::PathBuf::from(
        std::env::var_os("SystemRoot").ok_or_else(|| anyhow::anyhow!("找不到系统目录"))?,
    )
    .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let result=Command::new(shell).args(["-NoProfile","-NonInteractive","-Command",r#"
$ErrorActionPreference = 'Stop'
$base = Join-Path ([Environment]::GetFolderPath('UserProfile')) '.codex-bridge'
$exe = Join-Path $base 'CodexBridge.exe'
$startup = [Environment]::GetFolderPath('Startup')
$lnk = Join-Path $startup 'CodexBridge.lnk'
$saved = Join-Path $base 'CodexBridge.lnk.disabled'
if (!(Test-Path -LiteralPath $lnk -PathType Leaf)) { exit 0 }
if ((Get-Item -LiteralPath $lnk).LinkType -or (Get-Item -Force -LiteralPath $base).LinkType) { exit 1 }
$shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($lnk)
if ($shortcut.TargetPath -ne $exe -or $shortcut.Arguments -ne '--run') { exit 1 }
if (Test-Path -LiteralPath $saved) { exit 1 }
Move-Item -LiteralPath $lnk -Destination $saved
Get-Process -Name CodexBridge -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe -and $_.SessionId -eq [Diagnostics.Process]::GetCurrentProcess().SessionId } | ForEach-Object {Stop-Process -InputObject $_ -ErrorAction Stop}
"#]).creation_flags(0x08000000).status()?;
    anyhow::ensure!(
        result.success(),
        "内置同步已开启，旧登录项未能自动停用。请检查 CodexBridge。"
    );
    Ok(())
}

#[cfg(target_os = "macos")]
pub(super) fn retire() -> anyhow::Result<()> {
    use std::process::Command;
    let plist =
        crate::config::get_home_dir().join("Library/LaunchAgents/local.codexbridge.sync.plist");
    if !plist.try_exists()? {
        return Ok(());
    }
    let saved = super::legacy().join("local.codexbridge.sync.plist.disabled");
    anyhow::ensure!(
        plist.symlink_metadata()?.is_file() && !saved.try_exists()?,
        "请核对旧的登录项"
    );
    for (field, value) in [
        ("Label", "local.codexbridge.sync".to_owned()),
        (
            "ProgramArguments.0",
            super::legacy()
                .join("CodexBridge")
                .to_string_lossy()
                .to_string(),
        ),
        ("ProgramArguments.1", "--run".to_owned()),
    ] {
        let r = Command::new("/usr/bin/plutil")
            .args(["-extract", field, "raw", "-o", "-"])
            .arg(&plist)
            .output()?;
        anyhow::ensure!(
            r.status.success() && String::from_utf8(r.stdout)?.trim() == value,
            "旧登录项不匹配，已保留"
        );
    }
    let id = Command::new("/usr/bin/id").arg("-u").output()?;
    let target = format!(
        "gui/{}/local.codexbridge.sync",
        String::from_utf8(id.stdout)?.trim().parse::<u32>()?
    );
    if Command::new("/bin/launchctl")
        .args(["print", &target])
        .output()?
        .status
        .success()
    {
        anyhow::ensure!(
            Command::new("/bin/launchctl")
                .args(["bootout", &target])
                .status()?
                .success(),
            "未能停止旧的 Mac 同步"
        );
    }
    std::fs::rename(plist, saved)?;
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn retire() -> anyhow::Result<()> {
    Ok(())
}
