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

foreach ($stale in (Get-ChildItem -LiteralPath $installDir -Filter "*.old*" -File -ErrorAction SilentlyContinue)) {
    Remove-Item -LiteralPath $stale.FullName -Force -ErrorAction SilentlyContinue
}

function Install-FileSafe([string]$Src, [string]$Dst) {
    if (Test-Path -LiteralPath $Dst) {
        $srcHash = (Get-FileHash -LiteralPath $Src -Algorithm SHA256).Hash
        $dstHash = (Get-FileHash -LiteralPath $Dst -Algorithm SHA256).Hash
        if ($srcHash -eq $dstHash) {
            return
        }
    }
    try {
        Copy-Item -LiteralPath $Src -Destination $Dst -Force
    } catch [System.IO.IOException] {
        $backup = "$Dst.old"
        if (Test-Path -LiteralPath $backup) {
            Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue
            if (Test-Path -LiteralPath $backup) {
                $backup = "$Dst.old.$PID"
            }
        }
        Move-Item -LiteralPath $Dst -Destination $backup -Force
        Copy-Item -LiteralPath $Src -Destination $Dst -Force
    }
}

Install-FileSafe $SourceExe $installExe
$sourceDir = Split-Path -Parent $SourceExe
$staleDml = Join-Path $installDir "DirectML.dll"
if (Test-Path -LiteralPath $staleDml) {
    Remove-Item -LiteralPath $staleDml -Force -ErrorAction SilentlyContinue
}
$staleLumenDir = Join-Path $env:LOCALAPPDATA "LumenView"
if (Test-Path -LiteralPath $staleLumenDir) {
    Remove-Item -LiteralPath $staleLumenDir -Recurse -Force -ErrorAction SilentlyContinue
}
$uninstallScriptSrc = Join-Path $PSScriptRoot "unregister-windows-default.ps1"
$uninstallScriptDst = Join-Path $installDir "unregister-windows-default.ps1"
if (Test-Path -LiteralPath $uninstallScriptSrc) {
    Copy-Item -LiteralPath $uninstallScriptSrc -Destination $uninstallScriptDst -Force
}

$imageExts = @(
    ".jpg", ".jpeg", ".jfif", ".jpe", ".png", ".apng", ".gif", ".webp", ".bmp", ".ico",
    ".tif", ".tiff", ".tga", ".qoi", ".ppm", ".pgm", ".pbm", ".avif", ".heic", ".heif", ".jxl"
)
$videoExts = @(
    ".mp4", ".mkv", ".webm", ".mov", ".avi", ".wmv", ".flv", ".m4v",
    ".mpg", ".mpeg", ".ts", ".m2ts", ".mts", ".3gp", ".ogv"
)

$openCmd = "`"$installExe`" `"%1`""
$iconVal = "$installExe,0"
$hkcu = [Microsoft.Win32.Registry]::CurrentUser

function Set-RegString([string]$SubKey, [string]$Name, [string]$Value) {
    $k = $hkcu.CreateSubKey($SubKey, $true)
    try {
        $k.SetValue($Name, $Value, [Microsoft.Win32.RegistryValueKind]::String)
    } finally {
        $k.Dispose()
    }
}

