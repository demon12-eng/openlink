//! The PC's end of pairing and connecting (`openlink_protocol::secure`): which headsets may
//! connect, and taking in a new one.
//!
//! New headsets are only answered for a few minutes after the user asked for it in the window.
//! The headset then shows a code, which the user types here. Whoever else asks to pair meanwhile
//! gets the same single try at that code, so a wrong one changes nothing but costs a new code.
//!
//! Nothing here sends by itself: the headset repeats what it wants until it is answered.

use openlink_protocol::secure::{
    self, Answered, Channel, Code, Handshake, Keys, Kind, PairAccept, PairMessage, PcInfo, Peer, PublicKey, Stranger,
};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long new headsets are answered after the user asked for it.
const OPEN_FOR: Duration = Duration::from_secs(180);
/// Codes that may be typed in that time.
const TRIES: u32 = 5;
/// Headsets that may wait for their code at once.
const MOST_GUESTS: usize = 4;
/// A headset that wants to pair and was silent this long is gone; it repeats itself twice a second.
const GUEST_GONE: Duration = Duration::from_secs(8);
/// How long an answered headset has to prove that it knows the code.
const PROOF_WAIT: Duration = Duration::from_secs(4);
/// Answered connections that were not used yet, per headset. Each is used within a round trip;
/// more are only there when an old message is played back.
const MOST_PENDING: usize = 4;
const PENDING_FOR: Duration = Duration::from_secs(5);
/// Handshakes answered per second. Each takes about a fifth of a millisecond on the thread that
/// passes on the tracking, so nobody can keep it busy with them.
const PER_SECOND: f32 = 40.0;

/// For the window.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct View {
    pub peers: Vec<Peer>,
    /// New headsets are answered for this much longer.
    pub open_for: Option<Duration>,
    /// Headsets showing their code.
    pub waiting: Vec<String>,
    /// A code was typed and is being checked.
    pub checking: bool,
    /// How it went last.
    pub outcome: Option<Result<String, String>>,
}

/// What came through a channel other than the connected headset's.
pub enum Opened<'a> {
    Nothing,
    /// To send back.
    Reply(Vec<u8>),
    /// The first datagram of a headset that connects now.
    Connected { key: PublicKey, channel: Arc<Channel>, plain: &'a [u8] },
}

pub struct Pairing(Mutex<Inner>);

struct Inner {
    keys: Keys,
    name: String,
    pending: Vec<Pending>,
    open_until: Option<Instant>,
    tries: u32,
    guests: Vec<Guest>,
    outcome: Option<Result<String, String>>,
    /// Handshakes that may still be answered, and when that was worked out.
    allowance: (f32, Instant),
}

/// A connection that was answered and that nothing came through yet.
struct Pending {
    key: PublicKey,
    channel: Arc<Channel>,
    from: SocketAddr,
    since: Instant,
}

/// A headset that wants to pair.
struct Guest {
    from: SocketAddr,
    heard: Instant,
    accept: PairAccept,
    stranger: Option<Arc<Stranger>>,
    /// Its half of the proof: it shows a code.
    share: Option<Vec<u8>>,
    answer: Option<Answer>,
    paired: bool,
}

struct Answer {
    since: Instant,
    check: Answered,
    message: PairMessage,
}

impl Pairing {
    /// With the keys in the settings folder. If those cannot be read or written, pairing works
    /// until OpenLink ends.
    pub fn load() -> Self {
        let path = dirs::config_dir().map(|d| d.join("openlink").join("pairing.keys"));
        let (keys, error) = match path.map(|p| Keys::load(&p).map_err(|e| format!("{}: {e}", p.display()))) {
            Some(Ok(keys)) => (keys, None),
            Some(Err(e)) => (Keys::unsaved(), Some(e)),
            None => (Keys::unsaved(), Some("there is no settings folder".into())),
        };
        if let Some(e) = &error {
            log::error!("paired headsets cannot be read or saved: {e}");
        }
        let pairing = Self::with(keys, computer_name());
        pairing.0.lock().unwrap().outcome =
            error.map(|e| Err(format!("Paired headsets cannot be read or saved, so they have to be paired again each time. {e}")));
        pairing
    }

