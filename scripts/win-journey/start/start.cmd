@echo off
rem Starts the trial build on its own copy of what BleepLoop has saved. It only reads BleepLoop's own folder.
rem cmd reads the lines down to "exit /b"; PowerShell reads the rest of this file as UTF-8, whatever the codepage.
setlocal
title BleepLoop
set "BL_START=%~f0"
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -Command "& ([ScriptBlock]::Create(([IO.File]::ReadAllText($env:BL_START, [Text.Encoding]::UTF8) -split '(?m)^#PS#\r?$', 2)[1]))"
exit /b %errorlevel%
#PS#
$ErrorActionPreference = 'Stop'
# make.mjs puts another language's texts in this table.
$text = @{
  page = 'Read me.html'
  open = 'BleepLoop is open. Close it, and try again.'
  noExe = 'BleepLoop Trial.exe is not in the same folder as this file.'
  nothing = 'BleepLoop has saved nothing on this PC, so there is nothing to try it with.'
  copying = 'Making a separate copy of what you have saved in BleepLoop. It can take a couple of minutes.'
  leave = 'The trial uses only the copy. Leave this window open, it closes by itself.'
  full = 'There is too little free space on {0} for the copy. Make some room, and try again.'
  broken = 'The copy did not come out whole (robocopy {0}). What you have saved is untouched. Try again.'
  refused = 'Windows would not start BleepLoop Trial.exe: {0}'
  failed = 'Something went wrong, and the trial was not started: {0}'
  enter = 'Press Enter to close this window'
}
try { [Console]::OutputEncoding = New-Object Text.UTF8Encoding $false } catch { }

function Stop-Here([string]$why) {
  Write-Host ''
  Write-Host "  $why"
  Write-Host ''
  Read-Host "  $($text.enter)" | Out-Null
  exit 1
}

# 'app' while BleepLoop runs, 'webview' while only its WebView2 still holds the folder, else nothing.
function Get-Holder {
  $all = Get-CimInstance Win32_Process -Filter "Name='app.exe' OR Name='msedgewebview2.exe'"
  if ($all | Where-Object { $_.ExecutablePath -eq $installed }) { return 'app' }
  if ($all | Where-Object { $_.Name -eq 'msedgewebview2.exe' -and $_.CommandLine -match '\\com\.bleeploop\.app(\\|"|\s|$)' }) { return 'webview' }
}

# WebView2 lets go a moment after the window has closed, so that alone gets five seconds.
function Assert-Closed {
  for ($i = 0; $i -lt 10; $i++) {
    $holder = Get-Holder
    if (-not $holder) { return }
    if ($holder -eq 'app') { break }
    Start-Sleep -Milliseconds 500
  }
  Stop-Here $text.open
}

function Invoke-Robocopy([string[]]$more = @()) {
  & "$env:SystemRoot\System32\robocopy.exe" $saved $half /MIR /COPY:DAT /DCOPY:DAT /R:2 /W:1 /NP @more | Out-Null
  $LASTEXITCODE
}

try {
  $here = Split-Path -LiteralPath $env:BL_START
  $exe = Join-Path $here 'BleepLoop Trial.exe'
  $page = Join-Path $here $text.page
  $installed = Join-Path $env:LOCALAPPDATA 'BleepLoop\app.exe'
  $saved = Join-Path $env:LOCALAPPDATA 'com.bleeploop.app'
  $trial = Join-Path $env:LOCALAPPDATA 'com.bleeploop.trial'
  $half = "$trial.kopi" # the copy's name until it is whole

  if (-not (Test-Path -LiteralPath $exe)) { Stop-Here $text.noExe }

  # A second double-click waits here until the first is done.
  $turn = New-Object Threading.Mutex $false, 'Local\com.bleeploop.trial.start'
  try { [void]$turn.WaitOne() } catch [Threading.AbandonedMutexException] { }

  Assert-Closed
  $first = -not (Test-Path -LiteralPath $trial)
  if ($first) {
    if (-not (Test-Path -LiteralPath $saved)) { Stop-Here $text.nothing }

    Write-Host ''
    Write-Host "  $($text.copying)"
    Write-Host "  $($text.leave)"

    $size = (Get-ChildItem -LiteralPath $saved -Recurse -Force -File -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum
    $drive = New-Object IO.DriveInfo ([IO.Path]::GetPathRoot($trial))
    if ($drive.AvailableFreeSpace -lt $size + 500MB) { Stop-Here ($text.full -f $drive.Name) }

    # What a broken copy left goes first: robocopy keeps a file whose size and time look right. \\?\ takes long paths.
    if (Test-Path -LiteralPath $half) { Remove-Item -LiteralPath "\\?\$half" -Recurse -Force }
    $code = Invoke-Robocopy
    Assert-Closed # nobody opened BleepLoop while it was being copied
    # Then a listing alone: 0 says that nothing differs.
    if ($code -ge 8 -or (Invoke-Robocopy '/L') -ne 0) { Stop-Here ($text.broken -f $code) }

    # A virus scanner can hold a new file for a moment.
    for ($i = 1; ; $i++) {
      try { [IO.Directory]::Move($half, $trial); break } catch { if ($i -ge 20) { throw } }
      Start-Sleep -Milliseconds 500
    }
    if (Test-Path -LiteralPath $page) { try { Start-Process -FilePath $page } catch { } }
  }

  try { Start-Process -FilePath $exe -WorkingDirectory $here } catch { Stop-Here ($text.refused -f $_.Exception.Message) }
} catch {
  Stop-Here ($text.failed -f $_.Exception.Message)
}
