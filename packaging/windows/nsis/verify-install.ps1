# Non-destructive verification of a per-user WhatIsThis install.
#
# Checks the NSIS layout contract (GUI/CLI/MCP/update helper/menu DLL/MSIX
# manifest), the HKCU registry fallback verbs (label, icon, MultiSelectModel,
# command) and the GUI-path app values, then runs `menu status`. READ-ONLY:
# nothing is installed, written or uninstalled — safe to run next to a working
# dev menu.
#
# The fallback verb target is `wit-menu-open.exe` (GUI subsystem, no console
# flash) when the bundle ships it, otherwise the legacy `what-is-this.exe`
# command; the verb is checked against whichever target is actually present.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File verify-install.ps1
#   powershell -ExecutionPolicy Bypass -File verify-install.ps1 -InstallDir "D:\Apps\WhatIsThis"
#
# Exit code 0 = all checks passed, 1 = at least one failure.
param(
  # Install directory; defaults to the Tauri per-user NSIS location
  # ($LOCALAPPDATA\<productName>; productName is "What is this", spaces
  # included — see tauri.conf.json).
  [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'What is this')
)

$ErrorActionPreference = 'Stop'
$script:failures = 0

function Add-Check {
  param([bool]$Ok, [string]$Name, [string]$Detail)
  if ($Ok) {
    Write-Host "  [ok]   $Name"
  } else {
    $script:failures += 1
    Write-Host "  [FAIL] $Name :: $Detail"
  }
}

# --- 0. Resolve the install dir (fall back to the registry GUI path) --------
if (-not (Test-Path -LiteralPath $InstallDir -PathType Container)) {
  $app = Get-ItemProperty -LiteralPath 'HKCU:\Software\LV24\WhatIsThis' -ErrorAction SilentlyContinue
  if ($app -and $app.GuiPath -and (Test-Path -LiteralPath $app.GuiPath -PathType Leaf)) {
    $InstallDir = Split-Path -Parent $app.GuiPath
    Write-Host "Default install dir not found; using the registry GuiPath parent."
  }
}
if (-not (Test-Path -LiteralPath $InstallDir -PathType Container)) {
  Write-Host "install dir not found: $InstallDir (pass -InstallDir <dir>)"
  exit 1
}
Write-Host "Install dir: $InstallDir"
Write-Host ""

# --- 1. Layout contract files -----------------------------------------------
Write-Host "Layout contract files:"
$expectedFiles = @(
  'WhatIsThis.exe',
  'what-is-this.exe',
  'what-is-this-mcp.exe',
  'wit-update-helper.exe',
  'WhatIsThis.Menu.dll',
  'msix\AppxManifest.xml',
  'msix\Assets\Square44x44Logo.png',
  'msix\Assets\Square150x150Logo.png',
  'msix\Assets\StoreLogo.png'
)
foreach ($rel in $expectedFiles) {
  $full = Join-Path $InstallDir $rel
  $present = Test-Path -LiteralPath $full -PathType Leaf
  $nonEmpty = $present -and ((Get-Item -LiteralPath $full).Length -gt 0)
  Add-Check $nonEmpty $rel "missing or empty"
}
$launcherPath = Join-Path $InstallDir 'wit-menu-open.exe'
$launcherPresent = Test-Path -LiteralPath $launcherPath -PathType Leaf
if ($launcherPresent) {
  Write-Host "  [ok]   wit-menu-open.exe (GUI-subsystem launcher)"
} else {
  # Incremental upgrade / bundle not yet shipping the launcher: the verb
  # still works through the console CLI, but it flashes a console window.
  Write-Host "  [warn] wit-menu-open.exe missing (legacy console fallback; rebuild -p wit-menu)"
}