    fn with(keys: Keys, name: String) -> Self {
        Self(Mutex::new(Inner {
            keys,
            name,
            pending: Vec::new(),
            open_until: None,
            tries: 0,
            guests: Vec::new(),
            outcome: None,
            allowance: (PER_SECOND, Instant::now()),
        }))
    }

    pub fn knows(&self, key: &PublicKey) -> bool {
        self.0.lock().unwrap().keys.knows(key)
    }

    /// Answers new headsets from now on, for [`OPEN_FOR`].
    pub fn open(&self) {
        let mut s = self.0.lock().unwrap();
        s.guests.clear();
        s.outcome = None;
        s.tries = TRIES;
        s.open_until = Some(Instant::now() + OPEN_FOR);
        log::info!("pairing: waiting for a headset for {} s", OPEN_FOR.as_secs());
    }

    pub fn close(&self) {
        let mut s = self.0.lock().unwrap();
        s.open_until = None;
        s.guests.clear();
    }

    /// The user typed what the headset shows.
    pub fn enter(&self, typed: &str) -> Result<(), &'static str> {
        let code = Code::parse(typed).ok_or("The code has six digits.")?;
        let mut s = self.0.lock().unwrap();
        s.tidy();
        if s.open_until.is_none() {
            return Err("Pairing has ended. Start it again.");
        }
        let mut asked = false;
        for g in s.guests.iter_mut().filter(|g| g.answer.is_none() && !g.paired) {
            let (Some(stranger), Some(share)) = (&g.stranger, &g.share) else { continue };
            if let Some((check, message)) = stranger.answer(code, share) {
                g.answer = Some(Answer { since: Instant::now(), check, message });
                asked = true;
            }
        }
        if !asked {
            return Err("No headset is showing a code yet.");
        }
        s.outcome = None;
        s.tries -= 1;
        Ok(())
    }

    /// Refuses this headset from now on; the session ends it if it is connected.
    pub fn remove(&self, key: &PublicKey) {
        let mut s = self.0.lock().unwrap();
        s.pending.retain(|p| p.key != *key);
        s.outcome = None; // it may say that this one is paired
        if let Err(e) = s.keys.remove(key) {
            log::error!("cannot save the paired headsets: {e}");
            s.outcome = Some(Err(format!("The headset is refused until OpenLink ends, but that could not be saved: {e}")));
        }
    }

    pub fn view(&self) -> View {
        let mut s = self.0.lock().unwrap();
        s.tidy();
        let now = Instant::now();
        let showing = |g: &&Guest| g.share.is_some() && g.answer.is_none() && !g.paired;
        View {
            peers: s.keys.peers().to_vec(),
            open_for: s.open_until.map(|t| t.saturating_duration_since(now)),
            waiting: s.guests.iter().filter(showing).filter_map(|g| Some(g.stranger.as_ref()?.name.clone())).collect(),
            checking: s.guests.iter().any(|g| g.answer.is_some() && !g.paired),
            outcome: s.outcome.clone(),
        }
    }

    /// Answers a handshake message from `from`, if it is to be answered.
    pub fn handshake(&self, h: &Handshake, from: SocketAddr, hotspot: bool) -> Option<Vec<u8>> {
        let mut s = self.0.lock().unwrap();
        s.tidy();
        // Before anything costly.
        if h.kind != Kind::Connect && s.open_until.is_none() {
            return None;
        }
        if !s.allowed() {
            return None;
        }
        match h.kind {
            Kind::Connect => s.connect(h, from, hotspot),
            Kind::Pair => s.guest(h, from),
            Kind::PairFinish => {
                let guest = s.guests.iter_mut().find(|g| g.from == from && g.accept.token() == h.token)?;
                if let Some(stranger) = guest.accept.finish(h) {
                    log::info!("pairing: {} at {from} wants to pair", stranger.name);
                    guest.stranger = Some(Arc::new(stranger));
                    guest.heard = Instant::now();
                }
                None
            }
            Kind::ConnectReply | Kind::PairReply => None,
        }
    }

    /// A datagram that did not come from the connected headset. `buf` takes what it carries.
    pub fn sealed<'a>(&self, datagram: &[u8], from: SocketAddr, buf: &'a mut [u8]) -> Opened<'a> {
        let mut s = self.0.lock().unwrap();
        s.tidy();
        let mut used = None;
        for (i, p) in s.pending.iter().enumerate().filter(|(_, p)| p.from == from) {
            if let Some(plain) = p.channel.open(datagram, buf) {
                used = Some((i, plain.len()));
                break;
            }
        }
        if let Some((i, n)) = used {
            let Pending { key, channel, .. } = s.pending.swap_remove(i);
            // The headset uses only the newest one from now on.
            s.pending.retain(|p| p.key != key);
            return Opened::Connected { key, channel, plain: &buf[..n] };
        }
        match s.pair_message(datagram, from, buf) {
            Some(reply) => Opened::Reply(reply),
            None => Opened::Nothing,
        }
    }
}

