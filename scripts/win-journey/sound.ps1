# Two virtual sound devices: a cable (VB-CABLE, as LABSN/sound-ci-helpers installs it) carries a test signal
# into the app's input, and a sound card without a speaker (Scream) takes the app's output, so nothing
# feeds back.
$ErrorActionPreference = 'Stop'
$dir = Join-Path $env:RUNNER_TEMP 'cable'
New-Item -ItemType Directory -Force $dir | Out-Null
$helpers = 'https://raw.githubusercontent.com/LABSN/sound-ci-helpers/19599c3a177e6420c061a473b5aa63d1bc73c925/windows'
$files = @(
  @("$helpers/devcon.exe", 'devcon.exe', '97cff42f8c0fe4fbdf991273159516bf78090625a933c3983ebd6f62284e329a'),
  @("$helpers/vbcable.cer", 'vbcable.cer', 'db9f6f54a13ef2ede5a8a7ba69dc841dc0711ba77ae7b173dd093e8455a4ed7e'),
  @('https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip', 'vbcable.zip', 'bc44e8974191a5a2427d6c979e2dab08dbb09925f3f435dfa2f0ba3e45b6eb90'),
  @('https://github.com/duncanthrax/scream/releases/download/4.0/Scream4.0.zip', 'scream.zip', 'fa33e25f9a46c61e4e0cd83362c51c3d2a45c6fe4091aad7507e240e40f1a520')
)
foreach ($f in $files) {
  $to = Join-Path $dir $f[1]
  Invoke-WebRequest $f[0] -OutFile $to
  $sha = (Get-FileHash $to -Algorithm SHA256).Hash.ToLower()
  if ($sha -ne $f[2]) { throw "$($f[1]) sha256 mismatch: $sha" }
}
Expand-Archive (Join-Path $dir 'vbcable.zip') (Join-Path $dir 'vbcable')
$devcon = Join-Path $dir 'devcon.exe'
function Cables { @(Get-PnpDevice -Class MEDIA -ErrorAction SilentlyContinue | Where-Object { $_.HardwareID -contains 'VBAudioVACWDM' }) }
function Install($inf) {
  & $devcon install (Join-Path $dir "vbcable\$inf") VBAudioVACWDM | Out-Host
  $c = Cables
  $c | Format-Table -AutoSize Status, FriendlyName, InstanceId | Out-String | Write-Host
  return ($c.Count -gt 0) -and -not ($c | Where-Object Status -NE 'OK')
}
$inf = 'vbMmeCable64_win10.inf'
if (-not (Install $inf)) {
  & $devcon remove VBAudioVACWDM | Out-Host
  certutil -addstore TrustedPublisher (Join-Path $dir 'vbcable.cer') | Out-Host
  $inf = 'vbMmeCable64_win7.inf'
  if (-not (Install $inf)) { throw 'no cable driver loads' }
}
# The card. Its publisher is trusted first, so the install asks nothing; the runner's image runs in test mode.
Expand-Archive (Join-Path $dir 'scream.zip') (Join-Path $dir 'scream')
$drv = Join-Path $dir 'scream\Install\driver\x64'
$sig = Get-AuthenticodeSignature (Join-Path $drv 'scream.cat')
Write-Host "scream.cat: $($sig.Status), $($sig.SignerCertificate.Subject)"
if ($sig.SignerCertificate) {
  $cer = Join-Path $dir 'scream.cer'
  [IO.File]::WriteAllBytes($cer, $sig.SignerCertificate.Export('Cert'))
  foreach ($store in 'Root', 'TrustedPublisher') { certutil -addstore $store $cer | Out-Null }
}
& $devcon install (Join-Path $drv 'Scream.inf') '*Scream' | Out-Host
foreach ($svc in 'AudioEndpointBuilder', 'AudioSrv') { Restart-Service $svc -Force -ErrorAction Continue }
# The runner's image denies the microphone, and so every input, to the user.
reg add 'HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone' /v Value /t REG_SZ /d Allow /f | Out-Host
reg add 'HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone\NonPackaged' /v Value /t REG_SZ /d Allow /f | Out-Host
# WebView2 reads this for an elevated app (the runner's), where it leaves the environment variable alone.
reg add 'HKLM\SOFTWARE\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments' /v '*' /t REG_SZ /d '--remote-debugging-port=9333' /f | Out-Host
Start-Sleep 5
Get-PnpDevice -Class AudioEndpoint -ErrorAction SilentlyContinue | Format-Table -AutoSize Status, FriendlyName, InstanceId | Out-String -Width 200 | Write-Host
try { Set-DisplayResolution -Width 1920 -Height 1080 -Force } catch { Write-Warning "resolution: $_" }
Add-Type -AssemblyName System.Windows.Forms
Write-Host "screen $([System.Windows.Forms.Screen]::PrimaryScreen.Bounds)"
exit 0