function Set-RegDword([string]$SubKey, [string]$Name, [int]$Value) {
    $k = $hkcu.CreateSubKey($SubKey, $true)
    try {
        $k.SetValue($Name, $Value, [Microsoft.Win32.RegistryValueKind]::DWord)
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
Set-RegString "Software\Classes\Applications\fuwMediaReproducer.exe\DefaultIcon" "" $iconVal
Set-RegString "Software\Classes\Applications\fuwMediaReproducer.exe\shell\open\command" "" $openCmd
foreach ($ext in ($imageExts + $videoExts)) {
    Set-RegString "Software\Classes\Applications\fuwMediaReproducer.exe\SupportedTypes" $ext ""
}

# 3. Capabilities and RegisteredApplications
Set-RegString "Software\fuwMediaReproducer\Capabilities" "ApplicationName" "fuwMediaReproducer"
Set-RegString "Software\fuwMediaReproducer\Capabilities" "ApplicationDescription" "Fast, 100% private, pure-Rust native image & video viewer"

function Test-HasUserChoice([string]$ext) {
    $subKeys = @(
        "Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\$ext\UserChoice",
        "Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\$ext\UserChoiceLatest",
        "Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\$ext\UserChoiceLatest\ProgId"
    )
    foreach ($sub in $subKeys) {
        $k = $hkcu.OpenSubKey($sub, $false)
        if ($null -ne $k) {
            try {
                $val = $k.GetValue("ProgId", $null)
                if ($val -is [string] -and -not [string]::IsNullOrWhiteSpace($val)) {
                    return $true
                }
            } finally {
                $k.Dispose()
            }
        }
    }
    return $false
}

$autoDefaultExts = @()
$extGroups = @(
    @{ Exts = $imageExts; ProgId = "fuwMediaReproducer.Image" },
    @{ Exts = $videoExts; ProgId = "fuwMediaReproducer.Video" }
)

foreach ($group in $extGroups) {
    $progId = $group.ProgId
    foreach ($ext in $group.Exts) {
        Set-RegString "Software\fuwMediaReproducer\Capabilities\FileAssociations" $ext $progId
        $owp = $hkcu.CreateSubKey("Software\Classes\$ext\OpenWithProgids", $true)
        try {
            $owp.SetValue($progId, [byte[]]@(), [Microsoft.Win32.RegistryValueKind]::None)
        } finally {
            $owp.Dispose()
        }
        if (-not (Test-HasUserChoice $ext)) {
            Set-RegString "Software\Classes\$ext" "" $progId
            $autoDefaultExts += $ext
        }
    }
}

Set-RegString "Software\RegisteredApplications" "fuwMediaReproducer" "Software\fuwMediaReproducer\Capabilities"

# 3b. Redirect legacy pre-rename LumenView associations so Windows 11 UserChoiceLatest
# entries pointing to lumenview.exe / LumenView.* launch the current fuwMediaReproducer.exe.
$hkcu.DeleteValue("Software\RegisteredApplications\LumenView", $false) 2>$null
foreach ($legacyKey in @("Software\Classes\LumenView.Image", "Software\Classes\LumenView.Video")) {
    if ($null -ne ($k = $hkcu.OpenSubKey($legacyKey, $false))) {
        $k.Dispose()
        Set-RegString "$legacyKey\DefaultIcon" "" $iconVal
        Set-RegString "$legacyKey\shell\open\command" "" $openCmd
    }
}
if ($null -ne ($k = $hkcu.OpenSubKey("Software\Classes\Applications\lumenview.exe", $false))) {
    $k.Dispose()
    Set-RegString "Software\Classes\Applications\lumenview.exe" "FriendlyAppName" "fuwMediaReproducer"
    Set-RegString "Software\Classes\Applications\lumenview.exe\DefaultIcon" "" $iconVal
    Set-RegString "Software\Classes\Applications\lumenview.exe\shell\open\command" "" $openCmd
}

# 4. Start Menu shortcut & Installed Apps entry
$startMenuDir = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs"
New-Item -ItemType Directory -Path $startMenuDir -Force | Out-Null
$shortcutPath = Join-Path $startMenuDir "fuwMediaReproducer.lnk"
if (Test-Path -LiteralPath $shortcutPath) {
    Remove-Item -LiteralPath $shortcutPath -Force -ErrorAction SilentlyContinue
}
$wsh = New-Object -ComObject WScript.Shell
$shortcut = $wsh.CreateShortcut($shortcutPath)
$shortcut.TargetPath = $installExe
$shortcut.WorkingDirectory = $installDir
$shortcut.IconLocation = "$installExe,0"
$shortcut.Description = "fuwMediaReproducer — Private image & video viewer"
$shortcut.Save()

$uninstallKey = "Software\Microsoft\Windows\CurrentVersion\Uninstall\fuwMediaReproducer"
$uninstallCmd = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$uninstallScriptDst`""
Set-RegString $uninstallKey "DisplayName" "fuwMediaReproducer"
Set-RegString $uninstallKey "DisplayVersion" "1.0.0"
Set-RegString $uninstallKey "Publisher" "Mario Onetti"
Set-RegString $uninstallKey "DisplayIcon" $installExe
Set-RegString $uninstallKey "InstallLocation" $installDir
Set-RegString $uninstallKey "UninstallString" $uninstallCmd
Set-RegDword $uninstallKey "NoModify" 1
Set-RegDword $uninstallKey "NoRepair" 1

# 5. Notify Windows Shell
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class FuwShellNotify {
    [DllImport("shell32.dll")]
    public static extern void SHChangeNotify(int wEventId, uint uFlags, IntPtr dwItem1, IntPtr dwItem2);
}
"@
$shortcutPtr = [System.Runtime.InteropServices.Marshal]::StringToHGlobalUni($shortcutPath)
try {
    [FuwShellNotify]::SHChangeNotify(0x00002000, 0x0005, $shortcutPtr, [IntPtr]::Zero)
} finally {
    [System.Runtime.InteropServices.Marshal]::FreeHGlobal($shortcutPtr)
}
[FuwShellNotify]::SHChangeNotify(0x08000000, 0x0000, [IntPtr]::Zero, [IntPtr]::Zero)

Write-Host "fuwMediaReproducer installed at: $installExe"
Write-Host "Start Menu shortcut: $shortcutPath"
Write-Host "Registered formats: $($imageExts.Count) image + $($videoExts.Count) video ($($imageExts.Count + $videoExts.Count) total)"
Write-Host "Per-user fallback defaults assigned ($($autoDefaultExts.Count)): $($autoDefaultExts -join ', ')"

if (-not $NoOpenSettings) {
    Start-Process "ms-settings:defaultapps?registeredAppUser=fuwMediaReproducer"
}
