# Studio launcher (Windows). Same modes as scripts/run.sh:
#   .\scripts\run.ps1            app: server + GUI (reuses a running server; else stops it on close)
#   .\scripts\run.ps1 server     server only, for MCP clients (Ctrl-C stops it, frees the GPU)
#   .\scripts\run.ps1 gui        GUI only
# Extra arguments go to studiod: --port N, --idle-unload MIN.
param([string]$Mode = "app", [Parameter(ValueFromRemainingArguments = $true)][string[]]$Rest)
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")
if ($null -eq $Rest) { $Rest = @() }
if ($Mode -like "-*") { $Rest = @($Mode) + $Rest; $Mode = "app" }
if ($Mode -notin @("app", "server", "gui")) { Write-Host "usage: run.ps1 [app|server|gui] [--port N] [--idle-unload MIN]"; exit 2 }
for ($i = 0; $i -lt $Rest.Count; $i++) {
  if ($Rest[$i] -eq "--port") { $env:STUDIO_PORT = $Rest[$i + 1] }
  elseif ($Rest[$i] -like "--port=*") { $env:STUDIO_PORT = $Rest[$i].Substring(7) }
}
$Port = if ($env:STUDIO_PORT) { $env:STUDIO_PORT } else { "7777" }
function Test-Server { try { Invoke-RestMethod "http://127.0.0.1:$Port/api/health" -TimeoutSec 1 | Out-Null; $true } catch { $false } }
$Server = ".\target\release\studiod.exe"; $Gui = ".\target\release\studio-gui.exe"

# "Stop" above is only about PowerShell's own errors: a failed build would start the programs of the last one.
function Build { cargo build --release @args; if ($LASTEXITCODE -ne 0) { Write-Host "The build failed."; exit $LASTEXITCODE } }

switch ($Mode) {
  "server" { Build -p studio-server; & $Server @Rest; exit $LASTEXITCODE }
  "gui" {
    Build -p studio-gui
    if (-not (Test-Server)) { Write-Host "No server on port $Port yet: start one with '.\scripts\run.ps1 server'." }
    & $Gui; exit $LASTEXITCODE
  }
  "app" {
    Build -p studio-server -p studio-gui
    if (Test-Server) { Write-Host "Using the server already running on port $Port."; & $Gui; exit $LASTEXITCODE }
    # Start-Process rejects an empty -ArgumentList.
    $ServerArgs = @{}; if ($Rest.Count -gt 0) { $ServerArgs.ArgumentList = $Rest }
    $p = Start-Process -FilePath $Server @ServerArgs -PassThru -NoNewWindow
    try {
      for ($n = 0; $n -lt 50 -and -not $p.HasExited -and -not (Test-Server); $n++) { Start-Sleep -Milliseconds 100 }
      if ($p.HasExited) { Write-Host "The studio server stopped right away (see above)."; exit 1 }
      & $Gui
    } finally {
      Write-Host "Stopping studio server and freeing the GPU..."
      # Ask nicely over HTTP first (unload), then stop the process tree.
      try { Invoke-RestMethod -Method Post "http://127.0.0.1:$Port/api/models/unload" -TimeoutSec 30 | Out-Null } catch {}
      if (-not $p.HasExited) { taskkill /T /F /PID $p.Id | Out-Null }
      Write-Host "Stopped."
    }
  }
}
