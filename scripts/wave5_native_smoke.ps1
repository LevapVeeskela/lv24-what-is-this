param([Parameter(Mandatory=$true)][string]$Exe,
      [Parameter(Mandatory=$true)][string]$Fixture,
      [Parameter(Mandatory=$true)][string]$ConfigDir)
$ErrorActionPreference='Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
if (Get-Process -Name 'WhatIsThis','what-is-this-desktop' -ErrorAction SilentlyContinue) {
    throw 'Native smoke refuses to interact with an existing app instance'
}
$env:WIT_CONFIG_DIR=$ConfigDir
$env:WIT_NO_UPDATE='1'
$dir=Join-Path ([IO.Path]::GetTempPath()) 'what-is-this'
New-Item -ItemType Directory -Path $dir -Force | Out-Null
$request=Join-Path $dir ('native-smoke-{0}.json' -f [Guid]::NewGuid())
$payload=@{version=1;provider='live';paths=@($Fixture);settings=$false;setup=$false} | ConvertTo-Json -Compress
[IO.File]::WriteAllText($request,$payload,[Text.UTF8Encoding]::new($false))
$proc=Start-Process -FilePath $Exe -ArgumentList @('--request-file',('"{0}"' -f $request)) -PassThru
try {
    function Wait-Element([string]$Pattern,[int]$Seconds=30,$RequiredPattern=$null) {
        $deadline=[DateTime]::UtcNow.AddSeconds($Seconds)
        do {
            $proc.Refresh()
            if ($proc.HasExited) {throw 'GUI exited'}
            if ($proc.MainWindowHandle -ne 0) {
                $root=[Windows.Automation.AutomationElement]::FromHandle($proc.MainWindowHandle)
                $all=$root.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
                foreach($element in $all) {
                    try {
                        if ($element.Current.Name -match $Pattern) {
                            if ($null -eq $RequiredPattern) {return $element}
                            $supported=$null
                            if ($element.TryGetCurrentPattern($RequiredPattern,[ref]$supported)) {return $element}
                        }
                    } catch {}
                }
            }
            Start-Sleep -Milliseconds 250
        } while ([DateTime]::UtcNow -lt $deadline)
        throw "UIA element not found: $Pattern"
    }
    $edit=Wait-Element '^Ask about the selected files' 45 ([Windows.Automation.ValuePattern]::Pattern)
    if (Test-Path $request) {throw 'Launch request not consumed'}
    $value=$edit.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
    $value.SetValue('What color is the marker?')
    $send=Wait-Element '^Send$' 30 ([Windows.Automation.InvokePattern]::Pattern)
    $send.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    $null=Wait-Element 'NATIVE_FIXTURE_ANSWER_BLUE' 30
    Write-Output 'NATIVE_CHAT=PASS'
    $clear=Wait-Element '^Clear selection$' 30 ([Windows.Automation.InvokePattern]::Pattern)
    $clear.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    $null=Wait-Element 'No files selected' 30
    Write-Output 'NATIVE_CONTEXT_EDIT=PASS'
} finally {
    if (Test-Path $request) {Remove-Item -LiteralPath $request -ErrorAction SilentlyContinue}
    $proc.Refresh()
    if (!$proc.HasExited) {
        $null=$proc.CloseMainWindow()
        if (!$proc.WaitForExit(5000)) {$proc.Kill();$proc.WaitForExit()}
    }
}
