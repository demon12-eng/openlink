# openlink over the cable, with a private copy of SteamVR's settings: SteamVR's own settings are never edited.
#   .\questtest.ps1 -FromSteam          you start SteamVR and games from Steam, which is left alone. start-openlink.cmd does this.
#                                       SteamVR finds the private settings because its path file (openvrpaths.vrpath) is swapped for
#                                       the session; it is put back at the end, by a hidden guard if this window is just closed, or by
#                                       the next start if Windows went down. Runs as administrator: Steam does here, so SteamVR does,
#                                       and openlink cannot share pictures with a SteamVR that has more rights than itself.
#   .\questtest.ps1 [-Minutes 40]      SteamVR is started here once the headset has connected; the path file is not touched
#   .\questtest.ps1 -Rehearse IFINDEX  the simulated headset instead, over that network adapter's IPv6
#   .\questtest.ps1 -Restore           only put back what an interrupted run left behind
# Ends when you press Enter, close the OpenLink window, start Meta Link, or when tools\questtest\stop appears.
param([int]$Minutes = 40, [int]$Rehearse = 0, [switch]$Restore, [int]$Mbps = 200, [switch]$FromSteam, [int]$Guard = 0, [switch]$Pause)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$t = Join-Path $root 'tools\questtest'
$rel = Join-Path $root 'openlink\target\release'
$steam = 'C:\Program Files (x86)\Steam'
$vr = "$steam\steamapps\common\SteamVR"
$realPath = "$env:LOCALAPPDATA\openvr\openvrpaths.vrpath"
$olDir = "$env:APPDATA\openlink"
$keys = if ($Rehearse) { "$root\tools\simtest\keys\pc.keys" } else { "$t\pairing.keys" }
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if ($FromSteam -and -not $admin) {
    $a = "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`" -FromSteam -Pause -Minutes $Minutes -Mbps $Mbps -Rehearse $Rehearse"
    try { Start-Process pwsh -Verb RunAs -ArgumentList $a } catch { "openlink was not started: $($_.Exception.Message)"; Start-Sleep 8 }
    exit
}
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


