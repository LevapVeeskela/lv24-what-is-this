#Requires -Version 5.1
<#
.SYNOPSIS
  Pack the sparse-MSIX identity package (release path, needs a cert).

.DESCRIPTION
  Sparse manifest: /nv skips payload-path validation (payload lives in the
  external location, not the .msix). Sign afterwards, e.g.:
    signtool sign /fd SHA256 /a /f release.pfx /p <pw> out\LV24.WhatIsThis.msix
  Requires Windows SDK 10.0.26100 (makeappx.exe). Publisher CN=LV24 must
  match Identity/@Publisher exactly; use dev-cert.ps1 notes for a dev cert.
#>
[CmdletBinding()]
param(
  [string]$Out = (Join-Path (Split-Path (Split-Path (Split-Path $PSScriptRoot -Parent) -Parent) -Parent) 'out\LV24.WhatIsThis.msix')
)
$ErrorActionPreference = 'Stop'
$makeappx = 'C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\makeappx.exe'
if (-not (Test-Path $makeappx)) { throw "makeappx.exe not found at $makeappx" }
New-Item -ItemType Directory -Force (Split-Path $Out -Parent) | Out-Null
& $makeappx pack /o /nv /d $PSScriptRoot /p $Out
