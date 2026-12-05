# Builds InputForge and makes "dist\InputForge Setup.exe".
# The setup is the app itself: under a name with "setup" in it, it installs.
#
# Code signing (optional): with a certificate, Windows SmartScreen stops
# warning people who download the setup. Set one of these before running:
#   $env:INPUTFORGE_SIGN_PFX = "C:\path\cert.pfx"; $env:INPUTFORGE_SIGN_PASSWORD = "..."
#   $env:INPUTFORGE_SIGN_THUMBPRINT = "<certificate thumbprint in your store>"
# signtool.exe comes with the Windows SDK. Without these, nothing is signed.
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot -Parent)
cargo build --release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
New-Item -ItemType Directory -Force dist | Out-Null
$setup = "dist\InputForge Setup.exe"
Copy-Item target\release\inputforge.exe $setup -Force

if ($env:INPUTFORGE_SIGN_PFX -or $env:INPUTFORGE_SIGN_THUMBPRINT) {
    $signtool = (Get-Command signtool.exe -ErrorAction SilentlyContinue).Source
    if (-not $signtool) {
        $signtool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" -ErrorAction SilentlyContinue |
            Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
    }
    if (-not $signtool) { throw "signtool.exe not found: install the Windows SDK." }
    $signArgs = @('sign', '/fd', 'SHA256', '/tr', 'http://timestamp.digicert.com', '/td', 'SHA256', '/d', 'InputForge')
    if ($env:INPUTFORGE_SIGN_PFX) {
        $signArgs += @('/f', $env:INPUTFORGE_SIGN_PFX)
        if ($env:INPUTFORGE_SIGN_PASSWORD) { $signArgs += @('/p', $env:INPUTFORGE_SIGN_PASSWORD) }
    } else {
        $signArgs += @('/sha1', $env:INPUTFORGE_SIGN_THUMBPRINT)
    }
    & $signtool @signArgs $setup
    if ($LASTEXITCODE -ne 0) { throw "Signing failed." }
    Write-Host "Signed."
}
Write-Host $setup