impl Inner {
    /// Drops what has run out of time.
    fn tidy(&mut self) {
        let now = Instant::now();
        self.pending.retain(|p| now - p.since < PENDING_FOR);
        let (guests, checking) = (self.guests.len(), self.guests.iter().any(|g| g.answer.is_some() && !g.paired));
        self.guests.retain(|g| {
            now - g.heard < GUEST_GONE && (g.paired || g.answer.as_ref().is_none_or(|a| now - a.since < PROOF_WAIT))
        });
        if guests != self.guests.len() {
            self.checked(checking);
        }
        if self.open_until.is_some_and(|t| now >= t) {
            log::info!("pairing: nobody paired in time");
            self.open_until = None;
            self.guests.clear();
            self.outcome = Some(Err("No headset was paired in time.".into()));
        }
    }

    /// After a headset is gone: if a code was being `checking`, whether it has turned out wrong.
    fn checked(&mut self, checking: bool) {
        if !checking || self.open_until.is_none() || self.guests.iter().any(|g| g.answer.is_some()) {
            return;
        }
        log::warn!("pairing: the code did not match; {} tries left", self.tries);
        self.outcome = Some(Err(if self.tries > 0 {
            "That code did not match. The headset shows a new one.".into()
        } else {
            self.open_until = None;
            self.guests.clear();
            "Too many codes did not match. Start pairing again.".into()
        }));
    }

    /// Counts a handshake against [`PER_SECOND`].
    fn allowed(&mut self) -> bool {
        let (left, since) = &mut self.allowance;
        *left = (*left + since.elapsed().as_secs_f32() * PER_SECOND).min(PER_SECOND);
        *since = Instant::now();
        if *left < 1.0 {
            return false;
        }
        *left -= 1.0;
        true
    }

    fn connect(&mut self, h: &Handshake, from: SocketAddr, hotspot: bool) -> Option<Vec<u8>> {
        let info = PcInfo { name: self.name.clone(), hotspot };
        let Some((key, channel, reply)) = secure::accept(&self.keys, h, &info) else {
            log::debug!("a headset at {from} that is not paired wants to connect");
            return None;
        };
        if self.pending.iter().filter(|p| p.key == key).count() >= MOST_PENDING {
            let oldest = self.pending.iter().position(|p| p.key == key)?;
            self.pending.remove(oldest);
        }
        self.pending.push(Pending { key, channel: Arc::new(channel), from, since: Instant::now() });
        Some(reply)
    }

