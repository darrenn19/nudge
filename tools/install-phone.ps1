<#
.SYNOPSIS
  Puts the current code on a phone plugged in by cable, and checks it's really there.

.DESCRIPTION
  Builds for that phone, installs over what's there (its pairings stay),
  compares what's installed with what was built, starts it, and says what's
  still missing for the full experience.

  -Setup   also switches on what only a computer can, or saves the owner some
           taps: their phone, so ask them first. Lists it before doing it.
  -Check   only looks; changes nothing.

  Never uninstalls, and never turns on the accessibility switch: that one is
  for the phone's owner. If they had it on and the update left Android
  waiting for it, it's turned off and on again.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File tools\install-phone.ps1 -Setup
#>
param([string]$Serial, [switch]$Setup, [switch]$Check, [switch]$SkipBuild)
$ErrorActionPreference = 'Stop'
$pkg = 'io.github.darrenn19.nudge'
$app = Resolve-Path (Join-Path $PSScriptRoot '..\app')
$apk = Join-Path $app 'build\app\outputs\flutter-apk\app-release.apk'

$adb = (Get-Command adb -ErrorAction SilentlyContinue).Source
if (-not $adb) { $adb = 'C:\dev\android\platform-tools\adb.exe' }
$lines = @(& $adb devices | Select-Object -Skip 1 | Where-Object { $_ -match '\S' })
if ($lines -match 'unauthorized') { Write-Host 'A phone is waiting: unlock it and tap "Allow" for USB debugging, then run this again.' }
$ready = @($lines | Where-Object { $_ -match "`tdevice$" } | ForEach-Object { ($_ -split "`t")[0] })
if (-not $Serial) {
  if ($ready.Count -eq 0) { throw 'No phone. Plug it in with a data cable, with Developer options > USB debugging on.' }
  if ($ready.Count -gt 1) {
    foreach ($s in $ready) { Write-Host "  -Serial $s   $(& $adb -s $s shell getprop ro.product.model)" }
    throw 'More than one phone: pick one with -Serial.'
  }
  $Serial = $ready[0]
}
if ($ready -notcontains $Serial) { throw "Phone $Serial isn't ready." }
function Invoke-Phone([string]$c) { (& $adb -s $Serial shell $c) -join "`n" }
# The control service connected, not just switched on.
function Test-Control { (Invoke-Phone 'dumpsys accessibility').Contains('Service[label=Nudge remote control') }
function Get-Prop([string]$n) { (Invoke-Phone "getprop $n").Trim() }

$model = Get-Prop ro.product.model
$device = Get-Prop ro.product.device
$sdk = [int](Get-Prop ro.build.version.sdk)
$abi = Get-Prop ro.product.cpu.abi
Write-Host "Phone: $(Get-Prop ro.product.manufacturer) $model ($device), Android $(Get-Prop ro.build.version.release), $abi"
if ($sdk -lt 24) { throw 'Nudge needs Android 7 or newer.' }
$target = @{ 'arm64-v8a' = 'android-arm64'; 'armeabi-v7a' = 'android-arm'; 'x86_64' = 'android-x64' }[$abi]
if (-not $target) { throw "No build for $abi." }

# Its place in the side button table, as the app will look it up.
$table = (Get-Content (Join-Path $app 'android\app\src\main\assets\side_buttons.json') -Raw | ConvertFrom-Json).phones
$entry = $table | Where-Object { $_.devices -contains $device } | Select-Object -First 1
if (-not $entry) { $entry = $table | Where-Object { @($_.models | Where-Object { $model.ToUpper().StartsWith($_) }).Count } | Select-Object -First 1 }
Write-Host "Side buttons: $(if ($entry) { "in the table ($($entry.name))" } else { 'not in the table: the maker''s usual layout' })"

function Get-Installed {
  $p = @((Invoke-Phone "pm path $pkg") -split "`n" | Where-Object { $_ -match '^package:' })
  if ($p.Count -ne 1) { return $null }
  ((Invoke-Phone "sha256sum '$($p[0].Trim().Substring(8))'") -split '\s')[0]
}

