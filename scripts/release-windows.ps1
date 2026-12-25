<#
.SYNOPSIS
  Builds the Windows x64 release package of nsh-image-viewer.

.DESCRIPTION
  Runs `nsh package --target windows`, then fixes up what the generic NSH
  packager cannot know about this app:

    1. Stages the MSVC OpenMP runtime (vcomp140.dll) next to the executable.
       LibRaw is built with OpenMP and imports VCOMP140.DLL; the static CRT
       (+crt-static) removes VCRUNTIME140.dll / MSVCP140.dll but not OpenMP.
    2. Optionally signs <Name>.exe with signtool (before it is zipped and
       installed, so the distributed copies carry the signature).
    3. Rebuilds <Name>.zip from the fixed-up directory.
    4. Recompiles <Name>-setup.exe from the generated Inno Setup script when
       ISCC.exe (Inno Setup 6) is installed, so the installer ships
       vcomp140.dll and the signed executable too.
    5. Optionally signs the installer and prints the output files and hashes.

  Run it from anywhere; it works on the repository root that contains this
  script. Keep this file ASCII-only: Windows PowerShell 5.1 reads un-BOM'd
  .ps1 files with the system ANSI code page.

.PARAMETER SkipPackage
  Reuse the existing .nsh\out directory (skip `nsh package`).

.PARAMETER SkipInstaller
  Do not recompile the Inno Setup installer.

.PARAMETER SkipZip
  Do not rebuild the .zip archive.

.PARAMETER OutDir
  Output directory (default: <repo>\.nsh\out).

.PARAMETER CertSubject
  Subject of a code signing certificate in the current user's certificate
  store (signtool /n). Example: "Example Inc".

.PARAMETER PfxPath
  Path to a .pfx code signing certificate instead of CertSubject. Its password
  is read from NSH_WINDOWS_CERT_PASSWORD.