    fn guest(&mut self, h: &Handshake, from: SocketAddr) -> Option<Vec<u8>> {
        if let Some(g) = self.guests.iter().find(|g| g.from == from && g.accept.token() == h.token) {
            return Some(g.accept.reply().to_vec()); // our answer was lost
        }
        // One that gave up its last code and starts over.
        let checking = self.guests.iter().any(|g| g.from == from && g.answer.is_some() && !g.paired);
        self.guests.retain(|g| g.from != from);
        self.checked(checking);
        if self.open_until.is_none() || self.guests.len() >= MOST_GUESTS {
            return None;
        }
        let accept = PairAccept::new(&self.keys, h, &self.name)?;
        let reply = accept.reply().to_vec();
        self.guests.push(Guest {
            from,
            heard: Instant::now(),
            accept,
            stranger: None,
            share: None,
            answer: None,
            paired: false,
        });
        Some(reply)
    }

    fn pair_message(&mut self, datagram: &[u8], from: SocketAddr, buf: &mut [u8]) -> Option<Vec<u8>> {
        let (i, stranger, message) = self.guests.iter().enumerate().filter(|(_, g)| g.from == from).find_map(|(i, g)| {
            let stranger = g.stranger.clone()?;
            let message = postcard::from_bytes(stranger.channel.open(datagram, buf)?).ok()?;
            Some((i, stranger, message))
        })?;
        let guest = &mut self.guests[i];
        guest.heard = Instant::now();
        let reply = match message {
            PairMessage::Share(share) => {
                // The first one counts: a second try needs a second code.
                guest.share.get_or_insert(share);
                guest.answer.as_ref().map_or(PairMessage::Wait, |a| a.message.clone())
            }
            PairMessage::Confirm(_) if guest.paired => PairMessage::Done,
            PairMessage::Confirm(proof) => {
                if !guest.answer.as_ref()?.check.check(&proof) {
                    self.guests.remove(i);
                    self.checked(true);
                    return None;
                }
                guest.paired = true;
                if let Err(e) = self.keys.add(stranger.peer()) {
                    log::error!("cannot save the paired headsets: {e}");
                    self.outcome = Some(Err(format!("The headset could not be saved: {e}")));
                    self.open_until = None;
                    self.guests.clear();
                    return None;
                }
                log::info!("pairing: paired with {}", stranger.name);
                self.outcome = Some(Ok(format!("{} is paired with this PC.", stranger.name)));
                self.open_until = None;
                self.guests.retain(|g| g.paired);
                PairMessage::Done
            }
            PairMessage::Refused => {
                let checking = guest.answer.is_some() && !guest.paired;
                self.guests.remove(i);
                self.checked(checking);
                return None;
            }
            PairMessage::Wait | PairMessage::Answer { .. } | PairMessage::Done => return None,
        };
        let reply = postcard::to_allocvec(&reply).expect("postcard serialisation into Vec");
        Some(stranger.channel.seal(&reply, <[u8]>::to_vec))
    }
}

