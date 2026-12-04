# Renders splash-source.html into public/splash-screen.png (1440x860, 2x of the 720x430 splash window).
# To change the big version next to the logo, edit the <span class="ver"> in splash-source.html, then run:
#   powershell -ExecutionPolicy Bypass -File design\splash\render-splash.ps1
# The small "Version x.y.z" line at the bottom is NOT in this image: splash.html reads it from package.json.

$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$root = Resolve-Path (Join-Path $here '..\..')
$edge = 'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe'
$profileDir = Join-Path $env:TEMP 'ink-splash-render'
$out = Join-Path $root 'public\splash-screen.png'
$url = 'file:///' + ((Join-Path $here 'splash-source.html') -replace '\\', '/')

& $edge --headless=new --disable-gpu --hide-scrollbars "--user-data-dir=$profileDir" `
  --window-size=720,430 --force-device-scale-factor=2 "--screenshot=$out" $url | Out-Null
Start-Sleep -Seconds 1
Copy-Item $out (Join-Path $root 'splash-screen.png') -Force
Write-Host "Rendered $out"
