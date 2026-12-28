[CmdletBinding()]
param([string]$Bind, [switch]$JavaOnly, [switch]$WindowsOnly)

$ErrorActionPreference = 'Stop'
Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
try {
    if (!(Test-Path -LiteralPath 'build/native/lumawia.dll')) { throw 'This suite needs the comparison client. Run ./build.ps1 -Legacy -WindowsOnly first' }
    $classes = New-Item -ItemType Directory -Force -Path 'build/tests'
    $sources = Get-ChildItem -LiteralPath 'shared', 'windows/dev', 'windows/tests', 'tests/dev', 'android/tests' -Filter '*.java' -File -Recurse
    & javac.exe --release 17 -encoding UTF-8 -d $classes.FullName $sources.FullName 'android/src/main/java/dev/luma/monitor/UsbPtp.java'
    if ($LASTEXITCODE) { throw 'javac failed' }
    foreach ($test in ($sources | Where-Object Name -Like '*Test.java')) {
        Write-Host $test.BaseName
        & java.exe -ea "-Djava.library.path=$PWD/build/native" -cp $classes.FullName "dev.luma.monitor.$($test.BaseName)"
        if ($LASTEXITCODE) { throw "$test failed" }
    }
    & java.exe -ea "-XX:MaxDirectMemorySize=96m" -cp $classes.FullName dev.luma.monitor.PhotoTest --direct-memory
    if ($LASTEXITCODE) { throw 'Constrained RAW buffer growth failed' }
    if ($JavaOnly) { return }
    if (!(Test-Path -LiteralPath 'build/native/luma_core.dll')) { throw 'Build the Rust core before testing the package' }
    & java.exe -ea -Xcheck:jni "-Djava.library.path=$PWD/build/native" "-Dluma.requireNative=true" -cp $classes.FullName dev.luma.monitor.PhotoTest
    if ($LASTEXITCODE) { throw 'Native RAW transfer failed' }
    foreach ($test in 'WifiTest', 'WifiPreviewTest', 'RawPreviewTest', 'PhotoTest') {
        & java.exe -ea "-Djava.library.path=$PWD/build/native" "-Dluma.disableNative=true" -cp $classes.FullName "dev.luma.monitor.$test"
        if ($LASTEXITCODE) { throw "$test failed on the Java fallback" }
    }
    $packageArgs = @()
    if ($WindowsOnly -or !(Test-Path -LiteralPath 'release/LUMA Monitor.apk')) { $packageArgs += '--windows-only' }
    & python -B tests/packages.py @packageArgs
    if ($LASTEXITCODE) { throw 'Package verification failed' }
    foreach ($test in 'lightroom_smoke', 'web_smoke', 'render_smoke', 'lifecycle_smoke', 'preferences_smoke', 'export_smoke', 'mobile_smoke', 'studio_smoke') {
        & python -B "tests/$test.py"
        if ($LASTEXITCODE) { throw "$test failed" }
    }
    if ($Bind) {
        foreach ($test in 'desktop_smoke', 'reconnect_smoke', 'http_preview_smoke', 'photo_smoke', 'arw_smoke') {
            & python -B "tests/$test.py" --bind $Bind
            if ($LASTEXITCODE) { throw "$test failed" }
        }
        & python -B tests/photo_session.py --bind $Bind --shots 4 --raw-mib 1
        if ($LASTEXITCODE) { throw 'Photo session failed' }
        & python -B tests/filmstrip.py --steps 12 --interval 35
        if ($LASTEXITCODE) { throw 'Rapid photo review failed' }
    } else {
        Write-Host 'Skipped desktop/photo integration. Supply -Bind to exercise PTP/IP.'
    }
} finally {
    Pop-Location
}
