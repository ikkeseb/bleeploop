# The amp built from this repo, and a real third-party effect with an editor of its own (Surge XT Effects,
# GPL-3.0), in the folders the app scans.
$ErrorActionPreference = 'Stop'
$clap = "$env:CommonProgramFiles\CLAP"
$vst3 = "$env:CommonProgramFiles\VST3"
New-Item -ItemType Directory -Force $clap, $vst3 | Out-Null
Copy-Item 'amp/BleepLoop Amp.clap' $clap
$zip = Join-Path $env:RUNNER_TEMP 'surge.zip'
Invoke-WebRequest 'https://github.com/surge-synthesizer/releases-xt/releases/download/1.3.4/surge-xt-win64-1.3.4-pluginsonly.zip' -OutFile $zip
$sha = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
if ($sha -ne '564e162c560af07ad4ed47fe1bfcd827cf97a575de30d06c48249aad2e7c35e6') { throw "surge sha256 mismatch: $sha" }
$dir = Join-Path $env:RUNNER_TEMP 'surge'
Expand-Archive $zip $dir
Get-ChildItem $dir -Recurse | Where-Object Name -Match '^Surge XT Effects\.(clap|vst3)$' | Format-Table FullName
$fx = Get-ChildItem $dir -Recurse | Where-Object Name -EQ 'Surge XT Effects.vst3' | Select-Object -First 1
Copy-Item $fx.FullName $vst3 -Recurse
Get-ChildItem $clap, $vst3 | Format-Table FullName
