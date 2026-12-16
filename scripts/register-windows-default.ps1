<#
.SYNOPSIS
    Installs fuwMediaReproducer.exe into %LOCALAPPDATA%\fuwMediaReproducer and
    registers it in Windows 11 for supported image and video extensions (HKCU).
#>
[CmdletBinding()]
param(
    [string]$SourceExe = "",
    [switch]$NoOpenSettings
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($SourceExe)) {
    $SourceExe = Join-Path (Split-Path -Parent $PSScriptRoot) "target\release\fuwMediaReproducer.exe"
}

if (-not (Test-Path -LiteralPath $SourceExe)) {
    throw "Executable not found at '$SourceExe'. Build first with: cargo build --release"
}

$installDir = Join-Path $env:LOCALAPPDATA "fuwMediaReproducer"
$installExe = Join-Path $installDir "fuwMediaReproducer.exe"
New-Item -ItemType Directory -Path $installDir -Force | Out-Null
Copy-Item -LiteralPath $SourceExe -Destination $installExe -Force

$imageExts = @(
    ".jpg", ".jpeg", ".png", ".gif", ".webp", ".bmp", ".ico", ".tif", ".tiff",
    ".tga", ".qoi", ".ppm", ".pgm", ".pbm", ".avif", ".heic", ".heif", ".jxl"
)
$videoExts = @(
    ".mp4", ".mkv", ".webm", ".mov", ".avi", ".wmv", ".flv", ".m4v",
    ".mpg", ".mpeg", ".ts", ".3gp", ".ogv"
)

$openCmd = "`"$installExe`" `"%1`""
$iconVal = "`"$installExe`",0"
$hkcu = [Microsoft.Win32.Registry]::CurrentUser

function Set-RegString([string]$SubKey, [string]$Name, [string]$Value) {
    $k = $hkcu.CreateSubKey($SubKey, $true)
    try {
        $k.SetValue($Name, $Value, [Microsoft.Win32.RegistryValueKind]::String)
    } finally {
        $k.Dispose()
    }
}

# 1. Image & video ProgIDs
Set-RegString "Software\Classes\fuwMediaReproducer.Image" "" "Image (fuwMediaReproducer)"
Set-RegString "Software\Classes\fuwMediaReproducer.Image" "FriendlyTypeName" "Image (fuwMediaReproducer)"
Set-RegString "Software\Classes\fuwMediaReproducer.Image\DefaultIcon" "" $iconVal
Set-RegString "Software\Classes\fuwMediaReproducer.Image\shell\open\command" "" $openCmd

Set-RegString "Software\Classes\fuwMediaReproducer.Video" "" "Video (fuwMediaReproducer)"
Set-RegString "Software\Classes\fuwMediaReproducer.Video" "FriendlyTypeName" "Video (fuwMediaReproducer)"
Set-RegString "Software\Classes\fuwMediaReproducer.Video\DefaultIcon" "" $iconVal
Set-RegString "Software\Classes\fuwMediaReproducer.Video\shell\open\command" "" $openCmd

# 2. Applications\fuwMediaReproducer.exe + SupportedTypes
Set-RegString "Software\Classes\Applications\fuwMediaReproducer.exe" "FriendlyAppName" "fuwMediaReproducer"
Set-RegString "Software\Classes\Applications\fuwMediaReproducer.exe\shell\open\command" "" $openCmd
foreach ($ext in ($imageExts + $videoExts)) {
    Set-RegString "Software\Classes\Applications\fuwMediaReproducer.exe\SupportedTypes" $ext ""
}

# 3. Capabilities and RegisteredApplications
Set-RegString "Software\fuwMediaReproducer\Capabilities" "ApplicationName" "fuwMediaReproducer"
Set-RegString "Software\fuwMediaReproducer\Capabilities" "ApplicationDescription" "Fast, 100% private, pure-Rust native image & video viewer"

foreach ($ext in $imageExts) {
    Set-RegString "Software\fuwMediaReproducer\Capabilities\FileAssociations" $ext "fuwMediaReproducer.Image"
    $owp = $hkcu.CreateSubKey("Software\Classes\$ext\OpenWithProgids", $true)
    try {
        $owp.SetValue("fuwMediaReproducer.Image", [byte[]]@(), [Microsoft.Win32.RegistryValueKind]::None)
    } finally {
        $owp.Dispose()
    }
}

foreach ($ext in $videoExts) {
    Set-RegString "Software\fuwMediaReproducer\Capabilities\FileAssociations" $ext "fuwMediaReproducer.Video"
    $owp = $hkcu.CreateSubKey("Software\Classes\$ext\OpenWithProgids", $true)
    try {
        $owp.SetValue("fuwMediaReproducer.Video", [byte[]]@(), [Microsoft.Win32.RegistryValueKind]::None)
    } finally {
        $owp.Dispose()
    }
}

Set-RegString "Software\RegisteredApplications" "fuwMediaReproducer" "Software\fuwMediaReproducer\Capabilities"

# 4. Notify Windows Shell
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class FuwShellNotify {
    [DllImport("shell32.dll")]
    public static extern void SHChangeNotify(int wEventId, uint uFlags, IntPtr dwItem1, IntPtr dwItem2);
}
"@
[FuwShellNotify]::SHChangeNotify(0x08000000, 0x0000, [IntPtr]::Zero, [IntPtr]::Zero)

Write-Host "fuwMediaReproducer installed at: $installExe"
Write-Host "Registered formats: $($imageExts.Count) image + $($videoExts.Count) video"

if (-not $NoOpenSettings) {
    Start-Process "ms-settings:defaultapps?registeredAppUser=fuwMediaReproducer"
}
