[CmdletBinding()]
param([switch]$WindowsOnly, [switch]$AndroidOnly, [switch]$QA, [switch]$Test, [switch]$Offline,
      [switch]$Legacy, [switch]$VulkanPreview)
if (!$Legacy -and !$VulkanPreview) {
    & "$PSScriptRoot/native/app/build.ps1" -WindowsOnly:$WindowsOnly -AndroidOnly:$AndroidOnly -QA:$QA -Test:$Test -Offline:$Offline
    return
}
if ($AndroidOnly -or $QA -or $Test -or $Offline) { throw 'These options are for Native 1.0.' }
if ($Legacy -and $VulkanPreview) { throw 'Select one rollback version.' }
if ($WindowsOnly -and $VulkanPreview) { throw 'VulkanPreview needs Android' }
$ErrorActionPreference = 'Stop'
$name = 'LUMA Monitor'

function Find-MonitorJdk17 {
    $paths = @(Get-Command javac.exe -All -ErrorAction SilentlyContinue |
        ForEach-Object { Split-Path -Parent (Split-Path -Parent $_.Source) })
    if ($env:JAVA_HOME) { $paths += $env:JAVA_HOME }
    foreach ($vendor in 'Eclipse Adoptium', 'Java', 'Microsoft') {
        $paths += @(Get-ChildItem -Path "$env:ProgramFiles\$vendor\jdk-17*" -Directory -ErrorAction SilentlyContinue |
            Select-Object -ExpandProperty FullName)
    }
    foreach ($path in $paths) {
        if ((Test-Path -LiteralPath "$path\bin\jpackage.exe") -and
            (Test-Path -LiteralPath "$path\release") -and
            (Select-String -LiteralPath "$path\release" -Pattern '^JAVA_VERSION="17(\.|")' -Quiet) -and
            (Select-String -LiteralPath "$path\release" -Pattern '^OS_ARCH="(x86_64|amd64)"' -Quiet)) {
            return $path
        }
    }
    throw 'Install a Windows x64 JDK 17 with jpackage and add its bin directory to PATH.'
}

$jdk = Find-MonitorJdk17
Write-Host "JDK: $jdk"
$build = New-Item -ItemType Directory -Force -Path "$PSScriptRoot\build"
$release = New-Item -ItemType Directory -Force -Path "$PSScriptRoot\release"
if ($VulkanPreview -and !$release.LinkType) {
    $release = New-Item -ItemType Directory -Force -Path "$release\0.6.0-preview.7"
}
if ($build.LinkType -or $release.LinkType) { throw 'Expected local build and release directories.' }
$stage = (New-Item -ItemType Directory -Path "$build\package-$([guid]::NewGuid())").FullName
$classes = (New-Item -ItemType Directory -Path "$stage\classes").FullName
$bundle = (New-Item -ItemType Directory -Path "$stage\input").FullName

& "$PSScriptRoot\windows\build-wia.ps1" -Jdk $jdk
Copy-Item -LiteralPath "$build\native\lumawia.dll" -Destination $bundle
& "$PSScriptRoot\native\build.ps1" -WindowsOnly:$WindowsOnly
Copy-Item -LiteralPath "$build\native\luma_core.dll" -Destination $bundle
if ($VulkanPreview) {
    & "$PSScriptRoot\native\build.ps1" -Gpu -WindowsOnly
    Copy-Item -LiteralPath "$PSScriptRoot\native\gpu\target\release\examples\viewfinder.exe" -Destination $bundle
}
$sources = Get-ChildItem -LiteralPath "$PSScriptRoot\shared", "$PSScriptRoot\windows\dev" -Recurse -File -Filter '*.java'
& "$jdk\bin\javac.exe" --release 17 -encoding UTF-8 -d $classes $sources.FullName
if ($LASTEXITCODE) { throw "javac failed ($LASTEXITCODE)" }
& "$jdk\bin\jar.exe" --create --file "$bundle\monitor.jar" -C $classes . -C $PSScriptRoot web -C "$PSScriptRoot\windows" web
if ($LASTEXITCODE) { throw "jar failed ($LASTEXITCODE)" }
& "$jdk\bin\jpackage.exe" --type app-image --dest $stage --name $name --app-version 0.6.0 `
    --input $bundle --java-options '-Xms24m' --java-options '-Djava.library.path=$APPDIR' --main-jar monitor.jar --main-class dev.luma.monitor.Desktop `
    --add-modules 'java.base,java.desktop,java.prefs,jdk.httpserver'
if ($LASTEXITCODE -or !(Test-Path -LiteralPath "$stage\$name\$name.exe")) {
    throw "jpackage failed ($LASTEXITCODE)"
}

if (!$WindowsOnly) {
    $savedHome = $env:JAVA_HOME
    try {
        $env:JAVA_HOME = $jdk
        $flags = @('-PlumaNative=true')
        if ($VulkanPreview) {
            & "$PSScriptRoot\native\build.ps1" -Gpu -SurfaceProbe -CompactSurface
            $flags += '-PlumaSurface=true','-PlumaPreview=true'
        }
        & "$PSScriptRoot\gradlew.bat" --max-workers=2 -p "$PSScriptRoot\android" @flags assembleRelease lintDebug
        if ($LASTEXITCODE) { throw "Gradle failed ($LASTEXITCODE)" }
    } finally {
        $env:JAVA_HOME = $savedHome
    }
    Copy-Item -LiteralPath "$PSScriptRoot\android\build\outputs\apk\release\android-release.apk" -Destination "$stage\$name.apk"
}

Copy-Item -Recurse -LiteralPath "$PSScriptRoot\windows\LUMA Selection.lrplugin" -Destination "$stage\$name"
$archive = "$name Windows.zip"
[IO.Compression.ZipFile]::CreateFromDirectory("$stage\$name", "$stage\$archive", [IO.Compression.CompressionLevel]::Optimal, $true)

# Check every destination before publishing. Retain the previous set as a unit.
$outputs = @($name, $archive)
if (!$WindowsOnly) { $outputs += "$name.apk" }
foreach ($leaf in $outputs) {
    $target = Join-Path $release.FullName $leaf
    if (Test-Path -LiteralPath $target) {
        $old = Get-Item -LiteralPath $target
        if ($old.LinkType -or $old.FullName -ne $target -or ($old.PSIsContainer -ne ($leaf -eq $name)) -or
                ($old.PSIsContainer -and !(Test-Path -LiteralPath "$target\app\monitor.jar" -PathType Leaf))) {
            throw "Unexpected release path: $target"
        }
    }
}
$published = @()
try {
    foreach ($leaf in $outputs) {
        $target = Join-Path $release.FullName $leaf
        if (Test-Path -LiteralPath $target) {
            Move-Item -LiteralPath $target -Destination "$stage\previous-$leaf"
        }
    }
    foreach ($leaf in $outputs) {
        $target = Join-Path $release.FullName $leaf
        Move-Item -LiteralPath "$stage\$leaf" -Destination $target
        $published += $leaf
    }
} catch {
    foreach ($leaf in $published) {
        Move-Item -LiteralPath "$release\$leaf" -Destination "$stage\$leaf"
    }
    foreach ($leaf in $outputs) {
        if (Test-Path -LiteralPath "$stage\previous-$leaf") {
            Move-Item -LiteralPath "$stage\previous-$leaf" -Destination "$release\$leaf"
        }
    }
    throw
}
Write-Host "Built $($outputs -join ', ') in $release"
Write-Host "Build stage and any previous versions: $stage"
