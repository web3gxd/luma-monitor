[CmdletBinding()]
param([string]$Serial, [switch]$Preview7)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$media = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$workspace = (New-Item -ItemType Directory -Force -Path "$root/build/media-native-qa").FullName
$work = (New-Item -ItemType Directory -Path (Join-Path $workspace ([guid]::NewGuid().ToString('N')))).FullName
$classes = (New-Item -ItemType Directory -Path "$work/classes").FullName
$package = (New-Item -ItemType Directory -Path "$work/package").FullName
$lib = (New-Item -ItemType Directory -Path "$package/lib/arm64-v8a" -Force).FullName
$tools = "$env:ANDROID_HOME/build-tools/35.0.0"
$sdk = "$env:ANDROID_HOME/platforms/android-35/android.jar"
$adb = "$env:ANDROID_HOME/platform-tools/adb.exe"
$ndk = if ($env:ANDROID_NDK_ROOT) { $env:ANDROID_NDK_ROOT } else { "$env:ANDROID_HOME/ndk/25.2.9519653" }
$bin = "$ndk/toolchains/llvm/prebuilt/windows-x86_64/bin"
$target = 'aarch64-linux-android'
$app = 'dev.luma.monitor.mediaqa'
$key = "$work/qa.p12"
$keys = 'PATH','CARGO_BUILD_JOBS','CARGO_TARGET_DIR','LUMA_MEDIA_FIXTURES','CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER',
        'CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS','LUMA_MEDIA_QA_PASSWORD'
$before = @{}
foreach ($name in $keys) { $before[$name] = [Environment]::GetEnvironmentVariable($name) }

function Invoke-MediaTool {
    & $args[0] @($args[1..($args.Length-1)])
    if ($LASTEXITCODE) { throw "Tool failed ($LASTEXITCODE) $($args[0])" }
}

try {
    if (!(Get-Command cargo.exe -ErrorAction SilentlyContinue)) {
        $rust = Get-ChildItem "$HOME/.rustup/toolchains/*-x86_64-pc-windows-msvc/bin/cargo.exe" |
            Sort-Object FullName -Descending | Select-Object -First 1
        $env:PATH = "$($rust.DirectoryName);$env:PATH"
    }
    $env:CARGO_BUILD_JOBS = '2'
    $env:CARGO_TARGET_DIR = "$root/build/media-native-target"
    $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = "$bin/clang.exe"
    $flags = '-C link-arg=--target=aarch64-linux-android30 -C link-arg=-Wl,-z,max-page-size=16384'
    $libs = & rustc.exe --print target-libdir --target $target
    if (!(Test-Path -Path "$libs/libstd-*.rlib")) {
        $version = ((& rustc.exe --version) -split ' ')[1]
        $flags = "--sysroot=$root/build/rust-android-$version $flags"
    }
    $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS = $flags
    Invoke-MediaTool cargo.exe build --manifest-path "$media/Cargo.toml" --locked --release --features media-qa --example media_smoke --target $target
    Copy-Item -LiteralPath "$env:CARGO_TARGET_DIR/$target/release/examples/libmedia_smoke.so" -Destination $lib
    Invoke-MediaTool javac.exe -encoding UTF-8 --release 17 -cp $sdk -d $classes "$media/platform/NativeMedia.java" "$PSScriptRoot/MediaSmoke.java"
    Invoke-MediaTool jar.exe --create --file "$work/qa.jar" -C $classes .
    Invoke-MediaTool "$tools/d8.bat" --min-api 30 --lib $sdk --output $package "$work/qa.jar"
    $assets = (New-Item -ItemType Directory -Path "$package/assets").FullName
    $env:LUMA_MEDIA_FIXTURES = (New-Item -ItemType Directory -Path "$work/fixtures").FullName
    Invoke-MediaTool cargo.exe test --manifest-path "$media/Cargo.toml" --locked --release --lib encode_avc_with_synthetic_pcm_no_mic
    $av = @(Get-ChildItem -LiteralPath $env:LUMA_MEDIA_FIXTURES -Filter 'luma-*-av.mp4' -File)
    if ($av.Count -ne 1) { throw 'Synthetic MP4 missing' }
    Copy-Item -LiteralPath $av[0].FullName -Destination "$assets/silent.mp4"
    if ($Preview7) {
        $python = if (Test-Path -LiteralPath "$root/.venv/Scripts/python.exe") { "$root/.venv/Scripts/python.exe" } else { 'python.exe' }
        Invoke-MediaTool $python "$PSScriptRoot/preview7.py" "$assets/preview7.webm" "$assets/preview7-opus.webm"
    }
    Invoke-MediaTool "$tools/aapt2.exe" link -I $sdk --manifest "$PSScriptRoot/AndroidManifest.xml" -o "$work/base.apk"
    Invoke-MediaTool jar.exe --update --file "$work/base.apk" -C $package .
    Invoke-MediaTool "$tools/zipalign.exe" -P 16 4 "$work/base.apk" "$work/aligned.apk"
    # Create an unrelated, one-use test key. Never reuse the installed app's identity.
    $env:LUMA_MEDIA_QA_PASSWORD = [guid]::NewGuid().ToString('N')
    Invoke-MediaTool keytool.exe -genkeypair -keystore $key -storetype PKCS12 -keyalg RSA -keysize 2048 -validity 3 -dname 'CN=Luma media QA' -alias qa '-storepass:env' LUMA_MEDIA_QA_PASSWORD
    Invoke-MediaTool "$tools/apksigner.bat" sign --ks $key --ks-pass env:LUMA_MEDIA_QA_PASSWORD --out "$work/mediaqa.apk" "$work/aligned.apk"
    Invoke-MediaTool "$tools/apksigner.bat" verify "$work/mediaqa.apk"
    Write-Output "Headless QA APK $work/mediaqa.apk"
    if (!$Serial) { return }
    $prior = Invoke-MediaTool $adb -s $Serial shell pm list packages $app
    if ($prior -contains "package:$app") { throw 'Existing QA package found. Refusing to replace it.' }
    Invoke-MediaTool $adb -s $Serial install --no-incremental -t "$work/mediaqa.apk"
    try {
        $report = Invoke-MediaTool $adb -s $Serial shell am instrument -w -r "$app/dev.luma.monitor.MediaSmoke"
        $report
        if (!($report -match 'stream=PASS ') -or !($report -match 'INSTRUMENTATION_CODE: -1') -or !($report -match 'AAC seek OK') -or
            ($Preview7 -and !($report -match 'Preview 7 WebM.*Preview 7 Opus'))) {
            throw 'Media smoke failed'
        }
    } finally {
        Invoke-MediaTool $adb -s $Serial uninstall $app
        $remaining = Invoke-MediaTool $adb -s $Serial shell pm list packages $app
        if ($remaining -contains "package:$app") { throw 'QA removal failed' }
    }
} finally {
    if (Test-Path -LiteralPath $key) { Remove-Item -LiteralPath $key }
    foreach ($name in $keys) { [Environment]::SetEnvironmentVariable($name, $before[$name]) }
}
