<#
.SYNOPSIS
    Removes fuwMediaReproducer file-association registration from HKCU.
#>
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$exts = @(
    ".jpg", ".jpeg", ".png", ".gif", ".webp", ".bmp", ".ico", ".tif", ".tiff",
    ".tga", ".qoi", ".ppm", ".pgm", ".pbm", ".avif", ".heic", ".heif", ".jxl",
    ".mp4", ".mkv", ".webm", ".mov", ".avi", ".wmv", ".flv", ".m4v",
    ".mpg", ".mpeg", ".ts", ".3gp", ".ogv"
)

$hkcu = [Microsoft.Win32.Registry]::CurrentUser

$regApps = $hkcu.OpenSubKey("Software\RegisteredApplications", $true)
if ($null -ne $regApps) {
    try {
        $regApps.DeleteValue("fuwMediaReproducer", $false)
    } finally {
        $regApps.Dispose()
    }
}

foreach ($sub in @(
    "Software\fuwMediaReproducer",
    "Software\Classes\Applications\fuwMediaReproducer.exe",
    "Software\Classes\fuwMediaReproducer.Image",
    "Software\Classes\fuwMediaReproducer.Video"
)) {
    $hkcu.DeleteSubKeyTree($sub, $false)
}

foreach ($ext in $exts) {
    $owp = $hkcu.OpenSubKey("Software\Classes\$ext\OpenWithProgids", $true)
    if ($null -ne $owp) {
        try {
            $owp.DeleteValue("fuwMediaReproducer.Image", $false)
            $owp.DeleteValue("fuwMediaReproducer.Video", $false)
        } finally {
            $owp.Dispose()
        }
    }
}

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class FuwShellNotifyRemove {
    [DllImport("shell32.dll")]
    public static extern void SHChangeNotify(int wEventId, uint uFlags, IntPtr dwItem1, IntPtr dwItem2);
}
"@
[FuwShellNotifyRemove]::SHChangeNotify(0x08000000, 0x0000, [IntPtr]::Zero, [IntPtr]::Zero)

Write-Host "Removed fuwMediaReproducer registration from HKCU."
