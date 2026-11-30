# Placeholder 1x1 PNG assets for the sparse MSIX manifest (branding is a
# later owner task). Run once: powershell -File make-assets.ps1
$ErrorActionPreference = 'Stop'
$dir = Join-Path $PSScriptRoot 'Assets'
New-Item -ItemType Directory -Force $dir | Out-Null
$png = [Convert]::FromBase64String('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==')
foreach ($name in @('Square44x44Logo.png', 'Square150x150Logo.png', 'StoreLogo.png')) {
  [IO.File]::WriteAllBytes((Join-Path $dir $name), $png)
}
Get-ChildItem $dir
