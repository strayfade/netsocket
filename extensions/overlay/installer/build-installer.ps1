$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$makensis = @(
  "$env:LOCALAPPDATA\tauri\NSIS-3.13\makensis.exe",
  "$env:LOCALAPPDATA\tauri\NSIS\makensis.exe",
  "$env:LOCALAPPDATA\netsocket-build\w64devkit\w64devkit\bin\makensis.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1

if (-not $makensis) {
  $cmd = Get-Command makensis -ErrorAction SilentlyContinue
  if ($cmd) { $makensis = $cmd.Source }
}
if (-not $makensis) { throw "makensis.exe not found" }
if (-not (Test-Path "$root\target\release\netsocket-overlay.exe")) {
  throw "Build the release binary first: cargo build --release"
}

Push-Location $PSScriptRoot
try {
  & $makensis "installer.nsi"
  if ($LASTEXITCODE -ne 0) { throw "makensis failed with exit code $LASTEXITCODE" }
} finally {
  Pop-Location
}
Get-Item "$PSScriptRoot\netsocket-overlay-setup.exe" | Select-Object FullName, Length, LastWriteTime
