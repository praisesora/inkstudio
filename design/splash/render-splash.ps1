# Renders splash-source.html into public/splash-screen.webp (1440x860, 2x of the 720x430 splash window).
# To change the big version next to the logo, edit the <span class="ver"> in splash-source.html, then run:
#   powershell -ExecutionPolicy Bypass -File design\splash\render-splash.ps1
# The small "Version x.y.z" line at the bottom is NOT in this image: splash.html reads it from package.json.
# A full-quality PNG copy is kept at the repo root (splash-screen.png).

$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$root = Resolve-Path (Join-Path $here '..\..')
$edge = 'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe'
$profileDir = Join-Path $env:TEMP 'ink-splash-render'
$work = Join-Path $env:TEMP 'ink-splash-work'
New-Item -ItemType Directory -Force $work | Out-Null
$png = Join-Path $work 'splash-screen.png'
$webp = Join-Path $root 'public\splash-screen.webp'
$url = 'file:///' + ((Join-Path $here 'splash-source.html') -replace '\\', '/')

# 1. Screenshot the source page at 2x.
& $edge --headless=new --disable-gpu --hide-scrollbars "--user-data-dir=$profileDir" `
  --window-size=720,430 --force-device-scale-factor=2 "--screenshot=$png" $url | Out-Null
Start-Sleep -Seconds 1
Copy-Item $png (Join-Path $root 'splash-screen.png') -Force

# 2. Encode the PNG to WebP with the browser's own encoder (no extra tools needed).
$b64 = [Convert]::ToBase64String([IO.File]::ReadAllBytes($png))
$encoder = Join-Path $work 'encode.html'
@"
<!doctype html><html><body><script>
const img = new Image();
img.onload = () => {
  const c = document.createElement('canvas');
  c.width = img.naturalWidth; c.height = img.naturalHeight;
  c.getContext('2d').drawImage(img, 0, 0);
  document.body.textContent = 'WEBP:' + c.toDataURL('image/webp', 0.9).split(',')[1] + ':END';
};
img.src = 'data:image/png;base64,$b64';
</script></body></html>
"@ | Set-Content -Encoding ascii $encoder
$encoderUrl = 'file:///' + ($encoder -replace '\\', '/')
$dom = & $edge --headless=new --disable-gpu "--user-data-dir=$profileDir" `
  --virtual-time-budget=10000 --dump-dom $encoderUrl | Out-String
if ($dom -notmatch 'WEBP:([A-Za-z0-9+/=]+):END') { throw 'WebP encoding failed' }
[IO.File]::WriteAllBytes($webp, [Convert]::FromBase64String($Matches[1]))
Write-Host "Rendered $webp"
