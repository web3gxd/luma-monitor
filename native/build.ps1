[CmdletBinding()]
param([switch]$WindowsOnly, [switch]$Gpu, [switch]$Test, [switch]$SurfaceProbe, [switch]$CompactSurface)
if ($CompactSurface -and !$SurfaceProbe) { throw 'Use -CompactSurface with -Gpu -SurfaceProbe' }
if ($SurfaceProbe -and (!$Gpu -or $WindowsOnly)) { throw 'Use -SurfaceProbe with -Gpu on an Android build' }
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$target = 'aarch64-linux-android'
$manifest = if ($Gpu) { "$PSScriptRoot\gpu\Cargo.toml" } else { "$PSScriptRoot\Cargo.toml" }
$envKeys = 'PATH','CARGO_BUILD_JOBS','CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER',
    'CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS','CC_aarch64_linux_android','AR_aarch64_linux_android'
$before = @{}
foreach ($key in $envKeys) { $before[$key] = [Environment]::GetEnvironmentVariable($key) }

function Invoke-MonitorCargo {
    & cargo.exe @args --locked --manifest-path $manifest
    if ($LASTEXITCODE) { throw "Cargo failed ($LASTEXITCODE)" }
}

try {
    if (!(Get-Command cargo.exe -ErrorAction SilentlyContinue)) {
        $bin = Get-ChildItem "$env:USERPROFILE\.rustup\toolchains\*-x86_64-pc-windows-msvc\bin\cargo.exe" -ErrorAction SilentlyContinue |
            Sort-Object FullName -Descending | Select-Object -First 1
        if (!$bin) { throw 'Install Rust for x86_64-pc-windows-msvc (1.88+)' }
        $env:PATH = "$($bin.DirectoryName);$env:PATH"
    }
    if (!$env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '2' }
    $version = ((& rustc.exe --version) -split ' ')[1]
    if ($Test) { Invoke-MonitorCargo test --release }
    Invoke-MonitorCargo build --release
    $build = New-Item -ItemType Directory -Force -Path "$root\build\native"
    if ($Gpu -and $WindowsOnly) { Invoke-MonitorCargo build --release --example viewfinder }
    if (!$Gpu) {
        Copy-Item -LiteralPath "$PSScriptRoot\target\release\luma_core.dll" -Destination $build
    }
    if (!$WindowsOnly) {
        $ndk = if ($env:ANDROID_NDK_ROOT) { $env:ANDROID_NDK_ROOT } else { "$env:ANDROID_HOME\ndk\25.2.9519653" }
        $tools = "$ndk\toolchains\llvm\prebuilt\windows-x86_64\bin"
        if (!(Test-Path -LiteralPath "$tools\clang.exe")) { throw 'Set ANDROID_NDK_ROOT or install NDK 25.2.9519653' }
        $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = "$tools\clang.exe"
        # Only the separate GPU probes need AImageDecoder (API 30).
        $api = if ($Gpu) { 30 } else { 28 }
        $env:CC_aarch64_linux_android = "$tools\aarch64-linux-android$api-clang.cmd"
        $env:AR_aarch64_linux_android = "$tools\llvm-ar.exe"
        $flags = "-C link-arg=--target=aarch64-linux-android$api -C link-arg=-Wl,-z,max-page-size=16384"
        # Android 9 and 10 use the original Android tags for compact RELR relocations.
        if (!$Gpu) { $flags += ' -C link-arg=-Wl,--pack-dyn-relocs=android+relr,--use-android-relr-tags' }
        $libs = & rustc.exe --print target-libdir --target $target
        if (!(Test-Path -Path "$libs\libstd-*.rlib")) {
            # Offline toolchain installations can keep the matching rust-std under build/.
            $offline = "$root\build\rust-android-$version"
            if (!(Test-Path -Path "$offline\lib\rustlib\$target\lib\libstd-*.rlib")) {
                throw "Install the Android standard library with rustup target add $target"
            }
            if ($offline -match '\s') { throw 'Use rustup target add when the offline toolchain path contains spaces.' }
            $flags = "--sysroot=$offline $flags"
        }
        $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS = $flags
        Invoke-MonitorCargo build --release --target $target
        if ($SurfaceProbe) {
            $profile = if ($CompactSurface) {
                # API 30+ test bridge only. Keep the release and the comparison binary intact.
                $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS = "$flags -C link-arg=-Wl,--pack-dyn-relocs=android+relr"
                'surface-small'
            } else { 'release' }
            Invoke-MonitorCargo build --profile $profile --target $target --example android_surface --features surface-bridge
            if ($CompactSurface) {
                $destination = New-Item -ItemType Directory -Force -Path "$root\build\surface\jniLibs\arm64-v8a"
                Copy-Item -LiteralPath "$PSScriptRoot\gpu\target\$target\$profile\examples\libandroid_surface.so" -Destination $destination
            }
        }
        if (!$Gpu) {
            $abi = New-Item -ItemType Directory -Force -Path "$build\jniLibs\arm64-v8a"
            Copy-Item -LiteralPath "$PSScriptRoot\target\$target\release\libluma_core.so" -Destination $abi
        }
    }
} finally {
    foreach ($key in $envKeys) { [Environment]::SetEnvironmentVariable($key, $before[$key]) }
}
