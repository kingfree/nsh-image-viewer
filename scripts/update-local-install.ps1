param(
  [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\nsh-image-viewer'),
  [switch]$SkipBuild
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
if (-not $env:VCPKG_ROOT) { $env:VCPKG_ROOT = 'C:/Users/mei/vcpkg' }
if (-not $env:VCPKG_VISUAL_STUDIO_PATH) { $env:VCPKG_VISUAL_STUDIO_PATH = 'C:\Program Files\Microsoft Visual Studio\2022\Community' }
if (-not $SkipBuild) {
  Push-Location $repo
  try {
    & cargo build --release -p nsh-app-nsh-image-viewer
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed: $LASTEXITCODE" }
  } finally {
    Pop-Location
  }
}
$built = Join-Path $repo 'target\release\nsh-app-nsh-image-viewer.exe'
if (-not (Test-Path -LiteralPath $built)) { throw "built exe not found: $built" }
if (-not (Test-Path -LiteralPath $InstallDir)) { throw "install dir not found: $InstallDir" }
Get-Process -Name 'nsh-image-viewer' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 600
# Static assets that ship next to the exe: prefer the packaged staging dir
# (nsh/ resources, dxcompiler + licenses, vcomp140, docs), falling back to
# only replacing the executable. User config files are left untouched.
$staging = Join-Path $repo '.nsh\out\nsh-image-viewer'
if (Test-Path -LiteralPath $staging) {
  $names = @('LICENSE','README.md','THIRD-PARTY-NOTICES.md','dxcompiler.LICENSE-LLVM.txt','dxcompiler.LICENSE-MIT.txt','dxcompiler.LICENSE-MS.txt','dxcompiler.dll','vcomp140.dll')
  foreach ($name in $names) {
    $src = Join-Path $staging $name
    if (Test-Path -LiteralPath $src) { Copy-Item -LiteralPath $src (Join-Path $InstallDir $name) -Force }
  }
  $srcNsh = Join-Path $staging 'nsh'
  if (Test-Path -LiteralPath $srcNsh) {
    $dstNsh = Join-Path $InstallDir 'nsh'
    New-Item -ItemType Directory -Force -Path $dstNsh | Out-Null
    # Sync contents file by file: Copy-Item -Recurse onto an existing directory
    # would nest the source folder inside it (nsh/nsh).
    function Sync-Dir([string]$src, [string]$dst) {
      New-Item -ItemType Directory -Force -Path $dst | Out-Null
      Get-ChildItem -LiteralPath $src -Force | ForEach-Object {
        $target = Join-Path $dst $_.Name
        if ($_.PSIsContainer) { Sync-Dir $_.FullName $target }
        else { Copy-Item -LiteralPath $_.FullName -Destination $target -Force }
      }
    }
    Sync-Dir $srcNsh $dstNsh
    $nested = Join-Path $dstNsh 'nsh'
    if (Test-Path -LiteralPath $nested) { Remove-Item -LiteralPath $nested -Recurse -Force }
  }
  $oldCn = Join-Path $InstallDir 'README_CN.md'
  if (Test-Path -LiteralPath $oldCn) { Remove-Item -LiteralPath $oldCn -Force }
}
Copy-Item -LiteralPath $built (Join-Path $InstallDir 'nsh-image-viewer.exe') -Force
$appJson = Join-Path $InstallDir 'nsh\app.json'
$version = if (Test-Path -LiteralPath $appJson) { (Get-Content -Raw -LiteralPath $appJson | ConvertFrom-Json).version } else { '?' }
$exe = Join-Path $InstallDir 'nsh-image-viewer.exe'
$hash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash.ToLower()
"updated $exe (version $version, $((Get-Item -LiteralPath $exe).Length) bytes, sha256 $hash)"
