# Generate from the exact Cargo lock and registry files used for this target.
param([Parameter(Mandatory)][string]$Target,[Parameter(Mandatory)][string]$OutFile)
$ErrorActionPreference = 'Stop'
$metadata = & cargo.exe metadata --manifest-path "$PSScriptRoot/Cargo.toml" --locked --offline --format-version 1 --filter-platform $Target
if ($LASTEXITCODE) { throw 'Unable to inspect locked Cargo dependencies' }
$packages = ($metadata | ConvertFrom-Json -AsHashtable).packages | Where-Object source | Sort-Object name, version
$groups = [ordered]@{}
$apache = $null
foreach ($p in $packages) {
    $base = Split-Path -Parent $p.manifest_path
    $label = "$($p.name) $($p.version)"
    if ($p.name -eq 'libusb1-sys') {
        # The Rust bindings and the statically linked C library ship under different licenses.
        $version = Get-Content -LiteralPath "$base/libusb/libusb/version.h" -Raw
        $usbVersion = foreach ($part in 'MAJOR','MINOR','MICRO') {
            if ($version -notmatch "(?m)^#define LIBUSB_$part\s+(\d+)") { throw 'Unknown vendored libusb version' }
            $Matches[1]
        }
        $license = (Get-Content -LiteralPath "$base/libusb/COPYING" -Raw -Encoding utf8).Trim()
        $authors = (Get-Content -LiteralPath "$base/libusb/AUTHORS" -Raw -Encoding utf8).Trim()
        $groups["$authors`n`n$license"] = @("libusb $($usbVersion -join '.') | LGPL-2.1-or-later | https://github.com/libusb/libusb")
    }
    $notes = Get-ChildItem -LiteralPath $base -File | Where-Object { $_.Name -match '^(LICENSE|COPYRIGHT|COPYING|NOTICES?)' } | Sort-Object Name
    foreach ($n in $notes) {
        if ($n.Name -match 'GPLv2|^COPYING$') { continue }
        $contents = (Get-Content -LiteralPath $n.FullName -Encoding utf8 -Raw).Trim().Replace("`r`n", "`n")
        if ($n.Name -match 'APACHE' -and !$apache -and $contents.Contains('Version 2.0')) { $apache = $contents }
        if (!$groups.Contains($contents)) { $groups[$contents] = [Collections.Generic.List[string]]::new() }
        $groups[$contents].Add($label)
    }
}
foreach ($p in $packages) {
    $base = Split-Path -Parent $p.manifest_path
    if (Get-ChildItem -LiteralPath $base -File | Where-Object Name -Match '^LICEN[CS]E') { continue }
    if (!$apache -or $p.license -notmatch 'Apache-2\.0') { throw "Check the license for $($p.name)" }
    $groups[$apache].Add("$($p.name) $($p.version)")
}
$lines = @(
    "LUMA Monitor 1.0 Native | $Target"
    'The application is GPL-3.0-only. These notices describe its dependencies.'
    'The Grand Teton image by David Restivo, National Park Service, is in the public domain.'
    ''
    foreach ($p in $packages) { "$($p.name) $($p.version) | $($p.license) | $($p.repository)" }
    foreach ($entry in $groups.GetEnumerator()) {
        ''
        ($entry.Value -join ', ')
        '---------------------------------------'
        $entry.Key
    }
)
Set-Content -LiteralPath $OutFile -Value $lines -Encoding utf8NoBOM