# --- 2. PE headers must match the OS-native architecture ---------------------
# The COM surrogate is native, so on arm64 Windows an x64 DLL is dead even
# when the CLI runs as x64 under emulation. Read the machine-wide value, not
# the current process value.
Write-Host ""
$osArch = (Get-ItemProperty -LiteralPath 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment' -Name PROCESSOR_ARCHITECTURE -ErrorAction SilentlyContinue).PROCESSOR_ARCHITECTURE
$expectedMachine = if ($osArch -eq 'ARM64') { 0xAA64 } else { 0x8664 }
$expectedArch = if ($expectedMachine -eq 0xAA64) { 'arm64' } else { 'x64' }
Write-Host "$expectedArch PE headers:"
function Test-ExpectedPe {
  param([string]$Path, [int]$ExpectedMachine)
  try {
    $stream = [IO.File]::OpenRead($Path)
    try {
      $reader = New-Object IO.BinaryReader($stream)
      $stream.Position = 0x3C
      $peOffset = $reader.ReadInt32()
      if ($peOffset -le 0 -or ($peOffset + 6) -gt $stream.Length) { return $false }
      $stream.Position = $peOffset
      $signature = $reader.ReadBytes(4)   # "PE\0\0"
      $machine = $reader.ReadUInt16()
      return ($signature[0] -eq 0x50 -and $signature[1] -eq 0x45 -and $machine -eq $ExpectedMachine)
    } finally {
      $stream.Dispose()
    }
  } catch {
    return $false
  }
}
foreach ($name in @('WhatIsThis.exe', 'what-is-this.exe', 'what-is-this-mcp.exe', 'wit-update-helper.exe', 'WhatIsThis.Menu.dll', 'wit-menu-open.exe')) {
  $full = Join-Path $InstallDir $name
  if ($name -eq 'wit-menu-open.exe' -and -not (Test-Path -LiteralPath $full -PathType Leaf)) {
    continue # optional for legacy layouts, warned about above
  }
  Add-Check (Test-ExpectedPe $full $expectedMachine) "$name is $expectedArch" "PE header missing or not $expectedArch"
}

# --- 3. HKCU registry fallback verbs -----------------------------------------
Write-Host ""
Write-Host "HKCU registry fallback verbs:"
$guiPath = Join-Path $InstallDir 'WhatIsThis.exe'
$cliPath = Join-Path $InstallDir 'what-is-this.exe'
$verbTarget = if ($launcherPresent) { $launcherPath } else { $cliPath }
foreach ($root in @('*', 'Directory', 'Directory\Background')) {
  # Directory\Background receives the folder via %V; files/directories via %1.
  $placeholder = if ($root -eq 'Directory\Background') { '%V' } else { '%1' }
  $expectedCommand = '"' + $verbTarget + '" open --provider wit-menu "' + $placeholder + '"'
  $key = "HKCU:\Software\Classes\$root\shell\LV24WhatIsThis"
  $verb = Get-ItemProperty -LiteralPath $key -ErrorAction SilentlyContinue
  Add-Check ($null -ne $verb) "$key exists" "missing (run: what-is-this menu install --no-top-level)"
  if ($verb) {
    Add-Check (-not [string]::IsNullOrWhiteSpace($verb.MUIVerb)) "$root MUIVerb" "empty or missing"
    $expectedIcon = '"' + $guiPath + '",0'
    Add-Check ([string]$verb.Icon -ieq $expectedIcon) "$root Icon" "got '$($verb.Icon)', expected '$expectedIcon'"
    Add-Check ([string]$verb.MultiSelectModel -ieq 'Player') "$root MultiSelectModel" "got '$($verb.MultiSelectModel)', expected 'Player'"
    $command = (Get-ItemProperty -LiteralPath "$key\command" -ErrorAction SilentlyContinue).'(default)'
    Add-Check ([string]$command -ieq $expectedCommand) "$root command" "got '$command', expected '$expectedCommand'"
  }
}

# --- 4. GUI/DLL app values ----------------------------------------------------
Write-Host ""
Write-Host "App path values (HKCU\Software\LV24\WhatIsThis):"
$appValues = Get-ItemProperty -LiteralPath 'HKCU:\Software\LV24\WhatIsThis' -ErrorAction SilentlyContinue
Add-Check ($null -ne $appValues) 'app subkey exists' 'missing'
if ($appValues) {
  Add-Check ([string]$appValues.GuiPath -ieq $guiPath) 'GuiPath' "got '$($appValues.GuiPath)', expected '$guiPath'"
  $expectedDll = Join-Path $InstallDir 'WhatIsThis.Menu.dll'
  Add-Check ([string]$appValues.MenuDllPath -ieq $expectedDll) 'MenuDllPath' "got '$($appValues.MenuDllPath)', expected '$expectedDll'"
}

# --- 5. menu status (read-only) -----------------------------------------------
Write-Host ""
Write-Host "menu status:"
$status = & $cliPath menu status 2>&1 | Out-String
Write-Host $status.TrimEnd()
Add-Check ($status -match '(?m)^installed: yes\b') 'menu status: installed: yes' $status.TrimEnd()
Add-Check ($status -match '(?m)^fallback: yes\b') 'menu status: fallback: yes' $status.TrimEnd()
Add-Check ($status -match '(?m)^fallback background: yes\b') 'menu status: fallback background: yes' $status.TrimEnd()
Add-Check (-not ($status -match '(?m)^top-level: registered but broken')) 'menu status: top-level payload healthy' $status.TrimEnd()

# --- Summary ------------------------------------------------------------------
Write-Host ""
if ($script:failures -gt 0) {
  Write-Host "VERIFY-INSTALL: $script:failures check(s) FAILED"
  exit 1
}
Write-Host "VERIFY-INSTALL: all checks passed"
exit 0
