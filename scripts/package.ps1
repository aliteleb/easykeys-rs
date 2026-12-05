# Builds Easy Keys and makes "dist\Easy Keys Setup.exe".
# The setup is the app itself: under a name with "setup" in it, it installs.
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot -Parent)
cargo build --release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\release\easykeys.exe "dist\Easy Keys Setup.exe" -Force
Write-Host "dist\Easy Keys Setup.exe"