.PARAMETER TimestampUrl
  RFC 3161 timestamp server (default: http://timestamp.digicert.com).

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts\release-windows.ps1

.EXAMPLE
  # Signed release (certificate in the store)
  powershell -ExecutionPolicy Bypass -File scripts\release-windows.ps1 -CertSubject "Example Inc"
#>
param(
  [switch]$SkipPackage,
  [switch]$SkipInstaller,
  [switch]$SkipZip,
  [switch]$SkipManifest,
  [string]$OutDir = "",
  [string]$CertSubject = "",
  [string]$PfxPath = "",
  [string]$TimestampUrl = "http://timestamp.digicert.com",
  [string]$UpdateKey = "",
  [string]$Tag = "",
  [string]$NotesFile = ""
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $Root

$Meta = Get-Content -Raw -Encoding UTF8 (Join-Path $Root "nsh.json") | ConvertFrom-Json
$Name = $Meta.name
$Version = $Meta.version
if (-not $OutDir) { $OutDir = Join-Path $Root ".nsh\out" }
if (-not $Tag) { $Tag = "v$Version" }
$GhRepo = ""
if ($Meta.updater -and $Meta.updater.github) { $GhRepo = $Meta.updater.github }
if (-not $NotesFile) { $NotesFile = Join-Path $Root "RELEASE_NOTES.md" }
if (-not $UpdateKey) {
  # The signing key is kept outside the repository (the .pub is in nsh.json).
  $keyCandidate = Join-Path (Split-Path -Parent $Root) "keys\update.secret"
  if (Test-Path -LiteralPath $keyCandidate) { $UpdateKey = $keyCandidate }
}

Write-Host "== nsh-image-viewer Windows release ($Name $($Meta.version) build $($Meta.build))"

if (-not $SkipPackage) {
  & nsh package --target windows
  if ($LASTEXITCODE -ne 0) { throw "nsh package failed with exit code $LASTEXITCODE" }
}

$AppDir = Join-Path $OutDir $Name
$Exe = Join-Path $AppDir "$Name.exe"
if (-not (Test-Path -LiteralPath $Exe)) { throw "Packaged executable not found: $Exe" }

# Strip user data, logs, crash reports and updater leftovers written next to the exe
# (a user's settings/hotkeys/context-menu files must never ship).
foreach ($pattern in @("siv_settings.yaml", "siv_hotkeys.yaml", "siv_context_menu.yaml", "siv_log.txt", "crash_report.txt", "*.log", ".nsh-updater-*", "README_CN.md")) {
  Get-ChildItem -LiteralPath $AppDir -Filter $pattern -Force -ErrorAction SilentlyContinue | Remove-Item -Recurse -Force
}

# 1. MSVC OpenMP runtime imported by LibRaw.
& (Join-Path $PSScriptRoot "ci\copy-vcomp140.ps1") -StagingDir $AppDir -Arch x64
if (-not (Test-Path -LiteralPath (Join-Path $AppDir "vcomp140.dll"))) {
  throw "vcomp140.dll was not staged (install Visual Studio 2022 C++ x64 redistributable files)"
}

# 1b. GPL-3.0 distribution texts next to the exe (the generated .iss installs
#     everything in the staged directory).
foreach ($doc in @("LICENSE", "THIRD-PARTY-NOTICES.md", "README.md")) {
  $srcDoc = Join-Path $Root $doc
  if (Test-Path -LiteralPath $srcDoc) {
    Copy-Item -LiteralPath $srcDoc -Destination (Join-Path $AppDir $doc) -Force
  } else {
    Write-Warning "release doc not found: $doc"
  }
}

function Find-SignTool {
  $cmd = Get-Command signtool.exe -ErrorAction SilentlyContinue
  if ($cmd) { return $cmd.Source }
  $kits = Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\bin"
  if (Test-Path -LiteralPath $kits) {
    $found = Get-ChildItem -LiteralPath $kits -Directory -ErrorAction SilentlyContinue |
      Sort-Object Name -Descending |
      ForEach-Object { Join-Path $_.FullName "x64\signtool.exe" } |
      Where-Object { Test-Path -LiteralPath $_ } |
      Select-Object -First 1
    if ($found) { return $found }
  }
  return $null
}

$WantSign = [bool]$CertSubject -or [bool]$PfxPath
function Invoke-Sign([string]$File) {
  $signtool = Find-SignTool
  if (-not $signtool) { throw "signtool.exe not found (install the Windows SDK or run from a Developer PowerShell)" }
  $signArgs = @("sign", "/fd", "SHA256", "/tr", $TimestampUrl, "/td", "SHA256")
  if ($PfxPath) {
    $signArgs += @("/f", $PfxPath)
    if ($env:NSH_WINDOWS_CERT_PASSWORD) { $signArgs += @("/p", $env:NSH_WINDOWS_CERT_PASSWORD) }
  } else {
    $signArgs += @("/n", $CertSubject)
  }
  $signArgs += $File
  Write-Host "   signtool sign $File"
  & $signtool @signArgs
  if ($LASTEXITCODE -ne 0) { throw "signtool failed for $File (exit $LASTEXITCODE)" }
}

# 2. Sign the app executable before it is archived or put into the installer.
if ($WantSign) {
  Invoke-Sign $Exe
} else {
  Write-Host "   (unsigned: pass -CertSubject or -PfxPath to sign)"
}

# 3. Rebuild the zip so it matches the directory (vcomp140.dll, signature).
if (-not $SkipZip) {
  $Zip = Join-Path $OutDir "$Name.zip"
  if (Test-Path -LiteralPath $Zip) { Remove-Item -LiteralPath $Zip -Force }
  $Tar = Join-Path $env:SystemRoot "System32\tar.exe"
  if (Test-Path -LiteralPath $Tar) {
    # bsdtar writes standard forward-slash zip entries (Compress-Archive writes backslashes on .NET Framework).
    & $Tar -a -c -f $Zip -C $OutDir $Name
    if ($LASTEXITCODE -ne 0) { throw "tar.exe failed to create $Zip (exit $LASTEXITCODE)" }
  } else {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory($AppDir, $Zip, [System.IO.Compression.CompressionLevel]::Optimal, $true)
  }
  Write-Host "   zip: $Zip"
  # The archive the in-app updater installs (same staged directory, versioned name).
  $UpdaterZip = Join-Path $OutDir "$Name-$Version-windows-x86_64.zip"
  if (Test-Path -LiteralPath $UpdaterZip) { Remove-Item -LiteralPath $UpdaterZip -Force }
  if (Test-Path -LiteralPath $Tar) {
    & $Tar -a -c -f $UpdaterZip -C $OutDir $Name
    if ($LASTEXITCODE -ne 0) { throw "tar.exe failed to create $UpdaterZip (exit $LASTEXITCODE)" }
  } else {
    [System.IO.Compression.ZipFile]::CreateFromDirectory($AppDir, $UpdaterZip, [System.IO.Compression.CompressionLevel]::Optimal, $true)
  }
  Write-Host "   updater archive: $UpdaterZip"
}

# 3b. Signed update manifest (latest.json + latest.json.sig) for in-app updates.
if (-not $SkipManifest) {
  $UpdaterZip = Join-Path $OutDir "$Name-$Version-windows-x86_64.zip"
  if (-not $GhRepo) {
    Write-Warning "update manifest skipped: nsh.json has no updater.github"
  } elseif (-not $UpdateKey -or -not (Test-Path -LiteralPath $UpdateKey)) {
    Write-Warning "update manifest skipped: update signing key not found (pass -UpdateKey)"
  } elseif (-not (Test-Path -LiteralPath $UpdaterZip)) {
    Write-Warning "update manifest skipped: $UpdaterZip not found (run without -SkipZip)"
  } elseif (-not (Test-Path -LiteralPath $NotesFile)) {
    Write-Warning "update manifest skipped: notes file not found: $NotesFile"
  } else {
    $BaseUrl = "https://github.com/$GhRepo/releases/download/$Tag"
    Write-Host "   update manifest: $Name-$Version-windows-x86_64.zip -> $BaseUrl"
    & nsh update-manifest $UpdaterZip --notes $NotesFile --key $UpdateKey --base-url $BaseUrl --entry $Root -o $OutDir
    if ($LASTEXITCODE -ne 0) { throw "nsh update-manifest failed with exit code $LASTEXITCODE" }
  }
}

# 4. Rebuild the Inno Setup installer from the generated .iss.
$Iss = Join-Path $OutDir "$Name.iss"
$Setup = Join-Path $OutDir "$Name-setup.exe"
if (-not $SkipInstaller -and (Test-Path -LiteralPath $Iss)) {
  $Iscc = @(
    (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe"),
    (Join-Path ${env:ProgramFiles(x86)} "Inno Setup 6\ISCC.exe"),
    (Join-Path $env:ProgramFiles "Inno Setup 6\ISCC.exe")
  ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
  if ($Iscc) {
    Write-Host "   Inno Setup: $Iscc"
    $issText = Get-Content -Raw -Encoding UTF8 $Iss
    $issChanged = $false
    # Show the GPL-3.0 license page in the installer.
    $licenseFile = Join-Path $AppDir "LICENSE"
    if (($issText -notmatch '(?m)^LicenseFile=') -and (Test-Path -LiteralPath $licenseFile)) {
      $issText = $issText -replace '(?m)^(WizardStyle=modern)\r?$', ("$1" + "`r`nLicenseFile=" + $licenseFile)
      $issChanged = $true
    }
    # Localized Start Menu / desktop shortcuts by system UI language:
    #   Simplified Chinese, Traditional Chinese (TW), Traditional Chinese (HK/MO)
    #   and Image Viewer for all other languages.
    # Keep this script ASCII-only: the Chinese names are assembled from code points
    # here and written into the generated UTF-8 (BOM) .iss.
    if ($issText -notmatch 'NshShortcutLang') {
      $zhCn = -join ([char[]](0x56FE, 0x7247, 0x67E5, 0x770B, 0x5668))
      $zhTw = -join ([char[]](0x5716, 0x7247, 0x67E5, 0x770B, 0x5668))
      $zhHk = -join ([char[]](0x5716, 0x7247, 0x6AA2, 0x8996, 0x5668))
      $appId = 'com.nshimageviewer.app'
      $iconLines = New-Object System.Collections.Generic.List[string]
      $iconLines.Add('[Icons]')
      foreach ($variant in @(
        @{ Title = 'Image Viewer'; Check = 'NshShortcutOther' },
        @{ Title = $zhCn; Check = 'NshShortcutZhCn' },
        @{ Title = $zhTw; Check = 'NshShortcutZhTw' },
        @{ Title = $zhHk; Check = 'NshShortcutZhHk' }
      )) {
        $title = $variant.Title
        $check = $variant.Check
        $iconLines.Add('Name: "{autoprograms}\' + $title + '"; Filename: "{app}\' + $Name + '.exe"; AppUserModelID: "' + $appId + '"; Check: ' + $check)
        $iconLines.Add('Name: "{autodesktop}\' + $title + '"; Filename: "{app}\' + $Name + '.exe"; AppUserModelID: "' + $appId + '"; Tasks: desktopicon; Check: ' + $check)
      }
      $iconsStart = $issText.IndexOf('[Icons]')
      $iconsEnd = if ($iconsStart -ge 0) { $issText.IndexOf("`n[", $iconsStart) } else { -1 }
      if ($iconsStart -lt 0 -or $iconsEnd -lt 0) { throw "generated .iss has no [Icons] section: $Iss" }
      $issText = $issText.Substring(0, $iconsStart) + ($iconLines -join "`r`n") + "`r`n" + $issText.Substring($iconsEnd + 1)
      # Remove the pre-localization shortcut names left by older versions.
      $deleteStart = $issText.IndexOf('[InstallDelete]')
      $filesStart = if ($deleteStart -ge 0) { $issText.IndexOf('[Files]', $deleteStart) } else { -1 }
      if ($deleteStart -ge 0 -and $filesStart -gt $deleteStart) {
        $oldLinks = 'Type: files; Name: "{autoprograms}\' + $Name + '.lnk"' + "`r`n" + 'Type: files; Name: "{autodesktop}\' + $Name + '.lnk"' + "`r`n"
        $issText = $issText.Substring(0, $filesStart) + $oldLinks + $issText.Substring($filesStart)
      }
      $codeLines = @(
        '// nsh-image-viewer: localized shortcut name by system UI language.',
        'function GetUserDefaultUILanguage(): DWORD;',
        "  external 'GetUserDefaultUILanguage@kernel32.dll stdcall';",
        '',
        'function NshShortcutLang(): Integer;',
        'var',
        '  Lang: DWORD;',
        'begin',
        '  Lang := GetUserDefaultUILanguage() and $FFFF;',
        '  if (Lang = $0804) or (Lang = $1004) then',
        '    Result := 1',
        '  else if Lang = $0404 then',
        '    Result := 2',
        '  else if (Lang = $0C04) or (Lang = $1404) then',
        '    Result := 3',
        '  else',
        '    Result := 0;',
        'end;',
        'function NshShortcutZhCn(): Boolean; begin Result := NshShortcutLang() = 1; end;',
        'function NshShortcutZhTw(): Boolean; begin Result := NshShortcutLang() = 2; end;',
        'function NshShortcutZhHk(): Boolean; begin Result := NshShortcutLang() = 3; end;',
        'function NshShortcutOther(): Boolean; begin Result := NshShortcutLang() = 0; end;',
        ''
      ) -join "`r`n"
      $issText = $issText.TrimEnd() + "`r`n" + $codeLines
      $issChanged = $true
    }
    if ($issChanged) {
      Set-Content -LiteralPath $Iss -Value $issText -Encoding UTF8
    }
    & $Iscc /Q "/O$OutDir" $Iss
    if ($LASTEXITCODE -ne 0) { throw "ISCC failed with exit code $LASTEXITCODE" }
    if ($WantSign -and (Test-Path -LiteralPath $Setup)) { Invoke-Sign $Setup }
  } else {
    Write-Warning "Inno Setup 6 (ISCC.exe) not found; skipping $Name-setup.exe. Install it with: winget install JRSoftware.InnoSetup"
  }
}

# 5. Summary.
Write-Host ""
Write-Host "Release artifacts in ${OutDir}:"
$targets = @($AppDir, (Join-Path $OutDir "$Name.zip"), (Join-Path $OutDir "$Name-$Version-windows-x86_64.zip"), (Join-Path $OutDir "latest.json"), (Join-Path $OutDir "latest.json.sig"), $Setup)
foreach ($t in $targets) {
  if (Test-Path -LiteralPath $t) {
    $item = Get-Item -LiteralPath $t
    if ($item.PSIsContainer) {
      $bytes = (Get-ChildItem -LiteralPath $t -Recurse -File | Measure-Object Length -Sum).Sum
      Write-Host ("  {0,-32} {1,12:N0} bytes (directory)" -f $item.Name, $bytes)
    } else {
      $hash = (Get-FileHash -LiteralPath $t -Algorithm SHA256).Hash
      Write-Host ("  {0,-32} {1,12:N0} bytes  sha256 {2}" -f $item.Name, $item.Length, $hash)
      if ($item.Name -eq "$Name.zip") {
        Write-Host ("  {0,-32} {1,12:N0} bytes" -f "$Name.exe (in package)", (Get-Item -LiteralPath $Exe).Length)
      }
    }
  }
}
