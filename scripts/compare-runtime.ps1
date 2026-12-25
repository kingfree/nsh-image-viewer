param(
  [Parameter(Mandatory=$true)][string]$UpExe,
  [Parameter(Mandatory=$true)][string]$NewExe,
  [Parameter(Mandatory=$true)][string]$Folder,
  [int]$SettleMs = 5000,
  [int]$Runs = 3
)
$ErrorActionPreference = "SilentlyContinue"

function Measure-App([string]$Exe, [string]$Folder, [int]$SettleMs) {
  $sw = [System.Diagnostics.Stopwatch]::StartNew()
  $p = Start-Process -FilePath $Exe -ArgumentList ('"' + $Folder + '"') -PassThru
  $deadline = (Get-Date).AddSeconds(30)
  $shown = -1
  while ((Get-Date) -lt $deadline) {
    Start-Sleep -Milliseconds 20
    try { $p.Refresh() } catch { break }
    if ($p.HasExited) { break }
    if ($p.MainWindowHandle -ne 0) { $shown = $sw.ElapsedMilliseconds; break }
  }
  Start-Sleep -Milliseconds $SettleMs
  try { $p.Refresh() } catch {}
  $r = [pscustomobject]@{
    WindowMs = $shown
    WorkingSetMB = [math]::Round($p.WorkingSet64 / 1MB, 1)
    PrivateMB = [math]::Round($p.PrivateMemorySize64 / 1MB, 1)
    Threads = $p.Threads.Count
  }
  try { Stop-Process -Id $p.Id -Force } catch {}
  Start-Sleep -Milliseconds 1200
  return $r
}

$results = @()
foreach ($run in 1..$Runs) {
  $a = Measure-App $UpExe $Folder $SettleMs
  $b = Measure-App $NewExe $Folder $SettleMs
  $results += [pscustomobject]@{ Run = $run; App = "upstream"; WindowMs = $a.WindowMs; WorkingSetMB = $a.WorkingSetMB; PrivateMB = $a.PrivateMB; Threads = $a.Threads }
  $results += [pscustomobject]@{ Run = $run; App = "nsh-port"; WindowMs = $b.WindowMs; WorkingSetMB = $b.WorkingSetMB; PrivateMB = $b.PrivateMB; Threads = $b.Threads }
}
$results | Format-Table -AutoSize | Out-String -Width 200

