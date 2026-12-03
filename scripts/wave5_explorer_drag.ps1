param(
  [Parameter(Mandatory=$true)][int]$GuiPid,
  [Parameter(Mandatory=$true)][string]$DropFile
)
# A real Explorer-to-WebView2 OLE drag. Only temporary fixture windows are
# repositioned; never reuse or close an existing Explorer window.
$ErrorActionPreference='Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class WitDragNative {
  [StructLayout(LayoutKind.Sequential)] public struct Point { public int X,Y; public Point(int x,int y){X=x;Y=y;} }
  [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left,Top,Right,Bottom; }
  [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr ctx);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x,int y,int w,int height,uint flags);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h,int n);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(Point p);
  [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr h,uint flags);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h,out Rect r);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x,int y);
  [DllImport("user32.dll")] public static extern bool GetCursorPos(out Point p);
  [DllImport("user32.dll")] public static extern short GetAsyncKeyState(int vkey);
  [DllImport("user32.dll")] public static extern int GetSystemMetrics(int index);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags,uint dx,uint dy,uint data,UIntPtr extra);
}
'@
# UIA rectangles are physical pixels; use per-monitor-aware coordinates
# for Win32 window placement, cursor, and hit testing on this thread.
$oldDpi=[WitDragNative]::SetThreadDpiAwarenessContext([IntPtr](-4))
$gui=Get-Process -Id $GuiPid
$gui.Refresh()
$guiH=[IntPtr]$gui.MainWindowHandle
if ($guiH -eq [IntPtr]::Zero) {throw 'GUI window unavailable'}
$area=[Windows.Forms.Screen]::PrimaryScreen.WorkingArea
if ($area.Width -lt 1400 -or $area.Height -lt 650) {throw 'Insufficient interactive desktop space for safe separate Explorer and GUI windows'}
$fixture=Get-Item -LiteralPath $DropFile
$shell=New-Object -ComObject Shell.Application
$old=@($shell.Windows() | ForEach-Object {[long]$_.HWND})
$previous=[WitDragNative]::GetForegroundWindow()
$cursor=New-Object WitDragNative+Point
$null=[WitDragNative]::GetCursorPos([ref]$cursor)
$explorer=$null
$sourceH=[IntPtr]::Zero
$pressed=$false
try {
  Start-Process explorer.exe -ArgumentList ('/n,"{0}"' -f $fixture.DirectoryName)
  $deadline=[DateTime]::UtcNow.AddSeconds(15)
  do {
    foreach ($w in $shell.Windows()) {
      try {
        if ([long]$w.HWND -notin $old -and $w.Document.Folder.Self.Path -eq $fixture.DirectoryName) {
          $explorer=$w;break
        }
      } catch {}
    }
    if ($null -ne $explorer) {break}
    Start-Sleep -Milliseconds 200
  } while ([DateTime]::UtcNow -lt $deadline)
  if ($null -eq $explorer) {throw 'No separate fixture Explorer window; refused to manipulate an existing window/tab'}
  $sourceH=[IntPtr][long]$explorer.HWND
  $null=[WitDragNative]::ShowWindow($guiH,9)
  $null=[WitDragNative]::ShowWindow($sourceH,9)
  $height=[Math]::Min(770,$area.Height-20)
  $null=[WitDragNative]::SetWindowPos($guiH,[IntPtr]::Zero,$area.Left,$area.Top,930,$height,0x0040)
  $null=[WitDragNative]::SetWindowPos($sourceH,[IntPtr]::Zero,$area.Left+940,$area.Top,440,$height,0x0040)
  $null=[WitDragNative]::SetForegroundWindow($sourceH)
  Start-Sleep -Milliseconds 800
  $root=[Windows.Automation.AutomationElement]::FromHandle($sourceH)
  $item=$null
  $deadline=[DateTime]::UtcNow.AddSeconds(10)
  do {
    $all=$root.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
    foreach($e in $all) {
      try {
        if ($e.Current.ControlType -eq [Windows.Automation.ControlType]::ListItem -and
            $e.Current.Name -in @($fixture.Name,$fixture.BaseName) -and !$e.Current.IsOffscreen) {$item=$e;break}
      } catch {}
    }
    if ($null -ne $item) {break}
    Start-Sleep -Milliseconds 250
  } while ([DateTime]::UtcNow -lt $deadline)
  if ($null -eq $item) {throw 'Fixture file list item not found'}
  $selection=$null
  if ($item.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern,[ref]$selection)) {
    $selection.Select()
    if (!$selection.Current.IsSelected) {throw 'Fixture file was not selected'}
  }
  $r=$item.Current.BoundingRectangle
  $uiaRect=$root.Current.BoundingRectangle
  $sr=New-Object WitDragNative+Rect
  $null=[WitDragNative]::GetWindowRect($sourceH,[ref]$sr)
  # UIA coordinates may be physical while Win32 is virtualized by a host.
  # Translate relative to the owned Explorer's measured rectangle.
  if ($uiaRect.Width -le 0 -or $uiaRect.Height -le 0) {throw 'Explorer UIA bounds unavailable'}
  # Explorer details-view rows may extend well past the clipped viewport.
  # Pick a point in the visible intersection, near the filename column.
  $left=[Math]::Max($r.Left,$uiaRect.Left+12)
  $right=[Math]::Min($r.Right,$uiaRect.Right-22)
  $top=[Math]::Max($r.Top,$uiaRect.Top)
  $bottom=[Math]::Min($r.Bottom,$uiaRect.Bottom)
  if ($right-$left -lt 16 -or $bottom-$top -lt 8) {throw 'Fixture row is clipped outside the Explorer viewport'}
  $rowX=$left+[Math]::Min(35,($right-$left)/2)
  $rowY=($top+$bottom)/2
  $sx=[int]($sr.Left+($rowX-$uiaRect.X)*($sr.Right-$sr.Left)/$uiaRect.Width)
  $sy=[int]($sr.Top+($rowY-$uiaRect.Y)*($sr.Bottom-$sr.Top)/$uiaRect.Height)
  Write-Output "Explorer Win32 rect: $($sr.Left),$($sr.Top),$($sr.Right),$($sr.Bottom); UIA rect: $uiaRect; file rect: $r"
  $gr=New-Object WitDragNative+Rect
  $null=[WitDragNative]::GetWindowRect($guiH,[ref]$gr)
  $dx=[int]($gr.Left+($gr.Right-$gr.Left)*0.68)
  $dy=[int]($gr.Top+($gr.Bottom-$gr.Top)*0.47)
  if ([WitDragNative]::GetAncestor([WitDragNative]::WindowFromPoint([WitDragNative+Point]::new($sx,$sy)),2) -ne $sourceH -or
      [WitDragNative]::GetAncestor([WitDragNative]::WindowFromPoint([WitDragNative+Point]::new($dx,$dy)),2) -ne $guiH) {
    $srcHit=[WitDragNative]::GetAncestor([WitDragNative]::WindowFromPoint([WitDragNative+Point]::new($sx,$sy)),2)
    $dstHit=[WitDragNative]::GetAncestor([WitDragNative]::WindowFromPoint([WitDragNative+Point]::new($dx,$dy)),2)
    throw "Drag hit check refused: source ($sx,$sy) $srcHit expected $sourceH; target ($dx,$dy) $dstHit expected $guiH; no input sent"
  }
  $null=[WitDragNative]::SetCursorPos($sx,$sy)
  # Activate only after both coordinates have been proven to belong to the
  # dedicated fixture windows; foreground restrictions can reject SetForegroundWindow.
  [WitDragNative]::mouse_event(2,0,0,0,[UIntPtr]::Zero)
  [WitDragNative]::mouse_event(4,0,0,0,[UIntPtr]::Zero)
  Start-Sleep -Milliseconds 300
  if ([WitDragNative]::GetForegroundWindow() -ne $sourceH) {throw 'Verified fixture Explorer did not receive focus'}
  [WitDragNative]::mouse_event(2,0,0,0,[UIntPtr]::Zero)
  $pressed=$true
  Start-Sleep -Milliseconds 180
  if (([int][WitDragNative]::GetAsyncKeyState(1) -band 0x8000) -eq 0) {throw 'Injected left button was not held by interactive desktop'}
  # Use actual absolute mouse input rather than SetCursorPos-only warps,
  # and cross Explorer's drag threshold while still over the fixture row.
  $screenWidth=[WitDragNative]::GetSystemMetrics(0)
  $screenHeight=[WitDragNative]::GetSystemMetrics(1)
  function Move-WitMouse([int]$x,[int]$y) {
    if($x -lt 0 -or $y -lt 0 -or $x -ge $screenWidth -or $y -ge $screenHeight) {throw 'Input outside primary display'}
    [WitDragNative]::mouse_event(0x8001,[uint32]([Math]::Round(65535*$x/($screenWidth-1))),[uint32]([Math]::Round(65535*$y/($screenHeight-1))),0,[UIntPtr]::Zero)
  }
  Move-WitMouse ($sx-12) $sy
  Start-Sleep -Milliseconds 280
  for($i=1;$i -le 32;$i++) {
    Move-WitMouse ([int]($sx-12+($dx-$sx+12)*$i/32)) ([int]($sy+($dy-$sy)*$i/32))
    Start-Sleep -Milliseconds 35
  }
  $actual=New-Object WitDragNative+Point
  $null=[WitDragNative]::GetCursorPos([ref]$actual)
  if ([Math]::Abs($actual.X-$dx) -gt 4 -or [Math]::Abs($actual.Y-$dy) -gt 4) {throw 'Mouse did not reach verified destination'}
  Start-Sleep -Milliseconds 550
  [WitDragNative]::mouse_event(4,0,0,0,[UIntPtr]::Zero)
  $pressed=$false
  Start-Sleep -Milliseconds 900
  Write-Output 'EXPLORER_DRAG_INPUT=PASS'
} finally {
  if($pressed) {[WitDragNative]::mouse_event(4,0,0,0,[UIntPtr]::Zero)}
  if ($null -ne $explorer) {try {$explorer.Quit()} catch {}}
  $null=[WitDragNative]::SetCursorPos($cursor.X,$cursor.Y)
  if ($previous -ne [IntPtr]::Zero) {$null=[WitDragNative]::SetForegroundWindow($previous)}
  if ($oldDpi -ne [IntPtr]::Zero) {$null=[WitDragNative]::SetThreadDpiAwarenessContext($oldDpi)}
}
