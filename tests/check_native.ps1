#Requires -Version 7.0
# Windows host. Fixtures only, no physical camera, mic, device or Lightroom catalog.
[CmdletBinding()]
param([switch]$Offline, [switch]$Integration, [switch]$Packages, [string]$XmpCore)
$ErrorActionPreference = 'Stop'
Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
$before = $env:CARGO_NET_OFFLINE
function Invoke-MonitorCheck {
    $cmd, $tail = $args
    Write-Host ">> $cmd $tail"
    & $cmd @tail
    if ($LASTEXITCODE) { throw "$cmd $tail failed ($LASTEXITCODE)" }
}
try {
    if ($Offline) { $env:CARGO_NET_OFFLINE = 'true' }
    foreach ($project in 'native','native/gpu','native/sony','native/media','native/photo','native/app') {
        Invoke-MonitorCheck cargo test --manifest-path "$project/Cargo.toml" --locked --lib
    }
    if ($Packages) {
        Invoke-MonitorCheck python -B tests/native_packages.py
        Invoke-MonitorCheck python -B tests/native_launch.py
    }
    if ($Integration) {
        $exe = 'build/one-apk/qa/monitor-qa.exe'
        if (!(Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Build the instrumented binary with ./build.ps1 -WindowsOnly -QA first.' }
        $adobe = @()
        if ($XmpCore) { $adobe = '--adobe', (Resolve-Path -LiteralPath $XmpCore).Path }
        Invoke-MonitorCheck python -B native/photo/tests/lightroom.py @adobe
        Invoke-MonitorCheck cargo test --manifest-path native/app/Cargo.toml --locked --lib --features qa '--' --include-ignored
        Invoke-MonitorCheck python -B tests/native_studio.py
        Invoke-MonitorCheck python -B tests/native_sony.py
        Invoke-MonitorCheck python -B tests/native_window.py
        Invoke-MonitorCheck python -B tests/native_monitor.py --matrix demo tools media record rotation idle layout webm
    }
} finally {
    $env:CARGO_NET_OFFLINE = $before
    Pop-Location
}
