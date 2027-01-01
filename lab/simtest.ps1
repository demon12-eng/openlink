# Streams SteamVR to openlink's simulated headset, using a private copy of SteamVR's settings.
# SteamVR's real driver list and settings are not edited; they are backed up and compared anyway.
#   .\simtest.ps1 [-Seconds 40] [-Bands 25,20] [-DropEvery 0]   (DropEvery N: the server drops every Nth frame on purpose)
param([int]$Seconds = 40, [int[]]$Bands = @(25, 20), [int]$DropEvery = 0)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$t = Join-Path $root 'tools\simtest'
$rel = Join-Path $root 'openlink\target\release'
$steam = 'C:\Program Files (x86)\Steam'
$vr = "$steam\steamapps\common\SteamVR"
$realPath = "$env:LOCALAPPDATA\openvr\openvrpaths.vrpath"
$olDir = "$env:APPDATA\openlink"
$vrNames = 'vrserver','vrmonitor','vrcompositor','vrdashboard','vrstartup','vrserverhelper','vrprismhost','vrservice','vrwebhelper','steamtours'

Add-Type -TypeDefinition @'
using System; using System.Runtime.InteropServices;
[ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")] class MMEnum {}
[ComImport, Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMEnum { int EnumAudioEndpoints(int f, int m, out IntPtr c); int GetDefaultAudioEndpoint(int f, int r, out IMMDev d); }
[ComImport, Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDev { int Activate(IntPtr a, int b, IntPtr c, out IntPtr d); int OpenPropertyStore(int a, out IntPtr p); int GetId([MarshalAs(UnmanagedType.LPWStr)] out string id); }
[ComImport, Guid("870AF99C-171D-4F9E-AF0D-E63DF40C2BC9")] class PolCfg {}
[ComImport, Guid("F8679F50-850A-41CF-9C72-430F290290C8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IPol { int a1(); int a2(); int a3(); int a4(); int a5(); int a6(); int a7(); int a8(); int a9(); int a10(); [PreserveSig] int SetDefaultEndpoint([MarshalAs(UnmanagedType.LPWStr)] string id, int role); }
public static class Aud { public static int Set(string id, int role) { return ((IPol)(object)new PolCfg()).SetDefaultEndpoint(id, role); }
   public static string Def(int flow, int role) { IMMDev d; string id;
  if (((IMMEnum)(object)new MMEnum()).GetDefaultAudioEndpoint(flow, role, out d) != 0) return ""; d.GetId(out id); return id; } }
'@

function Get-State {
    $s = [ordered]@{ vrpath = (Get-FileHash $realPath).Hash }
    foreach ($f in Get-ChildItem "$steam\config" -File | Where-Object Name -match 'vr') { $s[$f.Name] = (Get-FileHash $f.FullName).Hash }
    $s['playback'] = [Aud]::Def(0,0); $s['playbackComm'] = [Aud]::Def(0,2)
    $s['recording'] = [Aud]::Def(1,0); $s['recordingComm'] = [Aud]::Def(1,2)
    $s['openxr'] = (Get-ItemProperty 'HKLM:\SOFTWARE\Khronos\OpenXR\1').ActiveRuntime
    $s['firewall'] = @(Get-NetFirewallApplicationFilter -ErrorAction SilentlyContinue | Where-Object Program -match 'openlink|mock-headset').Count
    $s
}

if (Get-Process $vrNames -ErrorAction SilentlyContinue) { throw 'SteamVR is already running; not touching it.' }
if (Test-Path $olDir) { throw "$olDir exists already; not touching it." }

# Pairs the simulated headset with this PC app first, as a user would; the keys are only for this test.
& python "$root\pairtest.py" "$t\keys"
if ($LASTEXITCODE) { throw 'pairing the simulated headset failed' }

$before = Get-State
$bak = Join-Path $t 'backup'; New-Item -ItemType Directory -Force $bak, "$t\config", "$t\log", "$t\out" | Out-Null
Copy-Item $realPath $bak; Get-ChildItem "$steam\config" -File | Where-Object Name -match 'vr' | Copy-Item -Destination $bak
$before | ConvertTo-Json | Set-Content "$bak\state.json"

# The driver folder, as scripts\install-driver.ps1 assembles it, without registering it.
$dist = Join-Path $t 'driver\openlink'
if (Test-Path $dist) { Remove-Item -Recurse -Force $dist }
New-Item -ItemType Directory -Force "$dist\bin\win64" | Out-Null
Copy-Item -Recurse -Force "$root\openlink\driver\openlink\*" $dist
Copy-Item "$rel\driver_openlink.dll" "$dist\bin\win64\"

# Private SteamVR settings: the user's, with only openlink's driver and the same audio devices.
@{ config = @("$t\config"); external_drivers = @($dist); jsonid = 'vrpathreg'; log = @("$t\log"); runtime = @($vr); version = 1 } |
    ConvertTo-Json | Set-Content "$t\openvrpaths.vrpath"
$j = Get-Content "$steam\config\steamvr.vrsettings" -Raw | ConvertFrom-Json -AsHashtable
$j.steamvr.forcedDriver = 'openlink'; $j.steamvr.enableHomeApp = $true; $j.steamvr.preferredRefreshRate = 120.0
$j.Remove('LastKnown')
foreach ($m in 'Meta Quest 3','Meta Quest 3 (mock)') {
    $j.audio["enablePlaybackDeviceOverride_Oculus_$m"] = $true;  $j.audio["playbackDeviceOverride_Oculus_$m"] = $before.playback
    $j.audio["enableRecordingDeviceOverride_Oculus_$m"] = $true; $j.audio["recordingDeviceOverride_Oculus_$m"] = $before.recording
}
$j | ConvertTo-Json -Depth 20 | Set-Content "$t\config\steamvr.vrsettings"
Copy-Item "$steam\config\steamapps.vrmanifest" "$t\config\" -ErrorAction SilentlyContinue
Remove-Item "$t\log\*", "$t\out\*" -Recurse -Force -ErrorAction SilentlyContinue

$mine = [System.Collections.Generic.List[object]]::new()
function Start-Mine([string]$Exe, [string[]]$Arguments, [string]$Name) {
    $p = @{ FilePath = $Exe; PassThru = $true; WindowStyle = 'Hidden'; RedirectStandardError = "$t\out\$Name.log"; RedirectStandardOutput = "$t\out\$Name.stdout.log" }
    if ($Arguments) { $p.ArgumentList = $Arguments }
    $x = Start-Process @p; $mine.Add($x); $x
}
function Set-Openlink([int]$Band, [int]$Center) {
    New-Item -ItemType Directory -Force $olDir | Out-Null
    @{ refresh_rate = 120.0; bitrate_mbps = 200; foveation_band_percent = $Band; center_resolution_percent = $Center; speakers = $false; microphone = $false } |
        ConvertTo-Json | Set-Content "$olDir\settings.json"
}
$env:VR_PATHREG_OVERRIDE = "$t\openvrpaths.vrpath"
$env:RUST_LOG = 'info'
if ($DropEvery) { $env:OPENLINK_DROP_EVERY = "$DropEvery" }
$started = Get-Date
try {
    $first = $true
    # Band 25, center 100 is openlink's default; 20 and 94 give about 3072x1600.
    foreach ($band in $Bands) {
        Set-Openlink $band $(if ($band -eq 25) { 100 } else { 94 })
        Copy-Item "$t\keys\pc.keys" "$olDir\pairing.keys"
        if ($first) { Copy-Item "$t\last-headset.bin" $olDir }
        $server = Start-Mine "$rel\openlink.exe" @('--headless') "server$band"
        Start-Sleep 1
        $mock = Start-Mine "$rel\mock-headset.exe" @('--keys', "$t\keys\headset.keys", '--poses-out', "$t\out\frames$band.txt", '--video-out', "$t\out\video$band.h265") "mock$band"
        if ($first) {
            & "$vr\bin\win64\vrstartup.exe"
            $deadline = (Get-Date).AddSeconds(45)
            while (-not (Get-Process vrcompositor -ErrorAction SilentlyContinue) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500 }
            if (-not (Get-Process vrcompositor -ErrorAction SilentlyContinue)) { throw 'SteamVR did not start its compositor' }
            if (-not (Test-Path "$t\log\vrserver.txt")) { throw 'SteamVR is not using the private settings' }
            Start-Sleep 20      # let SteamVR and its home scene load
            $first = $false
        } else { Start-Sleep 4 }
        $from = (Get-Content "$t\out\frames$band.txt" -ErrorAction SilentlyContinue | Measure-Object).Count
        "$band skip $from" | Add-Content "$t\out\skip.txt"
        Start-Sleep $Seconds
        Get-Process $vrNames -ErrorAction SilentlyContinue | Select-Object ProcessName, Id, CPU | Out-String | Add-Content "$t\out\processes.txt"
        Stop-Process -Id $mock.Id, $server.Id -Force -ErrorAction SilentlyContinue
        Start-Sleep 1
    }
} catch { Write-Host "TEST STOPPED: $_" } finally {
    # SteamVR was not running before, so these are the ones this script started.
    $m = Get-Process vrmonitor -ErrorAction SilentlyContinue
    if ($m) { $m.CloseMainWindow() | Out-Null }
    $deadline = (Get-Date).AddSeconds(15)
    while ((Get-Process $vrNames -ErrorAction SilentlyContinue) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500 }
    $left = Get-Process $vrNames -ErrorAction SilentlyContinue | Where-Object { $_.StartTime -gt $started }
    if ($left) { Write-Host "closing the rest: $($left.ProcessName -join ', ')"; $left | Stop-Process -Force -ErrorAction SilentlyContinue }
    foreach ($p in $mine) { if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue } }
    Remove-Item Env:VR_PATHREG_OVERRIDE; Remove-Item Env:OPENLINK_DROP_EVERY -ErrorAction SilentlyContinue
    Start-Sleep 2
    if (Test-Path $olDir) {
        $extra = Get-ChildItem $olDir -Recurse -File | Where-Object Name -notin 'settings.json','last-headset.bin','last-headset.tmp','last-play-area.bin','pairing.keys'
        if ($extra) { Write-Host "left in place, unexpected files: $($extra.FullName -join ', ')" } else { Remove-Item -Recurse -Force $olDir }
    }
    # SteamVR switches Windows' default audio devices and does not switch them back when it is killed.
    foreach ($a in @('playback',0,0), @('playbackComm',0,2), @('recording',1,0), @('recordingComm',1,2)) {
        if ($before[$a[0]] -and [Aud]::Def($a[1], $a[2]) -ne $before[$a[0]]) { [Aud]::Set($before[$a[0]], $a[2]) | Out-Null }
    }
    $after = Get-State
    foreach ($k in $before.Keys) { '{0,-22} {1}' -f $k, $(if ("$($before[$k])" -eq "$($after[$k])") { 'unchanged' } else { "CHANGED: $($before[$k]) -> $($after[$k])" }) }
    "still running: $((Get-Process ($vrNames + 'openlink','mock-headset') -ErrorAction SilentlyContinue).ProcessName -join ', ')"
}
