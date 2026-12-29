#Requires -Version 7.0
[CmdletBinding()]
param([switch]$WindowsOnly,[switch]$AndroidOnly,[switch]$QA,[switch]$Offline,[switch]$Test)
$ErrorActionPreference = 'Stop'
if ($WindowsOnly -and $AndroidOnly) { throw 'Select only one platform or omit both switches.' }
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$name = 'LUMA Monitor'
$version = '1.0.0'
$profile = if ($QA) { 'qa' } else { 'release' }
$extra = @()
if ($Offline) { $extra += '--offline' }
if ($QA) { $extra += '--features','qa' }
$envKeys = 'PATH','JAVA_HOME','CARGO_BUILD_JOBS','CARGO_TARGET_DIR','LUMA_SOURCE_REVISION',
    'CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS','CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER',
    'CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS','CC_aarch64_linux_android','AR_aarch64_linux_android'
$before = @{}
foreach ($key in $envKeys) { $before[$key] = [Environment]::GetEnvironmentVariable($key) }

function Get-LumaSourceRevision {
    # Never label a source archive with the revision of an enclosing repository.
    if (!(Test-Path -LiteralPath "$root/.git") -or !(Get-Command git.exe -ErrorAction SilentlyContinue)) {
        return 'local'
    }
    $head = & git.exe -C $root rev-parse --verify HEAD
    if ($LASTEXITCODE -or $head -notmatch '^[0-9a-f]{40,64}$') { return 'local' }
    $changes = & git.exe -C $root status --porcelain --untracked-files=normal
    if ($LASTEXITCODE) { return 'local' }
    $revision = $head.Substring(0, 8)
    if ($changes) { return "$revision+" }
    return $revision
}
function Invoke-NativeCargo {
    & cargo.exe @args --locked --manifest-path "$PSScriptRoot/Cargo.toml" @extra
    if ($LASTEXITCODE) { throw "Cargo failed ($LASTEXITCODE)" }
}
function New-LocalFolder([string]$Path) {
    $dir = New-Item -ItemType Directory -Force -Path $Path
    if ($dir.LinkType -or $dir.FullName -ne [IO.Path]::GetFullPath($Path)) { throw "Unexpected directory $Path" }
    return $dir.FullName
}
function Find-NativeJdk {
    $paths = @($env:JAVA_HOME)
    $paths += @(Get-Command javac.exe -All -ErrorAction SilentlyContinue | ForEach-Object { Split-Path -Parent (Split-Path -Parent $_.Source) })
    foreach ($vendor in 'Eclipse Adoptium','Java','Microsoft') {
        $paths += @(Get-ChildItem "$env:ProgramFiles/$vendor/jdk-17*" -Directory -ErrorAction SilentlyContinue | Select-Object -ExpandProperty FullName)
    }
    foreach ($p in $paths) {
        if ($p -and (Test-Path -LiteralPath "$p/bin/javac.exe") -and (Test-Path -LiteralPath "$p/release") -and
            (Select-String -LiteralPath "$p/release" -Pattern '^JAVA_VERSION="17(\.|")' -Quiet)) { return $p }
    }
    throw 'Set JAVA_HOME to JDK 17 for the Android platform build.'
}
function Write-Checksums([string]$Dir) {
    $lines = foreach ($leaf in "$name Windows.zip","$name.apk") {
        $file = Join-Path $Dir $leaf
        if (Test-Path -LiteralPath $file -PathType Leaf) {
            "$((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant())  $leaf"
        }
    }
    Set-Content -LiteralPath "$Dir/SHA256SUMS" -Value $lines -Encoding ascii
}
function Publish-NativeBuild([string]$Stage) {
    $releases = New-LocalFolder "$root/release"
    $dest = [IO.Path]::GetFullPath("$releases/$version")
    $backup = [IO.Path]::GetFullPath("$build/previous-$version-$([guid]::NewGuid())")
    # Complete a partial build from the previous 1.0 package, never from 0.5 or Preview 7.
    if (Test-Path -LiteralPath $dest) {
        $old = Get-Item -LiteralPath $dest
        if (!$old.PSIsContainer -or $old.LinkType -or $old.FullName -ne $dest -or
                !(Test-Path -LiteralPath "$dest/SHA256SUMS")) { throw "Unexpected release directory $dest" }
        foreach ($child in (Get-ChildItem -LiteralPath $dest -Force)) {
            if ($child.LinkType -or $child.Name -notin @($name,"$name Windows.zip","$name.apk",'SHA256SUMS')) {
                throw "Unexpected file in $dest"
            }
        }
        $preserve = if ($WindowsOnly) { "$name.apk" } elseif ($AndroidOnly) { $name,"$name Windows.zip" }
        foreach ($leaf in $preserve) {
            if (Test-Path -LiteralPath "$dest/$leaf") { Copy-Item -LiteralPath "$dest/$leaf" -Recurse -Destination $Stage }
        }
    }
    Write-Checksums $Stage
    if ($Test) {
        $flags = @()
        if ($AndroidOnly) { $flags += '--android-only' }
        if ($WindowsOnly) { $flags += '--windows-only' }
        & python.exe -B "$root/tests/native_packages.py" --release $Stage --revision $env:LUMA_SOURCE_REVISION @flags
        if ($LASTEXITCODE) { throw 'Native package verification failed before publication' }
    }
    if ((Split-Path -Parent $dest) -ne $releases -or (Split-Path -Parent $Stage) -ne $build -or
        (Split-Path -Parent $backup) -ne $build -or (Test-Path -LiteralPath $backup)) { throw 'Unexpected publication path' }
    if (Test-Path -LiteralPath $dest) {
        Move-Item -LiteralPath $dest -Destination $backup
        Write-Host "Previous 1.0 package retained at $backup"
    }
    try { Move-Item -LiteralPath $Stage -Destination $dest }
    catch {
        if ((Test-Path -LiteralPath $backup) -and !(Test-Path -LiteralPath $dest)) {
            Move-Item -LiteralPath $backup -Destination $dest
        }
        throw
    }
    Write-Host "LUMA Monitor $version Native in $dest"
}

