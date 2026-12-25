param(
  [Parameter(Mandatory=$true)][string]$Exe,
  [Parameter(Mandatory=$true)][string[]]$Targets,
  [int]$SettleMs = 1500
)
# Measures process launch -> first visible on-screen window for each target.
# A cold-start window may first appear parked off-screen; only a visible window
# whose rectangle is inside the desktop area counts as shown.
Add-Type @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
public class BenchNative {
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
  public delegate bool EnumProc(IntPtr hwnd, IntPtr lparam);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr lparam);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
  public struct RECT { public int Left, Top, Right, Bottom; }
  public static List<IntPtr> WindowsOf(uint pid) {
    var list = new List<IntPtr>();
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); if (p == pid) list.Add(h); return true; }, IntPtr.Zero);
    return list;
  }
}
"@
[BenchNative]::SetProcessDPIAware() | Out-Null
foreach ($target in $Targets) {
  $sw = [System.Diagnostics.Stopwatch]::StartNew()
  $p = Start-Process -FilePath $Exe -ArgumentList ('"' + $target + '"') -PassThru
  $firstAny = -1; $onScreen = -1
  $deadline = [DateTime]::Now.AddSeconds(30)
  while ([DateTime]::Now -lt $deadline) {
    Start-Sleep -Milliseconds 8
    try { $p.Refresh() } catch { break }
    if ($p.HasExited) { break }
    foreach ($h in [BenchNative]::WindowsOf([uint32]$p.Id)) {
      if ($firstAny -lt 0) { $firstAny = $sw.ElapsedMilliseconds }
      if (-not [BenchNative]::IsWindowVisible($h)) { continue }
      [BenchNative+RECT]$r = New-Object BenchNative+RECT
      [BenchNative]::GetWindowRect($h, [ref]$r) | Out-Null
      if ($r.Left -gt -8000 -and $r.Left -lt 20000) { $onScreen = $sw.ElapsedMilliseconds; break }
    }
    if ($onScreen -ge 0) { break }
  }
  Start-Sleep -Milliseconds $SettleMs
  try { $p.Refresh() } catch {}
  $mem = if ($p.HasExited) { 0 } else { [math]::Round($p.WorkingSet64 / 1MB, 0) }
  [pscustomobject]@{ Target = $target; FirstWindowMs = $firstAny; OnScreenMs = $onScreen; WorkingSetMB = $mem }
  if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force }
  Start-Sleep -Milliseconds 500
}