if (-not $Check) {
  if (-not $SkipBuild) {
    Write-Host 'Building the current code...'
    $started = Get-Date
    Push-Location $app
    try { & flutter build apk --release --target-platform $target; if ($LASTEXITCODE -ne 0) { throw 'The build failed: nothing was installed.' } }
    finally { Pop-Location }
    if ((Get-Item $apk).LastWriteTime -lt $started.AddMinutes(-1)) {
      # Gradle leaves the file alone when nothing changed: fine, if it's newer than every source.
      $newest = & git -C (Split-Path $app) ls-files -co --exclude-standard app/lib app/rust app/android core route |
        ForEach-Object { Get-Item -LiteralPath (Join-Path (Split-Path $app) $_) -ErrorAction SilentlyContinue } |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
      if ($newest.LastWriteTime -gt (Get-Item $apk).LastWriteTime) { throw "The build is older than $($newest.Name): not installing a stale one." }
    }
  }
  Add-Type -AssemblyName System.IO.Compression.FileSystem
  $zip = [IO.Compression.ZipFile]::OpenRead($apk)
  try {
    foreach ($f in "lib/$abi/libnudge_bridge.so", "lib/$abi/libapp.so", 'assets/side_buttons.json') {
      if (-not ($zip.Entries | Where-Object FullName -eq $f)) { throw "The build has no ${f}: not installing it." }
    }
  } finally { $zip.Dispose() }

  Write-Host 'Installing...'
  $ErrorActionPreference = 'Continue'
  $said = (& $adb -s $Serial install -r $apk 2>&1 | Out-String)
  $ErrorActionPreference = 'Stop'
  if ($said -match 'UPDATE_INCOMPATIBLE') { throw 'Another build of Nudge (signed differently) is on this phone. Its owner has to uninstall it first; its pairings go with it.' }
  if ($said -notmatch 'Success') { throw "Couldn't install: $said" }
  if ((Get-Installed) -ne (Get-FileHash $apk -Algorithm SHA256).Hash.ToLower()) { throw "What's on the phone isn't what was built." }
  Write-Host 'On the phone: exactly this build.'

  if ($Setup) {
    $perms = @('POST_NOTIFICATIONS', 'NEARBY_WIFI_DEVICES', 'BLUETOOTH_CONNECT', 'BLUETOOTH_SCAN', 'CAMERA', 'RECORD_AUDIO', 'READ_MEDIA_IMAGES', 'READ_MEDIA_VIDEO', 'ACCESS_LOCAL_NETWORK')
    if ($sdk -lt 33) { $perms += 'ACCESS_FINE_LOCATION', 'READ_EXTERNAL_STORAGE' }
    if ($sdk -le 29) { $perms += 'WRITE_EXTERNAL_STORAGE' }
    Write-Host "Switching on: $($perms -join ', '); show over other apps; run in the background; no screen-sharing question each time."
    foreach ($p in $perms) { [void](Invoke-Phone "pm grant $pkg android.permission.$p 2>/dev/null") }
    [void](Invoke-Phone "appops set $pkg SYSTEM_ALERT_WINDOW allow")
    [void](Invoke-Phone "appops set $pkg PROJECT_MEDIA allow")
    [void](Invoke-Phone "dumpsys deviceidle whitelist +$pkg")
  }

  [void](Invoke-Phone 'logcat -b crash -c')
  [void](Invoke-Phone "am start -n $pkg/.MainActivity")
  Start-Sleep 8
  $crash = Invoke-Phone "logcat -d -b crash | grep -A12 '$pkg'"
  if ($crash.Trim()) { Write-Host $crash; throw 'Nudge crashed as it started.' }
  if (-not (Invoke-Phone "pidof $pkg").Trim()) { throw "Nudge isn't running." }
  Write-Host 'Nudge starts and keeps running.'

  # An update can leave the control service switched on but never connected
  # (Android stops the app while starting it): off and on again.
  $key = 'enabled_accessibility_services'
  $on = (Invoke-Phone "settings get secure $key").Trim()
  if ($on.Contains("$pkg/") -and -not (Test-Control)) {
    Write-Host 'The update left control unconnected: turning its switch off and on again.'
    $others = @($on -split ':' | Where-Object { -not $_.StartsWith("$pkg/") }) -join ':'
    if ($others) { [void](Invoke-Phone "settings put secure $key '$others'") } else { [void](Invoke-Phone "settings delete secure $key") }
    Start-Sleep 2
    [void](Invoke-Phone "settings put secure $key '$on'")
    Start-Sleep 3
  }
} elseif (-not (Get-Installed)) {
  Write-Host 'Nudge is not installed.'
  return
} elseif (Test-Path $apk) {
  Write-Host "Same as the last build here: $((Get-Installed) -eq (Get-FileHash $apk -Algorithm SHA256).Hash.ToLower())"
}

Write-Host "`nFor the full experience:"
$d = Invoke-Phone "dumpsys package $pkg"
function Show-Item([bool]$ok, [string]$what, [string]$how) { Write-Host ("  {0} {1}{2}" -f $(if ($ok) { '[x]' } else { '[ ]' }), $what, $(if ($ok) { '' } else { ": $how" })) }
function Test-Grant([string]$p) { $d -match "android\.permission\.${p}: granted=true" }
Show-Item ($sdk -lt 33 -or (Test-Grant POST_NOTIFICATIONS)) 'Notifications' 'allow when Nudge asks'
Show-Item ((Invoke-Phone "appops get $pkg SYSTEM_ALERT_WINDOW") -match 'allow') 'Show over other apps (rotate button, starting by itself)' 'Settings > Apps > Nudge > Appear on top'
Show-Item ((Invoke-Phone 'dumpsys deviceidle whitelist') -match $pkg) 'Runs in the background' 'allow when Nudge asks'
Show-Item (Test-Control) 'Control from the PC' 'Settings > Accessibility > Installed apps > Nudge remote control (the owner''s choice; already on: off and on again)'
Show-Item ((Invoke-Phone "appops get $pkg PROJECT_MEDIA") -match 'allow') 'No screen-sharing question each time' 'run this with -Setup'
Show-Item (Test-Grant RECORD_AUDIO) 'Phone audio on the PC' 'allow when asked'
Show-Item ($sdk -lt 31 -or (Test-Grant BLUETOOTH_CONNECT)) 'Phone audio with Bluetooth headphones' 'allow when asked'
Show-Item ($sdk -ge 31 -or -not $sdk) 'Android 12 or newer' 'some audio features need it'
Write-Host '  [ ] Samsung: Settings > Battery > Background usage limits > Never sleeping apps > Nudge (can''t be checked from here)'
Write-Host '  [ ] Pair it: the QR code on the PC'
