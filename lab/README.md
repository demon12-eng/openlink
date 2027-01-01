# Lab: the scripts behind the Quest 3 comparison

These produced the numbers in [QUEST3-LINK-COMPARISON.md](../docs/QUEST3-LINK-COMPARISON.md). They are test tools for one Windows PC,
not a finished product. Read a script before you run it. Needs PowerShell 7 and Python 3.

**Layout:** copy the contents of this folder *beside* your checkout, so that the checkout is a folder named `openlink` next to
`questtest.ps1`. The scripts use the release build in `openlink\target\release` and keep their files in a `tools` folder of their own.
They expect Steam in `C:\Program Files (x86)\Steam`.

## Playing and testing

| Script | What it does |
|---|---|
| `start-openlink.cmd` | Starts OpenLink for a session over USB, next to an open Steam. Open OpenLink in the headset, then start SteamVR and the game from Steam. Press Enter when done. |
| `questtest.ps1` | The launcher behind it. Gives SteamVR a private copy of its settings by swapping `%LOCALAPPDATA%\openvr\openvrpaths.vrpath`, and puts the file back on Enter, when OpenLink closes, or when Meta Link starts. |
| `simtest.ps1` | SteamVR with a simulated headset on the same PC. Can drop frames on purpose. |
| `pairtest.py` | Pairs the simulated headset and attacks the connection with recorded and altered packets. |
| `build-openlink.ps1` | Builds and tests with a JDK, Android SDK and NDK you have put into `tools`. Downloads nothing. |

- `questtest.ps1 -FromSteam` asks for administrator rights. It needs them only if your Steam runs as administrator, but always asks.
- After a crash or power cut, run it again **before** using SteamVR with another headset: it then restores SteamVR's file first.
  Closing its window should restore the file too, but that was not tested.
- It refuses to start if `%APPDATA%\openlink` exists, because it would replace those settings. If you use OpenLink normally, you don't need it.
- SteamVR changes Windows' default sound devices while it runs. The launcher puts yours back.

## Measuring (all of these only read)

| Script | What it does |
|---|---|
| `analysis/record_link.py` | Samples Link's USB traffic, encoder load and log four times a second. F8 and F9 mark a bad and a good picture. |
| `analysis/compare_link.py` | Latency, bitrate and frame counts for each minute from Link's own log. |
| `analysis/link_log_stats.py`, `verify.py`, `beatsaber.py` | Summaries over all of Link's logs. |
| `analysis/compare_replays.py` | Cut timing and swing angles from BeatLeader replays, OpenLink against Link. |
| `analysis/watch_obs.py` | OpenLink's latency before and while OBS records. |
| `decbench/decbench.cpp` | Times the Quest's video decoder with several settings. Build it with the NDK and run it through adb. |
| `decbench/h264-vulkan-attempt.patch` | H.264 through Vulkan Video. Works, but is too slow on AMD (about 15 ms a frame). |
| `prototype/` | The first experiments: an AMF encoder test that models Link, and sending over loopback. Not used by OpenLink. |

**Don't publish the output unchecked.** Logs of Link, SteamVR and OpenLink can hold serial numbers, account names, network addresses and folder names.
