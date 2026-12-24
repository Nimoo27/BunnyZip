$ErrorActionPreference = 'Stop'
$shellDir = $PSScriptRoot
$root = Split-Path -Parent $shellDir
$manifest = Join-Path $shellDir 'AppxManifest.xml'
if (-not (Test-Path $manifest)) { throw "缺少清单文件 $manifest" }
if (-not (Test-Path (Join-Path $root 'BunnyZip.exe'))) { throw "缺少 BunnyZip.exe" }
if (-not (Test-Path (Join-Path $root 'bunnyzip_ctx.dll'))) { throw "缺少 bunnyzip_ctx.dll" }
$want = (Resolve-Path $shellDir).Path.TrimEnd('\')
$old = Get-AppxPackage -Name 'Rin75.BunnyZip.Shell'
foreach ($p in @($old)) {
  if (-not $p) { continue }
  $loc = $p.InstallLocation
  if ($loc) {
    try { $loc = (Resolve-Path -LiteralPath $loc).Path } catch {}
    if ($loc.TrimEnd('\') -ne $want) { $p | Remove-AppxPackage }
  }
}
Add-AppxPackage -Register $manifest -ExternalLocation $root
