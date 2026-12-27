[CmdletBinding()]
param([string]$Jdk = (Split-Path -Parent (Split-Path -Parent (Get-Command javac.exe).Source)))
$ErrorActionPreference = 'Stop'
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (!$vs) { throw 'Install Visual Studio C++ Build Tools and the Windows SDK' }
if (!(Test-Path -LiteralPath "$Jdk\include\jni.h")) { throw 'Set -Jdk to a 64-bit JDK 17+ directory' }
Import-Module "$vs\Common7\Tools\Microsoft.VisualStudio.DevShell.dll"
Enter-VsDevShell -VsInstallPath $vs -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64 -no_logo'
$output = New-Item -ItemType Directory -Force -Path "$PSScriptRoot\..\build\native"
Push-Location -LiteralPath $output.FullName
try {
    & cl.exe /nologo /std:c++17 /W4 /O2 /MT /LD /EHsc /utf-8 "/I$Jdk\include" "/I$Jdk\include\win32" `
        "$PSScriptRoot\wia.cpp" "$PSScriptRoot\thumbnail.cpp" "$PSScriptRoot\catalog.cpp" /Fe:lumawia.dll /link ole32.lib oleaut32.lib wiaguid.lib windowscodecs.lib winsqlite3.lib
    if ($LASTEXITCODE) { throw "WIA build failed ($LASTEXITCODE)" }
} finally {
    Pop-Location
}
