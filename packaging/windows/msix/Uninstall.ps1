#Requires -Version 5.1
<#
.SYNOPSIS
  Remove the WhatIsThis sparse-MSIX package registration.

.DESCRIPTION
  Order mirrors wit-shell uninstall: package first, then the HKCU registry
  fallback verbs, then the menu cache. Prefer `what-is-this menu uninstall`;
  this script is the manual fallback.
#>
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'

Get-AppxPackage -Name LV24.WhatIsThis | Remove-AppxPackage
foreach ($root in @('*\shell\LV24WhatIsThis', 'Directory\shell\LV24WhatIsThis')) {
  $key = "HKCU:\Software\Classes\$root"
  if (Test-Path $key) { Remove-Item -Recurse -Force $key }
}
$cache = Join-Path $env:LOCALAPPDATA 'LV24\WhatIsThis\menu-cache.json'
if (Test-Path $cache) { Remove-Item -Force $cache }
Write-Host 'Uninstalled.'
