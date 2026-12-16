<#
.SYNOPSIS
    Instala lumenview.exe en %LOCALAPPDATA%\LumenView y lo registra en Windows 11
    como aplicación compatible para imágenes y vídeos (HKCU, sin modificar UserChoice).
#>
[CmdletBinding()]
param(
    [string]$SourceExe = "",
    [switch]$NoOpenSettings
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($SourceExe)) {
    $SourceExe = Join-Path (Split-Path -Parent $PSScriptRoot) "target\release\lumenview.exe"
}

if (-not (Test-Path -LiteralPath $SourceExe)) {
    throw "No se encontró el ejecutable en '$SourceExe'. Compila primero con: cargo build --release"
}

$installDir = Join-Path $env:LOCALAPPDATA "LumenView"
$installExe = Join-Path $installDir "lumenview.exe"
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

# 1. ProgIDs para imágenes y vídeos
Set-RegString "Software\Classes\LumenView.Image" "" "Imagen (LumenView)"
Set-RegString "Software\Classes\LumenView.Image" "FriendlyTypeName" "Imagen (LumenView)"
Set-RegString "Software\Classes\LumenView.Image\DefaultIcon" "" $iconVal
Set-RegString "Software\Classes\LumenView.Image\shell\open\command" "" $openCmd

Set-RegString "Software\Classes\LumenView.Video" "" "Vídeo (LumenView)"
Set-RegString "Software\Classes\LumenView.Video" "FriendlyTypeName" "Vídeo (LumenView)"
Set-RegString "Software\Classes\LumenView.Video\DefaultIcon" "" $iconVal
Set-RegString "Software\Classes\LumenView.Video\shell\open\command" "" $openCmd

# 2. Applications\lumenview.exe + SupportedTypes
Set-RegString "Software\Classes\Applications\lumenview.exe" "FriendlyAppName" "LumenView"
Set-RegString "Software\Classes\Applications\lumenview.exe\shell\open\command" "" $openCmd
foreach ($ext in ($imageExts + $videoExts)) {
    Set-RegString "Software\Classes\Applications\lumenview.exe\SupportedTypes" $ext ""
}

# 3. Capabilities y RegisteredApplications
Set-RegString "Software\LumenView\Capabilities" "ApplicationName" "LumenView"
Set-RegString "Software\LumenView\Capabilities" "ApplicationDescription" "Visor nativo, rápido y 100 % privado de imágenes y vídeos"

foreach ($ext in $imageExts) {
    Set-RegString "Software\LumenView\Capabilities\FileAssociations" $ext "LumenView.Image"
    $owp = $hkcu.CreateSubKey("Software\Classes\$ext\OpenWithProgids", $true)
    try {
        $owp.SetValue("LumenView.Image", [byte[]]@(), [Microsoft.Win32.RegistryValueKind]::None)
    } finally {
        $owp.Dispose()
    }
}

foreach ($ext in $videoExts) {
    Set-RegString "Software\LumenView\Capabilities\FileAssociations" $ext "LumenView.Video"
    $owp = $hkcu.CreateSubKey("Software\Classes\$ext\OpenWithProgids", $true)
    try {
        $owp.SetValue("LumenView.Video", [byte[]]@(), [Microsoft.Win32.RegistryValueKind]::None)
    } finally {
        $owp.Dispose()
    }
}

Set-RegString "Software\RegisteredApplications" "LumenView" "Software\LumenView\Capabilities"

# 4. Notificar al Explorador de Windows el cambio de asociaciones
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class LumenShellNotify {
    [DllImport("shell32.dll")]
    public static extern void SHChangeNotify(int wEventId, uint uFlags, IntPtr dwItem1, IntPtr dwItem2);
}
"@
[LumenShellNotify]::SHChangeNotify(0x08000000, 0x0000, [IntPtr]::Zero, [IntPtr]::Zero)

Write-Host "LumenView instalado en: $installExe"
Write-Host "Formatos registrados: $($imageExts.Count) de imagen + $($videoExts.Count) de vídeo"

if (-not $NoOpenSettings) {
    Start-Process "ms-settings:defaultapps?registeredAppUser=LumenView"
}
