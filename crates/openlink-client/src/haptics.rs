//! Turns the game's vibration pulses into one even buzz per hit.
//!
//! Games such as Beat Saber keep a buzz going by sending a new, very short pulse every frame.
//! Passing each on as it comes makes the headset start the vibration over again every time. Meta's
//! Link starts it once and stops it when the pulses end (its log shows one "on" and one "off" per
//! cut, about 140 ms apart), and so does this.

use openlink_protocol::HapticPulse;
use std::time::{Duration, Instant};

/// A vibration is started for at least this long, so that the pulses of one hit run on without a
/// seam. It is stopped earlier when they end, and ends by itself if the connection is lost.
const RUN: Duration = Duration::from_millis(250);
/// Started again when this little of it is left and pulses still come.
const RENEW: Duration = Duration::from_millis(30);
/// How much later than its predecessor's end a pulse may come and still continue it: a late frame.
const GRACE: Duration = Duration::from_millis(8);
/// A pulse too short to feel (or "as short as possible", sent as zero or less) lasts this long.
const SHORTEST: Duration = Duration::from_millis(12);
/// Longer than any game needs; keeps a nonsense duration from buzzing on.
const LONGEST: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    Play { amplitude: f32, duration: Duration },
    Stop,
}

/// The vibration of one controller.
#[derive(Debug, Default)]
pub struct Buzz {
    playing: Option<Playing>,
}

#[derive(Debug, Clone, Copy)]
struct Playing {
    amplitude: f32,
    /// When the last pulse ends.
    until: Instant,
    /// When the headset ends it if nothing else is done.
    runs_out: Instant,
}

impl Buzz {
    pub fn pulse(&mut self, p: &HapticPulse, now: Instant) -> Option<Act> {
        // A NaN counts as no vibration.
        let amplitude = if p.amplitude > 0.0 { p.amplitude.min(1.0) } else { 0.0 };
        if amplitude == 0.0 {
            return self.playing.take().map(|_| Act::Stop);
        }
        let asked = Duration::try_from_secs_f32(p.duration_s).unwrap_or(Duration::ZERO);
        let until = now + asked.clamp(SHORTEST, LONGEST) + GRACE;
        if let Some(now_playing) = &mut self.playing {
            if now_playing.amplitude == amplitude && now < now_playing.runs_out {
                now_playing.until = until;
                return self.renew(now);
            }
        }
        Some(self.start(amplitude, until, now))
    }

    /// Called often: stops what has ended.
    pub fn tick(&mut self, now: Instant) -> Option<Act> {
        if self.playing.is_some_and(|p| now >= p.until) {
            self.playing = None;
            return Some(Act::Stop);
        }
        self.renew(now)
    }

    fn renew(&mut self, now: Instant) -> Option<Act> {
        let p = self.playing?;
        (p.until > p.runs_out && p.runs_out.saturating_duration_since(now) <= RENEW)
            .then(|| self.start(p.amplitude, p.until, now))
    }

    fn start(&mut self, amplitude: f32, until: Instant, now: Instant) -> Act {
        let duration = (until - now).max(RUN);
        self.playing = Some(Playing { amplitude, until, runs_out: now + duration });
        Act::Play { amplitude, duration }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openlink_protocol::Hand;

    fn pulse(amplitude: f32, duration_s: f32) -> HapticPulse {
        HapticPulse { hand: Hand::Left, duration_s, frequency_hz: 0.0, amplitude }
    }

    /// Pulses at the given milliseconds, ticked every 2 ms for `len` ms.
    fn run(pulses: &[(u64, HapticPulse)], len: u64) -> Vec<(u64, Act)> {
        let (t0, mut buzz, mut out) = (Instant::now(), Buzz::default(), vec![]);
        for ms in 0..len {
            let now = t0 + Duration::from_millis(ms);
            for (_, p) in pulses.iter().filter(|(at, _)| *at == ms) {
                out.extend(buzz.pulse(p, now).map(|a| (ms, a)));
            }
            if ms % 2 == 0 {
                out.extend(buzz.tick(now).map(|a| (ms, a)));
            }
        }
        out
    }

    fn cut(frame_ms: u64, len_ms: u64, amplitude: f32) -> Vec<(u64, HapticPulse)> {
        (0..len_ms).step_by(frame_ms as usize).map(|t| (t, pulse(amplitude, 1.0 / 60.0))).collect()
    }

    #[test]
    fn a_cut_is_one_buzz() {
        for frame in [8, 11, 16] {
            let acts = run(&cut(frame, 140, 1.0), 400);
            assert_eq!(acts.len(), 2, "{acts:?}");
            assert_eq!(acts[0], (0, Act::Play { amplitude: 1.0, duration: RUN }));
            assert!(acts[1].1 == Act::Stop && (140..=168).contains(&acts[1].0), "{acts:?}");
        }
    }

    #[test]
    fn a_dropped_frame_leaves_no_gap() {
        let mut pulses = cut(8, 140, 1.0);
        pulses.remove(5);
        assert_eq!(run(&pulses, 400).len(), 2);
    }

    #[test]
    fn the_game_can_stop_it() {
        let mut pulses = cut(8, 48, 1.0);
        pulses.push((50, pulse(0.0, 0.0)));
        assert_eq!(run(&pulses, 400)[1], (50, Act::Stop));
        assert_eq!(run(&[(0, pulse(0.0, 0.0))], 50), vec![], "nothing to stop");
    }

    #[test]
    fn a_new_strength_is_played_at_once() {
        let acts = run(&[(0, pulse(0.2, 0.1)), (20, pulse(1.0, 0.1))], 400);
        assert!(matches!(acts[1], (20, Act::Play { amplitude: 1.0, .. })), "{acts:?}");
    }

    #[test]
    fn long_ones_last() {
        // One long pulse is started once, for all of it.
        let acts = run(&[(0, pulse(0.5, 1.0))], 1200);
        assert_eq!(acts.len(), 2, "{acts:?}");
        assert!((1000..=1012).contains(&acts[1].0), "{acts:?}");
        // Pulses that keep coming are renewed before they run out.
        let acts = run(&cut(8, 1000, 0.2), 1200);
        let plays: Vec<u64> = acts.iter().filter(|a| a.1 != Act::Stop).map(|a| a.0).collect();
        assert!(plays.windows(2).all(|w| w[1] - w[0] < RUN.as_millis() as u64), "{acts:?}");
        assert!(acts.last().unwrap().0 >= 1000);
    }

    #[test]
    fn nonsense_is_harmless() {
        for (a, d) in [(f32::NAN, 1.0), (-1.0, 1.0), (1.0, f32::NAN), (1.0, -1.0), (9.0, f32::INFINITY)] {
            for (_, act) in run(&[(0, pulse(a, d))], 100) {
                if let Act::Play { amplitude, duration } = act {
                    assert!(amplitude <= 1.0 && duration <= LONGEST + GRACE);
                }
            }
        }
    }
}
