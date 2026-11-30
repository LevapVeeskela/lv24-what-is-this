#Requires -Version 5.1
<#
.SYNOPSIS
  Developer install of the WhatIsThis sparse-MSIX top-level context menu.

.DESCRIPTION
  Registers packaging/windows/msix/AppxManifest.xml with
  Add-AppxPackage -Register (loose, unsigned — no packaging, no signing, no
  version bump). Requires Developer Mode (one-time, admin):
    reg add "HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock" /t REG_DWORD /f /v AllowDevelopmentWithoutDevLicense /d 1
  Non-elevated afterwards. Restart Explorer if the menu is stale:
    Stop-Process -Name explorer -Force

.PARAMETER ExternalLocation
  Absolute directory holding WhatIsThis.exe, what-is-this.exe and
  WhatIsThis.Menu.dll. Defaults to <repo>\target\release.

.PARAMETER Manifest
  Defaults to AppxManifest.xml next to this script.
#>
[CmdletBinding()]
param(
  [string]$ExternalLocation = (Join-Path (Split-Path (Split-Path (Split-Path $PSScriptRoot -Parent) -Parent) -Parent) 'target\release'),
  [string]$Manifest = (Join-Path $PSScriptRoot 'AppxManifest.xml')
)
$ErrorActionPreference = 'Stop'

$devMode = (Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock' -Name AllowDevelopmentWithoutDevLicense -ErrorAction SilentlyContinue).AllowDevelopmentWithoutDevLicense
if ($devMode -ne 1) {
  throw 'Developer Mode is required for the top-level menu. Enable it once (admin): reg add "HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock" /t REG_DWORD /f /v AllowDevelopmentWithoutDevLicense /d 1'
}
foreach ($file in @('WhatIsThis.exe', 'what-is-this.exe', 'WhatIsThis.Menu.dll')) {
  if (-not (Test-Path (Join-Path $ExternalLocation $file))) {
    throw "Missing $file in $ExternalLocation. Build first (cargo build -p wit-cli -p wit-menu --release and the desktop app), or pass -ExternalLocation explicitly."
  }
}

Add-AppxPackage -Register $Manifest -ExternalLocation $ExternalLocation
Get-AppxPackage -Name LV24.WhatIsThis | Select-Object Name, Version, InstallLocation, IsDevelopmentMode
Write-Host 'Registered. Restart Explorer if the menu is stale: Stop-Process -Name explorer -Force'
