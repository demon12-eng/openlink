# Quest 3 over USB at 120 Hz: OpenLink against Meta Link, and five fixes

Measurements, fixes and dead ends from replacing Meta Quest Link (now "Meta Horizon Link") with
[OpenLink](https://github.com/RyleeeeeUwU/openlink) for Beat Saber. Measured from 26 December 2026 to 1 January 2027.

OpenLink is the work of its author and contributors. This fork starts at commit `8741014` (25 December 2026, v0.3.0),
adds the changes below, and keeps the same licence, GPL-3.0. **The original has moved on since (0.3.1 and later); those
newer changes are not in here.** The work and this document were made with Claude Code, and tested in the game by one player.

- [Results in short](#results-in-short)
- [Test setup](#test-setup)
- [What Meta Link does on this PC](#what-meta-link-does-on-this-pc)
- [Link against OpenLink](#link-against-openlink)
- [Fix 1: hits felt weak (vibration)](#fix-1-hits-felt-weak-vibration)
- [Fix 2: the picture stayed broken after a dropped frame](#fix-2-the-picture-stayed-broken-after-a-dropped-frame)
- [Fix 3: pairing and encryption](#fix-3-pairing-and-encryption)
- [Fix 4: less sound delay](#fix-4-less-sound-delay)
- [Change 5: pacing in the headset, no measurable gain](#change-5-pacing-in-the-headset-no-measurable-gain)
- [Recording with OBS while playing](#recording-with-obs-while-playing)
- [Stutters from another program](#stutters-from-another-program)
- [Encoder and decoder measurements](#encoder-and-decoder-measurements)
- [Things that cost us time](#things-that-cost-us-time)
- [Build it and repeat the measurements](#build-it-and-repeat-the-measurements)
- [Still open](#still-open)
- [Limits of these numbers](#limits-of-these-numbers)

## Results in short

| Beat Saber at 120 Hz, medians | Meta Link | OpenLink |
|---|---|---|
| New pictures completed per second | 60 | **120** |
| Finished frame to display | 33.4 ms | **28.2 ms** |
| Picture taken from SteamVR, per eye | 1568x1712 | **2764x2988** |
| Measured rate | 177 Mbps over USB (set to 300) | 189 Mbps of video (limit 200) |
| Decoding in the headset | **4.3 ms** | 7.8 ms |

- On this PC, Link dropped every other frame at 120 Hz in every session we have logs for.
- OpenLink first felt "sluggish", as if hits needed more force. The sabers were not late: the vibration was being restarted
  on every frame. With one vibration per hit the player called it "way better".
- Recording in OBS with x264 cost about 1 ms. Recording with the graphics card's own encoder cost 17 ms.

## Test setup

| | |
|---|---|
| Headset | Meta Quest 3, Horizon OS build 52345320040100520, 120 Hz, USB 3 cable (5 Gbps) |
| PC | Ryzen 9 5950X, Radeon RX 6900 XT, 64 GB RAM, Windows 11 |
| Graphics driver | AMD Adrenalin 26.11.2 |
| Game | **Beat Saber 1.47.0 (PC, modded), used for all testing in the game**, through SteamVR's OpenXR |
| OpenLink | USB network link (no adb), H.265, 120 Hz, 200 Mbps limit, `foveation_band_percent` 20, `center_resolution_percent` 94 (about 3072x1600 for both eyes) |
| Meta Link | H.264, 300 Mbps fixed, about 3072x1664 for both eyes, sharpening on, 120 Hz |
| Recording | OBS 32.2.1 |

Link's bitrate had been raised to 300 Mbps by hand before any of this. Its other settings were left as they were.

## What Meta Link does on this PC

Link writes a summary of each minute to `%LOCALAPPDATA%\Oculus\Service_*.txt`. Over 1,007 such minutes, 17 to 25 December:

| Per minute | 5th percentile | Median | 95th percentile |
|---|---|---|---|
| Frames the PC presented, per second | 119.4 | 119.9 | 120.0 |
| **Frames Link completed, per second** | 59.9 | **60.0** | 61.7 |
| Frames lost, per second | 57.9 | 59.7 | 60.0 |
| "Encoder backups", per second | 57.8 | 59.7 | 60.0 |
| Encode + transmit | 11.0 ms | 11.3 ms | 11.8 ms |
| Encode | 5.9 ms | 6.2 ms | 6.7 ms |
| Transmit | 4.9 ms | 5.0 ms | 5.3 ms |
| Decode | 4.2 ms | 4.4 ms | 4.5 ms |
| Transmission to light | 26.7 ms | 27.2 ms | 27.5 ms |
| Sensor to light | 68.1 ms | 70.0 ms | 72.3 ms |
| Size of a frame | 302 KB | 308 KB | 320 KB |
| Rate while a frame is being sent | 481 Mbps | 491 Mbps | 494 Mbps |

The best minute reached 66.2 completed frames per second.

**Likely reason (inferred, not proven):** encoding and sending take 11.3 ms together, but a frame at 120 Hz has only 8.33 ms.
If Link does not begin a frame while the last one is still being encoded or sent, every second frame is lost. Our encoder
test reproduces 60 frames and 150 Mbps per second with that rule, and 120 frames and 300 Mbps without it. OpenLink overlaps the two.

**The "looks like 10 Mbps" picture.** This is what started the project: now and then Link looks like a very low bitrate stream
until it is reconnected. We caught the complaint live once, with the USB traffic sampled four times a second:

- The traffic stayed at 176 to 178 Mbps and dynamic bitrate was off, so the bitrate had *not* fallen.
- Headset screenshots were soft, but not blocky.
- The player saw soft text even when standing still, and smudged fast notes.
- That fits two steady properties: SteamVR hands Link a small picture (1568x1712 per eye, while the game draws 1920x2096), and
  half of the frames are missing.

Whether there is another, rarer fault on top is open. Link's log has no usable picture-quality figure (its QP is always 0).

**Not tried:** setting *Encode Resolution Width* to 2688 and *Encode Bitrate* to 150 in Oculus Debug Tool. In our encoder
model Link's way of working then reaches 120 frames per second, at the price of less data for each picture.

## Link against OpenLink

Beat Saber through SteamVR at 120 Hz on the same PC and the same evening (26 December), no recording. Link: 7 minutes of
its own log. OpenLink: 80 readings from three stretches.

| Median | Link | OpenLink |
|---|---|---|
| Finished frame to display | 33.4 ms (encode 5.9 + transmission to light 27.5) | **28.2 ms** ("present-to-photon") |
| Head movement to display | 69.5 ms | about 46 ms (estimate) |
| Encode | 5.9 ms | 6.2 ms |
| Decode | **4.3 ms** | 7.8 ms |
| Pictures completed per second | 60 (3,601 of 7,202 a minute) | **120** |
| Measured rate | 177 Mbps over USB | 189 Mbps of video |
| Graphics card's video encoder, load | 31% | 66% |

Two other counters support Link's 60 per second: 60 pictures of 305 KB make about the 177 Mbps seen on the cable
(120 would be about 290), and its encoder load is half of OpenLink's.

The two programs measure in their own ways. The first row is built from matching stages; **treat the second row with care**,
because OpenLink's figure is our estimate from its tracking log.

A second Link session on 31 December (21 minutes) gave the same picture: 3,600 of 7,198 frames a minute, encode 5.9 ms,
transmit 5.2 ms, decode 4.2 ms, transmission to light 27.4 ms, sensor to light 69.2 ms.

**OpenLink in the first cable test (26 December):**

| | SteamVR Home, 6 min | Beat Saber, about 6 min |
|---|---|---|
| New pictures per second, median | 120.0 | 120 (lowest 5 s: 106.9) |
| Finished frame to display, median | 27.4 ms (decode 6.6, render and display 20.8) | 27.5 ms (highest 34.3) |
| Bitrate, median | 181 Mbps | 193 Mbps |
| Video frames lost on the cable | 0 of 42,545 | 0 of 73,227 |

**Time to draw a frame.** SteamVR showed about 2 ms for the game on Link and a little over 3 ms on OpenLink. That is not latency. The
game draws 1920x2096 per eye for Link and 2764x2988 for OpenLink, twice as many pixels.

## Fix 1: hits felt weak (vibration)

**Complaint:** sharp and smooth, but "I feel like I'm putting more power to my hit". On Link the vibration was felt all through the cut.

**First we checked whether the sabers were late.** BeatLeader replays record every cut, so both systems can be compared as the game saw them:

| Good cuts until 31 December | Link | OpenLink, before the fix |
|---|---|---|
| Number | 89,898 | 12,883 |
| Cut early by (median) | 30.2 ms | 29.3 ms |
| Spread | 15.5 ms | 14.8 ms |
| Share of the full swing, before / after the cut | 99.1% / 99.3% | 99.1% / 99.7% |
| Missed notes | 1.07% | 0.61% |

No sign of late sabers. These are mostly different maps, and a player adapts, so this alone does not prove that both feel the same.

**Cause.** Beat Saber sends a vibration message for each hand on *every frame*, about 240 a second, even with zero strength.
OpenLink passed each one on, which started the headset's vibration over again every time. In the headset's log, Link starts it once
at full strength and stops it about 140 ms later for each cut.

**Fix.** [`openlink-client/src/haptics.rs`](../crates/openlink-client/src/haptics.rs) joins the pulses:

- The first pulse starts a vibration of at least 250 ms. Pulses that follow without a gap keep it going.
- It is renewed when less than 30 ms is left, and stopped as soon as the pulses end (8 ms of grace for a late frame).
- Zero strength stops it at once. A change of strength starts a new one.
- The frequency is left to the headset, and errors are counted instead of ignored.

**Result,** in one session of more than 37 minutes:

| | |
|---|---|
| Messages from the game | 670,913 |
| Vibrations started | 30,989 |
| Failed | 0 |
| Longest wait inside SteamVR (simulated headset) | 0.1 ms |

The player: "looks good now. Actually feels way better." That is one person's judgement and not a blind test. The shorter sound buffer
(fix 4) was installed at the same time and may have helped.

For completeness, the cuts on the evening of the change. The maps differ, so this does not show an effect either way:

| | Maps | Good cuts | Cut early by | Spread | Missed |
|---|---|---|---|---|---|
| OpenLink before, 31 December | 11 | 11,243 | 29.7 ms | 16.1 ms | 0.55% |
| Link, 31 December | 3 | 1,211 | 31.5 ms | 18.1 ms | 1.61% |
| OpenLink after, 1 January | 11 | 5,348 | 34.7 ms | 18.0 ms | 1.23% |

This fix is a commit of its own, directly on top of the original code, so it can be picked without the rest.

## Fix 2: the picture stayed broken after a dropped frame

When the sending thread was busy, an already encoded frame was thrown away and nobody was told. Later frames refer to the lost one, and the
headset could not notice, because frames are numbered only when they are sent. Three frames dropped while SteamVR Home loaded left the
picture broken for the remaining 35 seconds of the stream.

Now the encoder is asked for a full picture (IDR) whenever a frame is dropped. `OPENLINK_DROP_EVERY=N` drops every Nth frame on purpose.
With every 600th dropped: 5,723 frames received, 20 of them full pictures, 0 that could not be decoded. A drop still shows as a brief
hitch, because a full picture is about 570 KB instead of 200 and arrives about 20 ms after the last one instead of 8.3.

## Fix 3: pairing and encryption

Any device that could reach the port was accepted as the headset. It could see the picture and send controller input. "USB cable" mode
did not prevent that, because it took link-local IPv6 peers from every network adapter.

Now a headset is paired once with a 6-digit code, and picture, sound, microphone and tracking are encrypted. The design is in
[ARCHITECTURE.md](ARCHITECTURE.md), "Pairing and encryption". **The protocol version is 23: PC app, driver and headset app must come from
the same build.**

- An attack test sent about 54,000 recorded, repeated and altered packets in 6 seconds. None had an effect.
- In SteamVR with a simulated headset: 119.8 pictures per second at 193 Mbps with encryption, against 119.4 without (that run also
  had forced drops). Frame complete after its vsync, median / p99: -0.05 / 7.46 ms with, 0.24 / 8.55 ms without.
- On the real Quest 3 it ran in every session described here.
- The libraries used (`snow`, `spake2`) have no formal audit, and neither has this use of them.

## Fix 4: less sound delay

Android fills all the output buffer an app is given: 1,536 samples, 32 ms. It now starts with 384 samples (8 ms) and grows by one burst
when the sound has gaps. In the session above it never had to grow, with 0 gaps in the output and 0 packets lost.

By adding up the buffers we estimated about 90 ms of sound delay before, so about 65 ms now. This was not measured with a microphone.

## Change 5: pacing in the headset, no measurable gain

Pictures were made to arrive up to 5.8 ms early at 120 Hz, in case one is late. The app now waits up to 3 ms (was 1.4) for a late one, so
that the others need not be as early. In a simulation with the lateness seen in Beat Saber that saves 1.5 ms with as many repeated pictures.

On the headset it did **not** show: 27.6 and 28.4 ms in two long stretches, against about 28 ms before. It is kept because it did no harm we
could see, but don't expect anything from it.

## Recording with OBS while playing

| Beat Saber, medians | Latency | Encode per frame | Pictures per second |
|---|---|---|---|
| AMD HEVC, before recording | 26 ms | 6.0 ms | 120 |
| **AMD HEVC, recording** | **43 ms** | 8.6 ms | about 114 |
| x264, 10 min before | 27.2 ms | 6.2 ms | 120 |
| **x264, recording 10 min** | **28.3 ms** | 6.3 ms | 120 |
| x264, 13 min before | 27.1 ms (p95 28.7) | 6.20 ms | 120.0 |
| **x264, recording 37 min** | **27.9 ms** (p95 29.7) | 6.25 ms | 119.9 |

- OBS and OpenLink share the graphics card's video encoder. At 8.6 ms a frame no longer fits into the 8.33 ms available, so frames queue up.
  By the player's account, AMD **H.264** instead of AMD HEVC did not help; it is the same hardware.
- x264 settings: CRF 14, `veryfast`, profile `high`, keyframes every 2 s, 1080p60. It used under 3 of the 16 cores.
- The 37-minute recording: 23.8 Mbps on average, 6.6 GB, 3 of 133,866 frames missing, all at the very end. No freeze of 50 ms or more.
  Frame-rate dips below 118: 2.0 a minute, against 1.3 before.
- Start recording before the map. In the first session there was one freeze of about 0.2 s as recording started.
- `OPENLINK_ENCODE_QUEUE=1` picks the card's second encode queue. **Untested:** it might keep the two programs apart.

## Stutters from another program

One evening SteamVR and OpenLink froze together for 0.1 to 0.2 s every few minutes. SteamVR's compositor log showed
`AcquireSync FAILED with WAIT_TIMEOUT`, while encode times stayed normal and nothing was lost on the cable.

| | Remote desktop window open | Closed |
|---|---|---|
| Time recorded | 21.7 min | 12.7 min |
| 5-second stretches with a freeze over 100 ms | 9 | 1 (during what looks like a map loading) |

A strong hint, but not proof: it was not repeated with the window open again. If you see such freezes, close remote desktop programs first.

## Encoder and decoder measurements

**Encoding,** OpenLink's self-test, 600 frames each, no game running, RX 6900 XT, H.265:

| Size, both eyes | Average per frame | Left at 120 Hz |
|---|---|---|
| 3520x1888 (near the default) | 7.5 ms | 0.8 ms |
| 3072x1664 | 5.9 ms | 2.4 ms |
| 2688x1456 | 4.8 ms | 3.5 ms |

84 to 94% of a frame can be read before its last part is done, so sending while encoding works on this card.

**Picture size in SteamVR Home** with a simulated headset on the same PC, last 25 s of one run each:

| | 3456x1808 (default) | 3072x1600 |
|---|---|---|
| Frames received per second | 119.7 | 119.9 |
| Bitrate | 188 Mbps | 192 Mbps |
| Convert + encode, average | about 8.5 ms | about 7.4 ms |
| Frame complete after its vsync, median / p99 | 2.3 / 11.9 ms | 0.6 / 7.7 ms |
| Gaps over 12.5 ms between frames | 85 | 21 |

**Decoding on the Quest 3,** [`decbench`](../lab/decbench/decbench.cpp) with recorded 120 fps clips:

| Stream | Decode |
|---|---|
| H.265, 116 Mbps | 5.2 ms |
| H.265, about 180 to 193 Mbps | 7.1 to 7.3 ms |
| H.265, 344 Mbps | cannot keep up |
| H.264 with CAVLC, 202 Mbps | 4.0 ms |
| H.264 with CAVLC, 318 Mbps | 4.9 ms |

- Decode time follows the number of bits in a frame. None of the decoder settings we tried beat what OpenLink already uses, including
  Qualcomm's separate `low_latency` decoder.
- H.264 decodes about 3 ms faster, which probably explains Link's lead there. But AMD's **Vulkan** driver needs about 15 ms to encode H.264 at
  3072x1600 (H.265: 5.6 ms), too slow for 120 Hz. The attempt is in [`h264-vulkan-attempt.patch`](../lab/decbench/h264-vulkan-attempt.patch).
- AMD's own library (**AMF**) encodes H.264 in about 5.2 ms, but normally hands over whole frames. Sending only after that takes back most of the gain.
- The card's second encoder does not make a single frame faster, and splitting a frame in two gave nothing.

## Things that cost us time

- **Beat Saber says no OpenXR runtime was found.** The launch option `-vrmode oculus` was set in Steam. It makes the game look for Meta's
  runtime. Remove it.
- **SteamVR's desktop view ignores clicks.** Windows does not let a normal program click on one that runs as administrator. If Steam
  or OBS runs as administrator, SteamVR must too.
- **OpenLink and Steam need the same rights.** With Steam as administrator, SteamVR is as well, and OpenLink cannot share pictures with it
  unless it is also started as administrator.
- **The headset showed "Connecting" although it was connected,** because SteamVR had not been started. It now says "Connected. Start SteamVR
  on your PC".
- **The headset's microphone was silent.** It was muted on the Quest itself.
- **"No headset detected" on Link afterwards.** SteamVR was still set to OpenLink. The launcher below puts that back by itself.

## Build it and repeat the measurements

Build as described in the [README](../README.md) and in [CLAUDE.md](../CLAUDE.md). On this PC the NDK's `glslc` was enough, without the Vulkan SDK.
**163 tests pass on Windows. The changes were not built on Linux.**

[`lab/`](../lab/) holds the scripts behind this document, including a launcher that leaves SteamVR's own settings alone and puts everything
back afterwards. Its [README](../lab/README.md) explains each one. No raw logs are published, because Link's logs contain device identifiers and
pairing material. **Don't post yours without checking them.**

## Still open

- The headset's microphone reaches the PC late: 120 to 240 ms are buffered, and samples are dropped all the time. Dictation understood it anyway.
- Recording at 1440p60 with x264, and the second encode queue.
- Decoding takes 3.5 ms longer than on Link, and a decoded picture waits about 4 ms for the display.
- The USB send limit (450 Mbps, a workaround for freezes) was left as it is.
- Saber prediction was matched to Link at 90 Hz by OpenLink's author. At 120 Hz it has not been checked.

## Limits of these numbers

One PC, one headset, one cable, one player. Most comparisons are a single run of 6 to 40 minutes, on different maps. Link may behave differently
on other graphics cards, especially with NVIDIA or at other settings. Medians are given unless stated otherwise, and freezes and dips come from
5-second windows. Corrections and results from other setups are welcome.