try {
    if (!(Get-Command cargo.exe -ErrorAction SilentlyContinue)) {
        $bin = Get-ChildItem "$HOME/.rustup/toolchains/*-x86_64-pc-windows-msvc/bin/cargo.exe" -ErrorAction SilentlyContinue |
            Sort-Object FullName -Descending | Select-Object -First 1
        if (!$bin) { throw 'Install Rust for x86_64-pc-windows-msvc.' }
        $env:PATH = "$($bin.DirectoryName);$env:PATH"
    }
    if (!$env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '2' }
    $env:LUMA_SOURCE_REVISION = Get-LumaSourceRevision
    Write-Host "LUMA Native $version ($env:LUMA_SOURCE_REVISION)"
    $build = New-LocalFolder "$root/build"
    $bundle = New-LocalFolder "$build/one-apk/$profile"
    if (!$QA) { $stage = New-LocalFolder "$build/native-$version-$([guid]::NewGuid())" }
    if (!$AndroidOnly) {
        $target = 'x86_64-pc-windows-msvc'
        $env:CARGO_TARGET_DIR = "$PSScriptRoot/target"
        $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-C target-feature=+crt-static'
        if ($Test) {
            Invoke-NativeCargo test --lib --release --target $target --config 'build.jobs=1'
        }
        Invoke-NativeCargo build --bin luma-monitor --release --target $target
        $exe = "$env:CARGO_TARGET_DIR/$target/release/luma-monitor.exe"
        if ($QA) {
            Copy-Item -LiteralPath $exe -Destination "$bundle/monitor-qa.exe"
        } else {
            $app = New-LocalFolder "$stage/$name"
            Copy-Item -LiteralPath $exe -Destination "$app/$name.exe"
            Copy-Item -LiteralPath "$root/LICENSE","$root/docs/CREDITS.md","$root/docs/NATIVE.md" -Destination $app
            Copy-Item -LiteralPath "$root/windows/LUMA Selection.lrplugin" -Recurse -Destination $app
            & "$PSScriptRoot/notices.ps1" -Target $target -OutFile "$app/THIRD-PARTY.txt"
            [IO.Compression.ZipFile]::CreateFromDirectory($app, "$stage/$name Windows.zip", [IO.Compression.CompressionLevel]::Optimal, $true)
        }
    }
    if (!$WindowsOnly) {
        $env:JAVA_HOME = Find-NativeJdk
        $env:PATH = "$env:JAVA_HOME/bin;$env:PATH"
        $target = 'aarch64-linux-android'
        $env:CARGO_TARGET_DIR = "$build/one-arm"
        $ndk = if ($env:ANDROID_NDK_ROOT) { $env:ANDROID_NDK_ROOT } else { "$env:ANDROID_HOME/ndk/25.2.9519653" }
        $tools = "$ndk/toolchains/llvm/prebuilt/windows-x86_64/bin"
        if (!(Test-Path -LiteralPath "$tools/clang.exe")) { throw 'Set ANDROID_NDK_ROOT or install NDK 25.2.9519653' }
        $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = "$tools/clang.exe"
        $env:CC_aarch64_linux_android = "$tools/aarch64-linux-android30-clang.cmd"
        $env:AR_aarch64_linux_android = "$tools/llvm-ar.exe"
        $flags = "-C link-arg=--target=aarch64-linux-android30 -C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,--pack-dyn-relocs=android+relr"
        $libs = & rustc.exe --print target-libdir --target $target
        if (!(Test-Path -Path "$libs/libstd-*.rlib")) {
            $rust = ((& rustc.exe --version) -split ' ')[1]
            $local = "$build/rust-android-$rust"
            if (!(Test-Path -Path "$local/lib/rustlib/$target/lib/libstd-*.rlib") -or $local -match '\s') {
                throw "Install the Android standard library with rustup target add $target"
            }
            $flags = "--sysroot=$local $flags"
        }
        $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS = $flags
        Invoke-NativeCargo rustc --crate-type cdylib --lib --profile mobile --target $target
        $jni = New-LocalFolder "$bundle/jniLibs/arm64-v8a"
        Copy-Item -LiteralPath "$env:CARGO_TARGET_DIR/$target/mobile/libluma_monitor.so" -Destination $jni
        $assets = New-LocalFolder "$build/one-apk/assets"
        & "$PSScriptRoot/notices.ps1" -Target $target -OutFile "$assets/THIRD-PARTY.txt"
        Copy-Item -LiteralPath "$root/LICENSE","$root/docs/CREDITS.md" -Destination $assets
        $tasks = @()
        if ($Offline) { $tasks += '--offline' }
        if ($QA) { $tasks += 'assembleDebug' } else { $tasks += 'assembleRelease' }
        if ($Test) { $tasks += 'lintDebug' }
        & "$root/gradlew.bat" --max-workers=2 -p "$PSScriptRoot/android" @tasks
        if ($LASTEXITCODE) { throw "Gradle failed ($LASTEXITCODE)" }
        if (!$QA) { Copy-Item -LiteralPath "$PSScriptRoot/android/build/outputs/apk/release/luma-native-release.apk" -Destination "$stage/$name.apk" }
    }
    if (!$QA) {
        if ((Get-LumaSourceRevision) -ne $env:LUMA_SOURCE_REVISION) {
            throw "Source revision changed during compilation. Previous release retained."
        }
        Publish-NativeBuild $stage
    }
} finally {
    foreach ($key in $envKeys) { [Environment]::SetEnvironmentVariable($key,$before[$key]) }
}
