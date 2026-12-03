# Run only on a disposable GitHub-hosted Windows runner, never a user's PC.
param(
    [Parameter(Mandatory=$true)][string]$Installer,
    [Parameter(Mandatory=$true)][string]$ReleaseDir
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'Installer smoke requires a disposable GitHub-hosted Windows runner'
}
$installerPath = (Resolve-Path -LiteralPath $Installer).Path
$releasePath = (Resolve-Path -LiteralPath $ReleaseDir).Path
$keys = @(
    'HKCU:\Software\Classes\*\shell\LV24WhatIsThis',
    'HKCU:\Software\Classes\Directory\shell\LV24WhatIsThis',
    'HKCU:\Software\Classes\Directory\Background\shell\LV24WhatIsThis'
)
$appKey = 'HKCU:\Software\LV24\WhatIsThis'
function ExistingInstall {
    @(Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*' -ErrorAction SilentlyContinue |
        Where-Object { $_.DisplayName -eq 'What is this' }).Count -gt 0
}
if ((ExistingInstall) -or (Test-Path -LiteralPath $appKey) -or
    (Get-Process WhatIsThis,what-is-this,what-is-this-mcp -ErrorAction SilentlyContinue) -or
    (Get-AppxPackage -Name LV24.WhatIsThis) -or
    (Test-Path -LiteralPath (Join-Path $env:LOCALAPPDATA 'What is this'))) {
    throw 'Existing installation detected; refusing destructive smoke'
}
foreach ($key in $keys) {
    if (Test-Path -LiteralPath $key) { throw 'Existing Explorer registration detected' }
}
$root = Join-Path $env:RUNNER_TEMP ('wit-installer-smoke-' + [guid]::NewGuid().ToString('N'))
$install = Join-Path $root 'install'
New-Item -ItemType Directory -Path $root | Out-Null
$env:WIT_CONFIG_DIR = Join-Path $root 'config'
$env:WIT_NO_UPDATE = '1'
$env:WIT_KEYRING_DISABLED = '1'
$uninstaller = Join-Path $install 'uninstall.exe'
$payload = @{
    'WhatIsThis.exe' = 'WhatIsThis.exe'
    'what-is-this.exe' = 'what-is-this.exe'
    'what-is-this-mcp.exe' = 'what-is-this-mcp.exe'
    'wit-update-helper.exe' = 'wit-update-helper.exe'
    'wit-menu-open.exe' = 'wit-menu-open.exe'
    'WhatIsThis.Menu.dll' = 'wit_menu.dll'
}
try {
    # NSIS requires /D to be the final argument, with no quotes in its value.
    $process = Start-Process -FilePath $installerPath -ArgumentList ('/S /D=' + $install) -PassThru -Wait
    if ($process.ExitCode -ne 0) { throw "Installer failed: $($process.ExitCode)" }
    if (-not (Test-Path -LiteralPath $uninstaller -PathType Leaf)) { throw 'Expected isolated uninstaller missing' }
    & powershell.exe -NoProfile -File (Join-Path $PSScriptRoot 'verify-install.ps1') -InstallDir $install
    if ($LASTEXITCODE -ne 0) { throw 'Installed layout or registry verification failed' }
    foreach ($name in $payload.Keys) {
        $actual = (Get-FileHash -LiteralPath (Join-Path $install $name) -Algorithm SHA256).Hash
        $expected = (Get-FileHash -LiteralPath (Join-Path $releasePath $payload[$name]) -Algorithm SHA256).Hash
        if ($actual -ne $expected) { throw "Installed payload differs from staged release: $name" }
    }
    if (-not (ExistingInstall)) { throw 'Uninstall registry entry missing' }
    Write-Host 'NSIS_INSTALL=PASS'
    $process = Start-Process -FilePath $uninstaller -ArgumentList '/S' -PassThru -Wait
    if ($process.ExitCode -ne 0) { throw "Uninstaller failed: $($process.ExitCode)" }
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    while ((Test-Path -LiteralPath $uninstaller) -and [DateTime]::UtcNow -lt $deadline) {
        Start-Sleep -Milliseconds 250
    }
    foreach ($key in $keys) {
        if (Test-Path -LiteralPath $key) { throw 'Explorer registration survived uninstall' }
    }
    if (ExistingInstall) { throw 'Uninstall registry entry survived' }
    $app = Get-ItemProperty -LiteralPath $appKey -ErrorAction SilentlyContinue
    if ($app -and ($app.GuiPath -or $app.MenuDllPath)) { throw 'Application path registration survived' }
    foreach ($name in $payload.Keys) {
        if (Test-Path -LiteralPath (Join-Path $install $name)) { throw "Installed payload survived: $name" }
    }
    if (Test-Path -LiteralPath $uninstaller) { throw 'Uninstaller survived' }
    Write-Host 'NSIS_UNINSTALL=PASS'
} finally {
    # Cleanup only this runner's explicitly created test installation.
    if (Test-Path -LiteralPath $uninstaller -PathType Leaf) {
        Start-Process -FilePath $uninstaller -ArgumentList '/S' -Wait | Out-Null
    }
    if (Test-Path -LiteralPath $root) {
        Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
    }
}