# SteamVR and games find SteamVR's settings and drivers through one small file. These swap it and put it back.
function Test-PrivatePaths([string]$Real = $realPath) { [IO.File]::ReadAllText($Real).Replace('\\', '\').Contains($t, [StringComparison]::OrdinalIgnoreCase) }
function Use-PrivatePaths([string]$Real = $realPath, [string]$Backup = "$t\backup\openvrpaths.vrpath", [string]$Private = "$t\openvrpaths.vrpath") {
    if (Test-PrivatePaths $Real) { throw "$Real is swapped already" }
    if ((Get-FileHash $Real).Hash -ne (Get-FileHash $Backup).Hash) { throw "no good backup of $Real" }
    [IO.File]::WriteAllBytes($Real, [IO.File]::ReadAllBytes($Private))
}
function Restore-Paths([string]$Real = $realPath, [string]$Backup = "$t\backup\openvrpaths.vrpath") {
    if (-not (Test-PrivatePaths $Real)) { return }      # not ours (any more): leave it
    if (Test-PrivatePaths $Backup) { throw "the backup $Backup is not SteamVR's own file" }
    [IO.File]::WriteAllBytes($Real, [IO.File]::ReadAllBytes($Backup))
}
# Meta Link opens its Dash when a headset starts Link. SteamVR would still look for openlink's headset then.
function Test-LinkStarted([datetime]$Since, [string]$Name = 'OculusDash') {
    [bool](Get-Process $Name -ErrorAction SilentlyContinue | Where-Object { $_.StartTime -gt $Since })
}
function Restore-All($before) {
    Restore-Paths
    if (Test-Path $olDir) {
        # Kept for the next test, so the headset stays paired. Readable by this user only, like the original.
        if (-not $Rehearse -and (Test-Path "$olDir\pairing.keys")) { Copy-Item "$olDir\pairing.keys" "$t\pairing.keys" -Force }
        if (-not $Rehearse -and (Test-Path "$olDir\last-headset.bin")) { Copy-Item "$olDir\last-headset.bin" $t -Force }
        $extra = Get-ChildItem $olDir -Recurse -File | Where-Object Name -notin 'settings.json','last-headset.bin','last-headset.tmp','last-play-area.bin','pairing.keys'
        if ($extra) { "left in place, unexpected files: $($extra.FullName -join ', ')" } else { Remove-Item -Recurse -Force $olDir }
    }
    foreach ($a in @('playback',0,0), @('playbackComm',0,2), @('recording',1,0), @('recordingComm',1,2)) {
        if ($before.($a[0]) -and [Aud]::Def($a[1], $a[2]) -ne $before.($a[0])) { [Aud]::Set($before.($a[0]), $a[2]) | Out-Null }
    }
    $after = Get-State
    foreach ($k in $after.Keys) { '{0,-22} {1}' -f $k, $(if ("$($before.$k)" -eq "$($after[$k])") { 'unchanged' } else { "CHANGED: $($before.$k) -> $($after[$k])" }) }
    Remove-Item "$t\running" -ErrorAction SilentlyContinue
    "still running: $((Get-Process ($vrNames + 'openlink','mock-headset') -ErrorAction SilentlyContinue).ProcessName -join ', ')"
}

# Closes SteamVR and OpenLink, if they were opened since $Since.
function Stop-Programs([datetime]$Since) {
    try { Restore-Paths } catch { "$_" }       # first, so that whatever starts SteamVR next finds the real one
    $m = Get-Process vrmonitor -ErrorAction SilentlyContinue | Where-Object { $_.StartTime -gt $Since }
    if ($m) { $m.CloseMainWindow() | Out-Null }
    $deadline = (Get-Date).AddSeconds(15)
    while ((Get-Process $vrNames -ErrorAction SilentlyContinue | Where-Object { $_.StartTime -gt $Since }) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500 }
    Get-Process ($vrNames + 'openlink','mock-headset') -ErrorAction SilentlyContinue | Where-Object { $_.StartTime -gt $Since } | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep 2
}
if ($Guard) {
    # Hidden, beside the launcher: cleans up if that is closed without having done so itself.
    Wait-Process -Id $Guard -ErrorAction SilentlyContinue
    if (Test-Path "$t\running") {
        & {
            "launcher gone at $(Get-Date -Format HH:mm:ss); cleaning up"
            Stop-Programs (Get-Item "$t\running").LastWriteTime
            Restore-All (Get-Content "$t\backup\state.json" -Raw | ConvertFrom-Json)
        } *> "$t\out\guard.log"
    }
    exit
}

if (Get-Process ($vrNames + 'openlink') -ErrorAction SilentlyContinue) {
    if ($Pause) { 'SteamVR or openlink is already running. Close it first, then start this again.'; Start-Sleep 10; exit }
    throw 'SteamVR or openlink is already running; not touching it.'
}
if ($Restore) {
    if (-not (Test-Path "$t\running")) { 'nothing to restore'; exit }
    Restore-All (Get-Content "$t\backup\state.json" -Raw | ConvertFrom-Json); exit
}
if (Test-Path "$t\running") {
    'The last run was interrupted; putting things back first.'
    Restore-All (Get-Content "$t\backup\state.json" -Raw | ConvertFrom-Json)
}
if (Test-Path $olDir) { throw "$olDir exists already; not touching it." }

$before = Get-State
$bak = "$t\backup"; New-Item -ItemType Directory -Force $bak, "$t\config", "$t\log", "$t\out" | Out-Null
Copy-Item $realPath $bak; Get-ChildItem "$steam\config" -File | Where-Object Name -match 'vr' | Copy-Item -Destination $bak
$before | ConvertTo-Json | Set-Content "$bak\state.json"
if (Test-PrivatePaths "$bak\openvrpaths.vrpath") { throw "$realPath still points to openlink; not going on." }
Set-Content "$t\running" (Get-Date)
Remove-Item "$t\stop" -ErrorAction SilentlyContinue
if (Test-Path "$t\out\server.log") { Move-Item "$t\out\server.log" "$t\out\server-$(Get-Date (Get-Item "$t\out\server.log").LastWriteTime -Format yyyyMMdd-HHmmss).log" -Force }
Remove-Item "$t\log\*" -Recurse -Force -ErrorAction SilentlyContinue

$dist = "$t\driver\openlink"
if (Test-Path $dist) { Remove-Item -Recurse -Force $dist }
New-Item -ItemType Directory -Force "$dist\bin\win64" | Out-Null
Copy-Item -Recurse -Force "$root\openlink\driver\openlink\*" $dist
Copy-Item "$rel\driver_openlink.dll" "$dist\bin\win64\"
@{ config = @("$t\config"); external_drivers = @($dist); jsonid = 'vrpathreg'; log = @("$t\log"); runtime = @($vr); version = 1 } |
    ConvertTo-Json | Set-Content "$t\openvrpaths.vrpath"
$j = Get-Content "$steam\config\steamvr.vrsettings" -Raw | ConvertFrom-Json -AsHashtable
$j.steamvr.forcedDriver = 'openlink'; $j.steamvr.enableHomeApp = $true; $j.steamvr.preferredRefreshRate = 120.0
$j.Remove('LastKnown')
# The real headset gets the PC's sound and gives its microphone, through Steam's virtual devices. SteamVR makes them Windows'
# defaults while it runs; Restore-All puts the user's own back.
function Get-Endpoint($Name) {
    $d = Get-PnpDevice -Class AudioEndpoint -PresentOnly | Where-Object { $_.FriendlyName -eq $Name -and $_.Status -eq 'OK' } | Select-Object -First 1
    if ($d) { ($d.InstanceId -replace '^SWD\\MMDEVAPI\\','').ToLower() }
}
$out = $in = $null
if (-not $Rehearse) { $out = Get-Endpoint 'Speakers (Steam Streaming Speakers)'; $in = Get-Endpoint 'Microphone (Steam Streaming Microphone)' }
$sound = [bool]($out -and $in)
if (-not $sound) { $out = $before.playback; $in = $before.recording }
"sound and microphone through the headset: $sound"
foreach ($m in 'Meta Quest 3','Meta Quest 3 (mock)') {
    $j.audio["enablePlaybackDeviceOverride_Oculus_$m"] = $true;  $j.audio["playbackDeviceOverride_Oculus_$m"] = $out
    $j.audio["enableRecordingDeviceOverride_Oculus_$m"] = $true; $j.audio["recordingDeviceOverride_Oculus_$m"] = $in
}
$j | ConvertTo-Json -Depth 20 | Set-Content "$t\config\steamvr.vrsettings"
Copy-Item "$steam\config\steamapps.vrmanifest" "$t\config\" -ErrorAction SilentlyContinue

if (-not $FromSteam) { $env:VR_PATHREG_OVERRIDE = "$t\openvrpaths.vrpath" }
$env:RUST_LOG = 'info'
$started = Get-Date; $server = $mock = $null
try {
    if ($FromSteam) {
        Start-Process pwsh -WindowStyle Hidden -ArgumentList "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`" -Guard $PID -Rehearse $Rehearse"
        Use-PrivatePaths
    }
    New-Item -ItemType Directory -Force $olDir | Out-Null
    # 20 and 94 give about 3072x1600, which leaves the encoder room at 120 Hz.
    @{ connection = 'Usb'; refresh_rate = 120.0; bitrate_mbps = $Mbps; foveation_band_percent = 20; center_resolution_percent = 94; speakers = $sound; microphone = $sound } |
        ConvertTo-Json | Set-Content "$olDir\settings.json"
    if (Test-Path $keys) { Copy-Item $keys "$olDir\pairing.keys" }
    if (-not $Rehearse -and (Test-Path "$t\last-headset.bin")) { Copy-Item "$t\last-headset.bin" $olDir }
    $server = Start-Process "$rel\openlink.exe" -PassThru -RedirectStandardError "$t\out\server.log" -RedirectStandardOutput "$t\out\server.stdout.log"
    if ($Rehearse) {
        Start-Sleep 3
        $mock = Start-Process "$rel\mock-headset.exe" -ArgumentList '--usb-network', "$Rehearse", '--keys', "$root\tools\simtest\keys\headset.keys" -PassThru -WindowStyle Hidden -RedirectStandardError "$t\out\mock.log" -RedirectStandardOutput "$t\out\mock.stdout.log"
    }
    "OpenLink is open, waiting for the headset ($(Get-Date -Format HH:mm:ss))"
    if ($FromSteam) {
        'Open OpenLink in the headset, then start SteamVR and your game from Steam.'
        'When you are done, press Enter here. SteamVR closes and its settings are put back. Steam stays open.'
    }
    if ($Rehearse -and $FromSteam) { & "$steam\steam.exe" -applaunch 250820 }   # what clicking SteamVR in Steam does
    $keysWork = $FromSteam -and -not [Console]::IsInputRedirected
    $end = $started.AddMinutes($Minutes); $vrUp = $null; $why = 'time is up'
    if ($Rehearse) { $end = $started.AddSeconds($(if ($FromSteam) { 150 } else { 60 })) }
    while ((Get-Date) -lt $end) {
        Start-Sleep -Milliseconds 500
        if (Test-Path "$t\stop") { $why = 'asked to stop'; break }
        if (Test-LinkStarted $started) { $why = 'Meta Link was started'; break }
        if ($server.HasExited) { $why = "OpenLink was closed (exit code $($server.ExitCode))"; break }
        if ($keysWork -and [Console]::KeyAvailable -and [Console]::ReadKey($true).Key -eq 'Enter') { $why = 'you pressed Enter'; break }
        if ($FromSteam) {
            if (-not $vrUp -and (Get-Process vrserver -ErrorAction SilentlyContinue)) { $vrUp = Get-Date; "SteamVR was started ($(Get-Date -Format HH:mm:ss))" }
            if ($Rehearse -and $vrUp -and $end -gt $vrUp.AddSeconds(45)) { $end = $vrUp.AddSeconds(45); $why = 'rehearsal over' }
        } elseif (-not $vrUp) {
            if (Select-String -Path "$t\out\server.log" -Pattern 'connected from' -Quiet) {
                "headset connected, starting SteamVR ($(Get-Date -Format HH:mm:ss))"
                & "$vr\bin\win64\vrstartup.exe"; $vrUp = Get-Date
                if ($Rehearse) { $end = $vrUp.AddSeconds(45); $why = 'rehearsal over' }
            }
        } elseif ((Get-Date) -gt $vrUp.AddSeconds(40) -and -not (Get-Process vrserver -ErrorAction SilentlyContinue)) { $why = 'SteamVR was closed'; break }
    }
    "ending: $why ($(Get-Date -Format HH:mm:ss))"
    if ($vrUp) { "private settings used by SteamVR: $(Test-Path "$t\log\vrserver.txt")" }
} catch { "TEST STOPPED: $_" } finally {
    Stop-Programs $started
    Remove-Item Env:VR_PATHREG_OVERRIDE -ErrorAction SilentlyContinue
    Restore-All ([pscustomobject]$before)
}
if ($Pause) { ''; 'Done. Press Enter to close this window.'; [Console]::ReadLine() | Out-Null }
