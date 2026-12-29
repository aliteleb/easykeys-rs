# Fast development build: builds while InputForge keeps running, then swaps
# the running copy for the new one (target\debug\inputforge.dev.exe).
# The release build and the setup come from scripts\package.ps1.
#
# The pages (ui\*.slint) are read when the app starts and not built into it:
# built in, they are 60 MB of Rust, and every change takes 8-10 minutes in
# place of seconds. It starts about 2 s later for that.
#   -Full       builds the pages in too, as a release does
#   -BuildOnly  leaves the running InputForge alone
#   -NoBuild    runs what was built last
param([switch]$Full, [switch]$BuildOnly, [switch]$NoBuild)
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot -Parent)
$sw = [Diagnostics.Stopwatch]::StartNew()
$live = "$PWD\target\live"
if (-not $NoBuild) {
    $options = @()
    if (-not $Full) {
        # Each build gets its own copy of the pages: a running InputForge
        # reloads its pages when they change, and a half-made change ends it.
        $old = @(Get-ChildItem $live -Directory -ErrorAction SilentlyContinue | Sort-Object Name -Descending)
        $pages = "$live\$(Get-Date -Format yyyyMMdd-HHmmss)"
        New-Item -ItemType Directory -Force "$pages\assets" | Out-Null
        Copy-Item ui, lang $pages -Recurse
        Copy-Item assets\fonts, assets\app "$pages\assets" -Recurse
        # Not the one the running copy reads its pages from.
        $running = Get-Content "$live\running.txt" -ErrorAction SilentlyContinue
        $old | Select-Object -Skip 3 | Where-Object Name -ne $running | Remove-Item -Recurse -Force
        $env:INPUTFORGE_PAGES = $pages
        $env:SLINT_LIVE_PREVIEW = '1'
        $options = '--features', 'live-ui'
    }
    cargo build @options
    $code = $LASTEXITCODE
    Remove-Item Env:INPUTFORGE_PAGES, Env:SLINT_LIVE_PREVIEW -ErrorAction SilentlyContinue
    if ($code -ne 0) { exit $code }
    if (-not $Full) { Set-Content "$live\built.txt" (Split-Path $pages -Leaf) }
    Write-Host ("Built in {0:n1} s" -f $sw.Elapsed.TotalSeconds)
}
if ($BuildOnly) { exit 0 }

# Never cuts a recording short: waits for it to be stopped and saved.
function Test-Recording {
    $folder = "$([Environment]::GetFolderPath('MyVideos'))\InputForge"
    try {
        $own = (Get-Content "$env:LOCALAPPDATA\InputForge\data.db" -Raw | ConvertFrom-Json).Settings.RecFolder
        if ($own) { $folder = $own }
    } catch {}
    $size = {
        param($file)
        try { $f = [IO.File]::Open($file, 'Open', 'Read', 'ReadWrite, Delete'); $f.Length; $f.Close() } catch { 0 }
    }
    # Held by a program, and growing (one that's only being played doesn't).
    $held = @(Get-ChildItem $folder -File -ErrorAction SilentlyContinue | Where-Object {
        try { [IO.File]::Open($_.FullName, 'Open', 'Read', 'None').Close(); $false } catch { $true }
    })
    if (-not $held) { return $false }
    $before = $held | ForEach-Object { & $size $_.FullName }
    Start-Sleep -Milliseconds 2500
    $after = $held | ForEach-Object { & $size $_.FullName }
    return "$before" -ne "$after"
}
if (Test-Recording) {
    Write-Host 'A recording is being made: the new copy starts when it ends.'
    do { Start-Sleep -Seconds 2 } while (Test-Recording)
    Start-Sleep -Seconds 3
}

# One InputForge at a time: close the dev copy and the installed one.
foreach ($name in 'inputforge.dev.exe', 'inputforge.exe', 'inputforge.run.exe', 'easykeys.dev.exe', 'easykeys.exe', 'easykeys.run.exe') {
    & taskkill /F /IM $name 2>$null | Out-Null
    if (Get-Process ($name -replace '\.exe$') -ErrorAction SilentlyContinue) {
        Start-Process taskkill -ArgumentList '/F', '/IM', $name -Verb RunAs -Wait -WindowStyle Hidden
    }
}
# Every copy shares the data in %LOCALAPPDATA%\InputForge.
# A closed process can hold its exe for a moment.
for ($i = 0; $i -lt 40; $i++) {
    try { Copy-Item target\debug\inputforge.exe target\debug\inputforge.dev.exe -Force -ErrorAction Stop; break }
    catch { if ($i -eq 39) { throw }; Start-Sleep -Milliseconds 250 }
}
Copy-Item "$live\built.txt" "$live\running.txt" -Force -ErrorAction SilentlyContinue
# Through Explorer: started from a packaged app (an editor, Claude), Windows
# would give it that app's private copy of %LOCALAPPDATA%, not the real data.
Start-Process explorer.exe -ArgumentList "`"$(Resolve-Path target\debug\inputforge.dev.exe)`""
exit 0