/// What the headset calls this PC.
fn computer_name() -> String {
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").ok();
    #[cfg(not(windows))]
    let name = std::fs::read_to_string("/etc/hostname").ok();
    name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| "PC".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use openlink_client::pairing::{Pairing as HeadsetPairing, Progress};
    use openlink_client::TrackingSource;
    use std::net::UdpSocket;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// The PC on a loopback port: what the session does with these datagrams, and nothing else.
    struct Pc {
        pairing: Arc<Pairing>,
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
        connected: Arc<Mutex<Vec<PublicKey>>>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Pc {
        fn start() -> Self {
            let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
            sock.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
            let (pairing, stop) = (Arc::new(Pairing::with(Keys::unsaved(), "my PC".into())), Arc::new(AtomicBool::new(false)));
            let addr = sock.local_addr().unwrap();
            let connected = Arc::new(Mutex::new(Vec::new()));
            let thread = {
                let (pairing, stop, connected) = (pairing.clone(), stop.clone(), connected.clone());
                std::thread::spawn(move || {
                    let (mut buf, mut plain) = ([0; 2048], [0; 2048]);
                    while !stop.load(Ordering::Acquire) {
                        let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
                        let reply = if let Some(h) = Handshake::parse(&buf[..n]) {
                            pairing.handshake(&h.unwrap(), from, false)
                        } else {
                            match pairing.sealed(&buf[..n], from, &mut plain) {
                                Opened::Nothing => None,
                                Opened::Reply(r) => Some(r),
                                Opened::Connected { key, .. } => {
                                    connected.lock().unwrap().push(key);
                                    None
                                }
                            }
                        };
                        if let Some(r) = reply {
                            sock.send_to(&r, from).unwrap();
                        }
                    }
                })
            };
            Self { pairing, addr, stop, connected, thread: Some(thread) }
        }
    }

    impl Drop for Pc {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            let _ = self.thread.take().unwrap().join();
        }
    }

    const STEP: Duration = Duration::from_millis(300);

    fn shown(headset: &mut HeadsetPairing, keys: &Mutex<Keys>, pc: &Pc) -> Code {
        for _ in 0..20 {
            if let Progress::Code(c) = headset.step(keys, "Quest 3", pc.addr, STEP).unwrap() {
                if !pc.pairing.view().waiting.is_empty() {
                    return c;
                }
            }
        }
        panic!("no code");
    }

    fn other(code: Code) -> String {
        if code.to_string() == "123 456" { "654321".into() } else { "123456".into() }
    }

    #[test]
    fn a_headset_is_paired_by_its_code_and_connects() {
        let pc = Pc::start();
        let (mut headset, keys) = (HeadsetPairing::default(), Arc::new(Mutex::new(Keys::unsaved())));
        assert!(matches!(headset.step(&keys, "Quest 3", pc.addr, STEP).unwrap(), Progress::Nobody), "not asked for yet");
        pc.pairing.open();
        assert!(pc.pairing.enter("123456").is_err(), "nobody shows a code");
        let code = shown(&mut headset, &keys, &pc);
        assert_eq!(pc.pairing.view().waiting, ["Quest 3"]);
        pc.pairing.enter(&code.to_string()).unwrap();
        assert!((0..20).any(|_| matches!(headset.step(&keys, "Quest 3", pc.addr, STEP).unwrap(), Progress::Paired)));
        let view = pc.pairing.view();
        assert!(view.outcome.is_some_and(|o| o.is_ok()) && view.open_for.is_none());
        assert_eq!((view.peers.len(), keys.lock().unwrap().peers().len()), (1, 1));

        let found = openlink_client::discover_at(&keys.lock().unwrap(), pc.addr, Duration::from_secs(1)).unwrap().unwrap();
        assert_eq!((found.pc, found.info.name.as_str()), (keys.lock().unwrap().peers()[0].key, "my PC"));
        // Finding it is not connecting to it.
        assert!(pc.connected.lock().unwrap().is_empty());
        let mut client = openlink_client::Client::connect(found.addr, keys.clone(), found.pc).unwrap();
        client.give_up_after(Duration::from_millis(500));
        client.run(&mut Still, 500.0, &AtomicBool::new(false));
        assert_eq!(pc.connected.lock().unwrap().first(), Some(&view.peers[0].key));

        pc.pairing.remove(&view.peers[0].key);
        assert_eq!(pc.pairing.view(), View::default());
        let found = openlink_client::discover_at(&keys.lock().unwrap(), pc.addr, Duration::from_secs(1)).unwrap();
        assert!(found.is_none(), "removed, so not answered");
    }

    #[test]
    fn a_wrong_code_pairs_nobody_and_needs_a_new_one() {
        let pc = Pc::start();
        let (mut headset, keys) = (HeadsetPairing::default(), Mutex::new(Keys::unsaved()));
        pc.pairing.open();
        let code = shown(&mut headset, &keys, &pc);
        pc.pairing.enter(&other(code)).unwrap();
        assert!(pc.pairing.view().checking);
        // Too late to correct it.
        assert!(pc.pairing.enter(&code.to_string()).is_err());
        assert!((0..20).any(|_| matches!(headset.step(&keys, "Quest 3", pc.addr, STEP).unwrap(), Progress::Nobody)));
        std::thread::sleep(STEP);
        assert!(pc.pairing.view().outcome.is_some_and(|o| o.is_err()));
        assert!(pc.pairing.view().peers.is_empty() && keys.lock().unwrap().peers().is_empty());
        let next = shown(&mut headset, &keys, &pc);
        pc.pairing.enter(&next.to_string()).unwrap();
        assert!((0..20).any(|_| matches!(headset.step(&keys, "Quest 3", pc.addr, STEP).unwrap(), Progress::Paired)));
    }

    #[test]
    fn an_impostor_waiting_beside_the_headset_is_not_let_in() {
        let pc = Pc::start();
        let (mut impostor, its_keys) = (HeadsetPairing::default(), Mutex::new(Keys::unsaved()));
        let (mut headset, keys) = (HeadsetPairing::default(), Mutex::new(Keys::unsaved()));
        pc.pairing.open();
        shown(&mut impostor, &its_keys, &pc);
        let mut code = None;
        for _ in 0..20 {
            impostor.step(&its_keys, "Quest 3", pc.addr, STEP).unwrap();
            if let Progress::Code(c) = headset.step(&keys, "Quest 3", pc.addr, STEP).unwrap() {
                code = Some(c);
            }
            if pc.pairing.view().waiting.len() == 2 {
                break;
            }
        }
        pc.pairing.enter(&code.unwrap().to_string()).unwrap();
        for _ in 0..3 {
            assert!(!matches!(impostor.step(&its_keys, "Quest 3", pc.addr, STEP).unwrap(), Progress::Paired));
            if matches!(headset.step(&keys, "Quest 3", pc.addr, STEP).unwrap(), Progress::Paired) {
                break;
            }
        }
        assert!(its_keys.lock().unwrap().peers().is_empty());
        assert_eq!((pc.pairing.view().peers.len(), keys.lock().unwrap().peers().len()), (1, 1));
    }

    #[test]
    fn handshakes_are_limited_and_unasked_ones_ignored() {
        let pairing = Pairing::with(Keys::unsaved(), "my PC".into());
        let start = openlink_protocol::secure::PairStart::new(&Keys::unsaved());
        let h = Handshake::parse(start.datagram()).unwrap().unwrap();
        let from = |port: u16| SocketAddr::from(([10, 0, 0, 1], port));
        assert!(pairing.handshake(&h, from(1), false).is_none());
        pairing.open();
        let answered = (0..1000).filter(|&i| pairing.handshake(&h, from(i), false).is_some()).count();
        assert_eq!(answered, MOST_GUESTS);
        assert!(!pairing.0.lock().unwrap().allowed());
    }

    struct Still;

    impl TrackingSource for Still {
        fn info(&self) -> openlink_protocol::HeadsetInfo {
            openlink_protocol::HeadsetInfo {
                model: "test".into(),
                serial: "test".into(),
                eye_width: 100,
                eye_height: 100,
                refresh_rates: vec![90.0],
                current_refresh_rate: 90.0,
                ipd_m: 0.063,
                fov: [openlink_protocol::Fov { angle_left: -0.8, angle_right: 0.8, angle_up: 0.8, angle_down: -0.8 }; 2],
                decoders: vec![openlink_protocol::Codec::H265],
            }
        }
        fn sample(&mut self, _: i64) -> openlink_protocol::TrackingSample {
            unreachable!("never welcomed")
        }
    }
}
