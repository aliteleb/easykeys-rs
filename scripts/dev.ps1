# Fast development build: builds while Easy Keys keeps running, then swaps
# the running copy for the new one (target\debug\easykeys.dev.exe).
# The release build and the setup come from scripts\package.ps1.
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot -Parent)
$sw = [Diagnostics.Stopwatch]::StartNew()
cargo build
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Write-Host ("Built in {0:n1} s" -f $sw.Elapsed.TotalSeconds)

# One Easy Keys at a time: close the dev copy and the installed one.
foreach ($name in 'easykeys.dev.exe', 'easykeys.exe', 'easykeys.run.exe') {
    & taskkill /F /IM $name 2>$null | Out-Null
    if (Get-Process ($name -replace '\.exe$') -ErrorAction SilentlyContinue) {
        Start-Process taskkill -ArgumentList '/F', '/IM', $name -Verb RunAs -Wait -WindowStyle Hidden
    }
}
# The dev copy keeps its own data.db; it starts from the installed one.
$installed = Join-Path $env:LOCALAPPDATA 'Programs\Easy Keys\data.db'
if (-not (Test-Path target\debug\data.db) -and (Test-Path $installed)) {
    Copy-Item $installed target\debug\data.db
}
# A closed process can hold its exe for a moment.
for ($i = 0; $i -lt 40; $i++) {
    try { Copy-Item target\debug\easykeys.exe target\debug\easykeys.dev.exe -Force -ErrorAction Stop; break }
    catch { if ($i -eq 39) { throw }; Start-Sleep -Milliseconds 250 }
}
Start-Process (Resolve-Path target\debug\easykeys.dev.exe) -WorkingDirectory (Resolve-Path target\debug)
exit 0
