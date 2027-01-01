//! Platform-independent headset client.
//!
//! The Quest app supplies a [`TrackingSource`] backed by OpenXR; the `mock-headset` binary
//! supplies a synthetic one so the whole PC side can be exercised without a headset.
//!
//! Threading mirrors what the real app needs:
//! * the **tracking thread** (the caller of [`Client::run`]) samples at a fixed high rate and
//!   sends immediately;
//! * a **receive thread** answers clock pings the instant they arrive, so the `t1`/`t2`
//!   timestamps are not inflated by waiting for the next tracking tick. It also reassembles
//!   the video stream and hands complete frames to [`Client::video_frames`], and queues game
//!   audio for [`Client::speakers`].
//!
//! The microphone goes the other way through [`Client::microphone`], from whatever thread the
//! platform records on.
//!
//! All of it goes through an encrypted channel to a PC this headset is paired with ([`pairing`],
//! `openlink_protocol::secure`), which the tracking thread asks for and the receive thread sets up.

pub mod haptics;
pub mod pacing;
pub mod pairing;
pub mod status;

use openlink_protocol::{
    self as proto,
    audio::{self, JitterBuffer, Packetizer},
    time::monotonic_ns,
    video, Batteries, ControllerModel, HapticPulse, HeadsetInfo, HeadsetMessage, HeadsetVideoStats,
    PlayArea, ServerMessage, StreamConfig, TrackingSample,
};
use openlink_protocol::secure::{Channel, Connecting, Handshake, Keys, PcInfo, PublicKey};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub trait TrackingSource {
    fn info(&self) -> HeadsetInfo;
    /// Sample every device **at** `time_ns` (headset clock). No forward prediction.
    fn sample(&mut self, time_ns: i64) -> TrackingSample;
    fn haptics(&mut self, _pulse: HapticPulse) {}
    /// Called every round, after the pulses that came in: time to end a vibration.
    fn haptics_tick(&mut self) {}
    /// Read every [`STATUS_PERIOD`] on the tracking thread, so it must be quick; `None` if
    /// this source has no batteries to report.
    fn battery(&mut self) -> Option<Batteries> {
        None
    }
    /// The controllers in use (left, right), read every [`STATUS_PERIOD`]; `None` if this
    /// source cannot tell.
    fn controllers(&mut self) -> Option<[Option<ControllerModel>; 2]> {
        None
    }
    /// The boundary in tracking space, read every [`STATUS_PERIOD`] and checked for changes on
    /// every sample, so it must be quick; `None` while the headset has none.
    fn play_area(&mut self) -> Option<PlayArea> {
        None
    }
}

/// How often the battery and controllers are reported. They change slowly, and resending
/// regularly also makes up for a lost datagram.
pub const STATUS_PERIOD: Duration = Duration::from_secs(5);
/// How often the video counters are reported, for the desktop app's statistics.
pub const STATS_PERIOD: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Default)]
pub struct ClientState {
    pub welcome: Option<StreamConfig>,
    pub video: video::ReassemblyStats,
    /// Complete frames dropped because the consumer of [`Client::video_frames`] fell behind.
    pub video_overflow: u64,
    /// When the server last asked for the headset's log ([`ServerMessage::LogCapture`]).
    pub log_capture: Option<Instant>,
    /// Counts the connections made: a new one starts with nothing known on either side.
    pub connections: u64,
    /// When the server last showed that it is there and takes us: its clock pings (four a
    /// second) and `Welcome`s (two) count, video does not need to.
    pub last_heard: Option<Instant>,
}

impl ClientState {
    /// Whether the desktop app is gathering logs and wants the headset's
    /// ([`Client::log_sender`]).
    pub fn log_capture_requested(&self) -> bool {
        self.welcome.is_some() && self.log_capture.is_some_and(|t| t.elapsed() < proto::LOG_CAPTURE_TIMEOUT)
    }
}

/// Frames waiting for the decoder. More than this and the oldest are of no use anyway.
const VIDEO_QUEUE: usize = 4;
/// How often the receive thread looks whether the client is gone while nothing arrives.
const RX_POLL: Duration = Duration::from_millis(250);
/// Reserve the game audio buffer keeps against Wi-Fi jitter, on top of what the jitter needs.
const SPEAKER_MARGIN_MS: u32 = 10;

/// The server has been silent for this long: it may have started again and not know our channel any
/// more. Its clock pings come four times a second.
const RECONNECT_AFTER: Duration = Duration::from_secs(1);

/// The socket to the server and the channel through it.
struct Link {
    sock: UdpSocket,
    channel: Mutex<Option<Arc<Channel>>>,
    /// A connection asked for and not answered yet.
    connecting: Mutex<Option<Connecting>>,
}

impl Link {
    /// Sends nothing until there is a channel: nothing leaves the headset in the clear.
    fn send(&self, plain: &[u8]) {
        let channel = self.channel.lock().unwrap().clone();
        if let Some(c) = channel {
            let _ = c.seal(plain, |d| self.sock.send(d));
        }
    }

    fn message(&self, message: &HeadsetMessage) {
        self.send(&proto::encode(message));
    }

    /// Takes the server's answer to [`Link::connecting`]. Whether that made a channel.
    fn connected(&self, reply: &Handshake) -> bool {
        let mut connecting = self.connecting.lock().unwrap();
        let Some((channel, _)) = connecting.as_mut().and_then(|c| c.finish(reply)) else { return false };
        *connecting = None;
        *self.channel.lock().unwrap() = Some(Arc::new(channel));
        true
    }
}

pub struct Client {
    link: Arc<Link>,
    keys: Arc<Mutex<Keys>>,
    pc: PublicKey,
    server: SocketAddr,
    state: Arc<Mutex<ClientState>>,
    haptics: Receiver<HapticPulse>,
    video: Option<Receiver<video::Frame>>,
    speakers: Arc<Mutex<JitterBuffer>>,
    /// Testing: video datagrams to throw away, in millionths ([`Client::simulate_video_loss`]).
    video_loss_ppm: Arc<std::sync::atomic::AtomicU32>,
    give_up_after: Option<Duration>,
    /// Ends the receive thread, and with it the video frames' channel.
    closed: Arc<AtomicBool>,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
    }
}

/// How long the server has been silent, as far as this thread can tell.
struct Silence {
    since: Instant,
    last_tick: Instant,
}

impl Silence {
    /// A thread that did not run for this long was not listening either: the headset slept.
    const ASLEEP: Duration = Duration::from_secs(1);

    fn new(now: Instant) -> Self {
        Self { since: now, last_tick: now }
    }

    fn tick(&mut self, now: Instant, last_heard: Option<Instant>) -> Duration {
        if now - self.last_tick >= Self::ASLEEP {
            self.since = now;
        }
        self.last_tick = now;
        self.since = last_heard.map_or(self.since, |t| t.max(self.since));
        now.saturating_duration_since(self.since)
    }
}

impl Client {
    /// To the paired PC `pc`, which is (or will be) at `server`.
    pub fn connect(server: SocketAddr, keys: Arc<Mutex<Keys>>, pc: PublicKey) -> std::io::Result<Self> {
        let sock = socket_for(server)?;
        sock.connect(server)?;
        openlink_protocol::net::set_recv_buffer(&sock, 4 << 20);
        let state = Arc::new(Mutex::new(ClientState::default()));
        let (tx, haptics) = mpsc::channel();
        let (video_tx, video) = mpsc::sync_channel(VIDEO_QUEUE);
        let speakers = Arc::new(Mutex::new(JitterBuffer::new(audio::SPEAKER_CHANNELS, SPEAKER_MARGIN_MS)));
        let rx_speakers = speakers.clone();

        sock.set_read_timeout(Some(RX_POLL))?;
        let link = Arc::new(Link { sock, channel: Mutex::default(), connecting: Mutex::default() });
        let rx_link = link.clone();
        let closed = Arc::new(AtomicBool::new(false));
        let rx_closed = closed.clone();
        let rx_state = state.clone();
        let video_loss_ppm = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let rx_loss = video_loss_ppm.clone();
        std::thread::Builder::new()
            .name("openlink-rx".into())
            .spawn(move || {
                let (mut buf, mut plain) = ([0u8; 2048], [0u8; 2048]);
                let mut channel: Option<Arc<Channel>> = None;
                let mut reassembler = video::Reassembler::default();
                let mut rng = 0x9e37_79b9u32;
                loop {
                    let n = match rx_link.sock.recv(&mut buf) {
                        Ok(n) => n,
                        Err(e) => {
                            use std::io::ErrorKind::{ConnectionRefused, TimedOut, WouldBlock};
                            if rx_closed.load(Ordering::Acquire) {
                                return;
                            }
                            // Refused: nothing listens there yet (ICMP port unreachable). Other
                            // errors are the network going away for a moment.
                            if !matches!(e.kind(), ConnectionRefused | TimedOut | WouldBlock) {
                                std::thread::sleep(Duration::from_millis(20));
                            }
                            continue;
                        }
                    };
                    if let Some(reply) = Handshake::parse(&buf[..n]) {
                        if reply.is_ok_and(|r| rx_link.connected(&r)) {
                            channel = rx_link.channel.lock().unwrap().clone();
                            let mut st = rx_state.lock().unwrap();
                            // It knows nothing of the last session, if there was one.
                            st.welcome = None;
                            st.log_capture = None;
                            st.connections += 1;
                            st.last_heard = Some(Instant::now());
                        }
                        continue;
                    }
                    // Anything else is not from our PC, or not new.
                    let Some(datagram) = channel.as_ref().and_then(|c| c.open(&buf[..n], &mut plain)) else {
                        continue;
                    };
                    if video::is_video(datagram) {
                        let loss = rx_loss.load(std::sync::atomic::Ordering::Relaxed);
                        if loss > 0 {
                            rng ^= rng << 13;
                            rng ^= rng >> 17;
                            rng ^= rng << 5;
                            if rng % 1_000_000 < loss {
                                continue;
                            }
                        }
                        on_video(&rx_link, &mut reassembler, datagram, &video_tx, &rx_state);
                        continue;
                    }
                    if let Some(p) = audio::parse(datagram) {
                        if p.stream == audio::Stream::Speakers {
                            rx_speakers.lock().unwrap().push(p.seq, p.pcm);
                        }
                        continue;
                    }
                    let t1 = monotonic_ns();
                    match proto::decode::<ServerMessage>(datagram) {
                        Ok(ServerMessage::ClockPing { t0 }) => {
                            // Answered first: the reply's timing is what clock sync measures.
                            let pong = HeadsetMessage::ClockPong {
                                t0,
                                t1,
                                t2: monotonic_ns(),
                            };
                            rx_link.message(&pong);
                            rx_state.lock().unwrap().last_heard = Some(Instant::now());
                        }
                        Ok(ServerMessage::Welcome(cfg)) => {
                            let mut st = rx_state.lock().unwrap();
                            if st.welcome.is_none() {
                                log::info!("server accepted us: {cfg:?}");
                                // A new session: its video and audio start over.
                                reassembler.restart();
                                rx_speakers.lock().unwrap().reset();
                            }
                            st.welcome = Some(cfg);
                            st.last_heard = Some(Instant::now());
                        }
                        Ok(ServerMessage::Haptics(p)) => {
                            let _ = tx.send(p);
                        }
                        Ok(ServerMessage::LogCapture { active }) => {
                            let mut st = rx_state.lock().unwrap();
                            if active != st.log_capture.is_some() {
                                log::info!("desktop app {} gathering logs", if active { "started" } else { "stopped" });
                            }
                            st.log_capture = active.then(Instant::now);
                        }
                        Ok(ServerMessage::Disconnect) => {
                            log::info!("server closed the session");
                            let mut st = rx_state.lock().unwrap();
                            st.welcome = None;
                            st.log_capture = None;
                        }
                        Err(e) => log::debug!("bad datagram: {e}"),
                    }
                }
            })?;

        Ok(Self {
            link,
            keys,
            pc,
            server,
            state,
            haptics,
            video: Some(video),
            speakers,
            video_loss_ppm,
            give_up_after: None,
            closed,
        })
    }

    /// Has [`Client::run`] return once the server was silent for `after`, rather than wait for it
    /// forever: it may be reachable in another way by then.
    pub fn give_up_after(&mut self, after: Duration) {
        self.give_up_after = Some(after);
    }

    /// Testing: throws away this share of the video datagrams as they arrive, as a lossy
    /// network would (`mock-headset --video-loss`), to exercise error correction and adaptive
    /// bitrate without one.
    pub fn simulate_video_loss(&self, percent: f32) {
        let ppm = (percent.clamp(0.0, 100.0) * 10_000.0) as u32;
        self.video_loss_ppm.store(ppm, std::sync::atomic::Ordering::Relaxed);
    }

    /// Game audio from the PC ([`audio::SPEAKER_CHANNELS`] interleaved, [`audio::SAMPLE_RATE`]),
    /// for the audio output callback to [`JitterBuffer::pop`] from. Plays silence until the
    /// server sends some; only sent when [`StreamConfig::speakers`] is set.
    pub fn speakers(&self) -> Arc<Mutex<JitterBuffer>> {
        self.speakers.clone()
    }

    /// For the audio input callback: sends the microphone to the PC. Only wanted when
    /// [`StreamConfig::microphone`] is set.
    pub fn microphone(&self) -> MicSender {
        MicSender { link: self.link.clone(), packetizer: Packetizer::new(audio::Stream::Microphone) }
    }

    /// Complete, decodable video frames (starting at an IDR), oldest first. Can be taken once.
    pub fn video_frames(&mut self) -> Option<Receiver<video::Frame>> {
        self.video.take()
    }

    /// Sends the headset's own log to the desktop app while it gathers logs
    /// ([`ClientState::log_capture_requested`]).
    pub fn log_sender(&self) -> LogSender {
        LogSender { link: self.link.clone(), seq: 0 }
    }

    /// For the render thread: reports when frames reach the display.
    pub fn frame_reporter(&self) -> FrameReporter {
        FrameReporter { link: self.link.clone() }
    }

    /// Live session state (welcome, video statistics), shared with the receive thread.
    pub fn state(&self) -> Arc<Mutex<ClientState>> {
        self.state.clone()
    }

    pub fn server(&self) -> SocketAddr {
        self.server
    }

    /// Run until `stop` is set (or the server is given up, [`Client::give_up_after`]): connect,
    /// say Hello until welcomed, then stream tracking at `rate_hz`.
    pub fn run(&mut self, source: &mut impl TrackingSource, rate_hz: f64, stop: &AtomicBool) {
        let period = Duration::from_secs_f64(1.0 / rate_hz);
        let mut next = Instant::now();
        let mut last_hello: Option<Instant> = None;
        let mut last_connect: Option<Instant> = None;
        let mut connection = 0;
        let mut seq = 0u32;
        let mut last_status: Option<Instant> = None;
        let mut last_stats: Option<Instant> = None;
        let mut last_play_area: Option<PlayArea> = None;
        let mut silence = Silence::new(next);

        while !stop.load(Ordering::Acquire) {
            let (welcomed, last_heard, connections) = {
                let st = self.state.lock().unwrap();
                (st.welcome.is_some(), st.last_heard, st.connections)
            };
            let silent = silence.tick(Instant::now(), last_heard);
            if self.give_up_after.is_some_and(|after| silent >= after) {
                log::info!("nothing from the server for {} s; giving it up", silent.as_secs());
                break;
            }
            if connection != connections {
                connection = connections;
                last_hello = None;
            }
            if (connection == 0 || silent >= RECONNECT_AFTER)
                && last_connect.is_none_or(|t| t.elapsed() >= RECONNECT_AFTER)
            {
                last_connect = Some(Instant::now());
                let connecting = Connecting::new(&self.keys.lock().unwrap(), &self.pc);
                if let Some(c) = &connecting {
                    let _ = self.link.sock.send(c.datagram());
                }
                *self.link.connecting.lock().unwrap() = connecting;
            }
            if connection > 0 && !welcomed && last_hello.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) {
                self.link.message(&HeadsetMessage::Hello(source.info()));
                last_hello = Some(Instant::now());
            }
            if welcomed {
                let sample = source.sample(monotonic_ns());
                self.link.message(&HeadsetMessage::Tracking { seq, sample });
                seq = seq.wrapping_add(1);
                let status_due = last_status.is_none_or(|t| t.elapsed() >= STATUS_PERIOD);
                // A recentre moves the boundary in tracking space: send that straight away.
                let play_area = source.play_area();
                if let Some(a) = play_area.filter(|_| status_due || play_area != last_play_area) {
                    self.link.message(&HeadsetMessage::PlayArea(a));
                }
                last_play_area = play_area;
                if status_due {
                    last_status = Some(Instant::now());
                    if let Some(b) = source.battery() {
                        self.link.message(&HeadsetMessage::Battery(b));
                    }
                    if let Some(c) = source.controllers() {
                        self.link.message(&HeadsetMessage::Controllers(c));
                    }
                }
                if last_stats.is_none_or(|t| t.elapsed() >= STATS_PERIOD) {
                    last_stats = Some(Instant::now());
                    let st = self.state.lock().unwrap();
                    let stats = HeadsetVideoStats {
                        frames: st.video.frames,
                        lost_frames: st.video.lost_frames,
                        dropped_frames: st.video.dropped_frames,
                        decoder_overflows: st.video_overflow,
                        shards: st.video.shards,
                        shards_lost: st.video.shards_lost,
                        recovered_frames: st.video.recovered_frames,
                    };
                    drop(st);
                    self.link.message(&HeadsetMessage::VideoStats(stats));
                }
            } else {
                last_status = None; // report straight away once welcomed (again)
                last_stats = None;
            }
            while let Ok(p) = self.haptics.try_recv() {
                source.haptics(p);
            }
            source.haptics_tick();

            next += period;
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            } else {
                next = now; // fell behind; do not try to catch up with a burst
            }
        }
        self.link.message(&HeadsetMessage::Disconnect);
    }
}

fn on_video(
    link: &Link,
    reassembler: &mut video::Reassembler,
    datagram: &[u8],
    frames: &SyncSender<video::Frame>,
    state: &Mutex<ClientState>,
) {
    let result = reassembler.push(datagram);
    match result {
        Ok(frame) => match frames.try_send(frame) {
            Ok(()) | Err(TrySendError::Disconnected(_)) => {}
            Err(TrySendError::Full(f)) => {
                // The next frame would reference this one: recover with an IDR.
                state.lock().unwrap().video_overflow += 1;
                reassembler.require_idr();
                link.message(&HeadsetMessage::VideoLoss { frame: f.number });
            }
        },
        Err(video::Event::Loss { frame }) => {
            link.message(&HeadsetMessage::VideoLoss { frame });
        }
        Err(video::Event::Pending) => {}
    }
    // Published on every datagram: drops while waiting for an IDR must be visible too.
    state.lock().unwrap().video = reassembler.stats;
}

/// A socket that reaches `target`, which may be a broadcast or multicast address.
fn socket_for(target: SocketAddr) -> std::io::Result<UdpSocket> {
    if target.is_ipv4() {
        let sock = openlink_protocol::net::bind_udp("0.0.0.0:0")?;
        sock.set_broadcast(true)?;
        Ok(sock)
    } else {
        openlink_protocol::net::bind_udp("[::]:0")
    }
}

/// A paired PC that answered.
#[derive(Debug, Clone)]
pub struct Found {
    pub addr: SocketAddr,
    pub pc: PublicKey,
    pub info: PcInfo,
}

/// Where every server on the LAN listens.
pub fn lan() -> SocketAddr {
    SocketAddr::from(([255, 255, 255, 255], proto::SERVER_PORT))
}

/// Where a server on a USB network link (NCM) listens, which is IPv6 link-local only: the
/// all-nodes multicast address on the interface `scope_id`. The server's USB service relays it
/// (`server/src/usb.rs`) and answers from the PC's own link-local address.
pub fn usb_network(scope_id: u32) -> SocketAddr {
    let all_nodes = std::net::Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1);
    std::net::SocketAddrV6::new(all_nodes, proto::SERVER_PORT, 0, scope_id).into()
}

/// Looks for a paired PC at `target` for up to `timeout`. It is asked to connect, which only that
/// PC can answer; the connection is not used, so for the PC nothing has happened yet.
pub fn discover_at(keys: &Keys, target: SocketAddr, timeout: Duration) -> std::io::Result<Option<Found>> {
    if keys.peers().is_empty() {
        return Ok(None);
    }
    let sock = socket_for(target)?;
    sock.set_read_timeout(Some(Duration::from_millis(50)))?;
    let start = Instant::now();
    let mut buf = [0u8; 2048];
    while start.elapsed() < timeout {
        let mut asked: Vec<_> =
            keys.peers().iter().filter_map(|p| Some((p.key, Connecting::new(keys, &p.key)?))).collect();
        for (_, c) in &asked {
            sock.send_to(c.datagram(), target)?;
        }
        let deadline = (Instant::now() + Duration::from_millis(500)).min(start + timeout);
        while Instant::now() < deadline {
            let (n, addr) = match sock.recv_from(&mut buf) {
                Ok(v) => v,
                Err(e) => {
                    use std::io::ErrorKind::{ConnectionRefused, ConnectionReset, TimedOut, WouldBlock};
                    match e.kind() {
                        ConnectionRefused | ConnectionReset | TimedOut | WouldBlock => continue,
                        _ => return Err(e),
                    }
                }
            };
            let Some(Ok(reply)) = Handshake::parse(&buf[..n]) else { continue };
            for (pc, c) in &mut asked {
                if let Some((_, info)) = c.finish(&reply) {
                    return Ok(Some(Found { addr, pc: *pc, info }));
                }
            }
        }
    }
    Ok(None)
}

/// Finds a PC at `target`: one this headset is paired with, or else, while a PC asks for a new
/// headset, by pairing with it. `show` gets the code to show meanwhile, and `None` once it is over.
/// While a code is shown, paired PCs are still looked for.
pub fn find(
    keys: &Mutex<Keys>,
    pairing: &mut pairing::Pairing,
    name: &str,
    target: SocketAddr,
    timeout: Duration,
    stop: &AtomicBool,
    mut show: impl FnMut(Option<openlink_protocol::secure::Code>),
) -> std::io::Result<Option<Found>> {
    use pairing::Progress;
    let look = |timeout| discover_at(&keys.lock().unwrap(), target, timeout);
    if let Some(found) = look(timeout)? {
        return Ok(Some(found));
    }
    let mut showing = false;
    let result = loop {
        if stop.load(Ordering::Acquire) {
            break Ok(None);
        }
        match pairing.step(keys, name, target, Duration::from_millis(if showing { 1500 } else { 500 })) {
            Ok(Progress::Nobody) => break Ok(None),
            Ok(Progress::Paired) => break look(Duration::from_secs(2)),
            Ok(Progress::Code(code)) => {
                show(Some(code));
                showing = true;
            }
            Err(e) => break Err(e),
        }
        match look(Duration::from_millis(200)) {
            Ok(None) => {}
            found => break found,
        }
    };
    if showing {
        show(None);
    }
    result
}

/// The headset end of a USB cable connection ([`openlink_protocol::usb`]): a loopback UDP
/// address to give [`Client::connect`] as the server, relayed over the `adb reverse` port.
/// Closed when dropped.
pub struct UsbTunnel {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
}

impl Drop for UsbTunnel {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl UsbTunnel {
    /// Opens the tunnel if the PC end answers on `tunnel` (loopback [`openlink_protocol::usb::TUNNEL_PORT`] on a
    /// headset) within `timeout`; `Ok(None)` if it does not (no cable, adb not forwarding, or
    /// the server does not take ADB). The relay then lives as long as this value and reconnects
    /// on its own when the cable or the server comes back, so the client only notices
    /// that the server is silent for a moment, and connects to it again.
    pub fn open(tunnel: SocketAddr, timeout: Duration) -> std::io::Result<Option<Self>> {
        use openlink_protocol::usb;
        let Ok(tcp) = usb::connect(tunnel, timeout) else {
            return Ok(None);
        };
        let udp = openlink_protocol::net::bind_udp((std::net::Ipv4Addr::LOCALHOST, 0))?;
        openlink_protocol::net::set_recv_buffer(&udp, 1 << 20);
        let addr = udp.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        std::thread::Builder::new().name("openlink-usb".into()).spawn(move || {
            let mut tcp = Some(tcp);
            while !stopped.load(Ordering::Acquire) {
                if let Some(tcp) = tcp.take() {
                    log::info!("USB: tunnel up");
                    match usb::pump(tcp, &udp, usb::Local::LastSender, &stopped) {
                        Ok(()) if stopped.load(Ordering::Acquire) => {
                            log::info!("USB: tunnel closed");
                            return;
                        }
                        Ok(()) => log::info!("USB: tunnel closed; reconnecting"),
                        Err(e) => log::info!("USB: tunnel failed ({e}); reconnecting"),
                    }
                }
                std::thread::sleep(Duration::from_millis(500));
                tcp = usb::connect(tunnel, Duration::from_secs(1)).ok();
            }
        })?;
        Ok(Some(Self { addr, stop }))
    }

    /// Where the client sends to reach the server.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

/// Tells the server when video frames actually reach the display, so it can measure the
/// present-to-photon latency SteamVR should predict across.
pub struct FrameReporter {
    link: Arc<Link>,
}

impl FrameReporter {
    /// Asks for SteamVR's vsync to move by `shift_ns` (+ = later).
    pub fn vsync_shift(&self, shift_ns: i64) {
        self.link.message(&HeadsetMessage::VsyncShift { shift_ns });
    }

    /// The display's measured frame period, headset clock.
    pub fn display_period(&self, period_ns: i64) {
        self.link.message(&HeadsetMessage::DisplayPeriod { period_ns });
    }

    /// `present_ns` from the frame's info; the rest on this device's monotonic clock.
    pub fn displayed(&self, present_ns: i64, received_ns: i64, queued_ns: i64, decoded_ns: i64, display_ns: i64) {
        let msg = HeadsetMessage::FrameDisplayed { present_ns, received_ns, queued_ns, decoded_ns, display_ns };
        self.link.message(&msg);
    }
}

/// Sends microphone audio ([`audio::MIC_CHANNELS`] interleaved, [`audio::SAMPLE_RATE`]).
/// See [`Client::log_sender`].
pub struct LogSender {
    link: Arc<Link>,
    seq: u32,
}

impl LogSender {
    /// Sends `text` (whole lines) in as many datagrams as it takes. Returns how many it sent,
    /// so a caller with a backlog can pace itself.
    pub fn send(&mut self, stream: proto::LogStream, text: &str) -> usize {
        let mut sent = 0;
        for chunk in log_chunks(text, proto::MAX_LOG_TEXT) {
            let msg = HeadsetMessage::Log { stream, seq: self.seq, text: chunk.to_owned() };
            self.seq = self.seq.wrapping_add(1);
            self.link.message(&msg);
            sent += 1;
        }
        sent
    }
}

/// Splits `text` into pieces of at most `max` bytes, at line ends where it can and never
/// inside a character.
fn log_chunks(mut text: &str, max: usize) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        let mut end = text.len().min(max);
        if end < text.len() {
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            if let Some(nl) = text[..end].rfind('\n') {
                end = nl + 1;
            }
        }
        let (chunk, rest) = text.split_at(end);
        text = rest;
        Some(chunk)
    })
}

pub struct MicSender {
    link: Arc<Link>,
    packetizer: Packetizer,
}

impl MicSender {
    pub fn send(&mut self, samples: impl IntoIterator<Item = i16>) {
        let link = &self.link;
        self.packetizer.push(samples, |d| link.send(d));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_counts_from_the_last_sign_of_the_server() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut s = Silence::new(start);
        let mut silent = Duration::ZERO;
        for ms in (0..=5_000).step_by(2) {
            silent = s.tick(at(ms), None);
        }
        assert_eq!(silent, Duration::from_secs(5), "never heard at all");
        assert_eq!(s.tick(at(5_002), Some(at(4_902))), Duration::from_millis(100));
        assert_eq!(s.tick(at(5_102), Some(at(4_902))), Duration::from_millis(200));
        // The headset slept for a minute: that says nothing about the server.
        assert_eq!(s.tick(at(65_000), Some(at(4_902))), Duration::ZERO);
        assert_eq!(s.tick(at(65_500), Some(at(4_902))), Duration::from_millis(500));
    }

    struct Still;

    impl TrackingSource for Still {
        fn info(&self) -> HeadsetInfo {
            HeadsetInfo {
                model: "test".into(),
                serial: "test".into(),
                eye_width: 100,
                eye_height: 100,
                refresh_rates: vec![90.0],
                current_refresh_rate: 90.0,
                ipd_m: 0.063,
                fov: [proto::Fov { angle_left: -0.8, angle_right: 0.8, angle_up: 0.8, angle_down: -0.8 }; 2],
                decoders: vec![proto::Codec::H265],
            }
        }
        fn sample(&mut self, time_ns: i64) -> TrackingSample {
            let hmd = proto::Motion {
                pose: proto::Pose::IDENTITY,
                linear_velocity: [0.0; 3],
                angular_velocity: [0.0; 3],
                flags: Default::default(),
            };
            TrackingSample { sample_time_ns: time_ns, hmd, controllers: [None; 2] }
        }
    }

    /// The keys of a headset and a PC that are paired, and the PC's public one.
    fn paired() -> (Arc<Mutex<Keys>>, Keys, PublicKey) {
        use openlink_protocol::secure::{PairAccept, PairStart};
        let (mut headset, mut pc) = (Keys::unsaved(), Keys::unsaved());
        let parse = |d: &[u8]| d.to_vec();
        let mut start = PairStart::new(&headset);
        let hello = parse(start.datagram());
        let mut accept = PairAccept::new(&pc, &Handshake::parse(&hello).unwrap().unwrap(), "PC").unwrap();
        let reply = parse(accept.reply());
        let (seen_pc, finish) = start.finish(&Handshake::parse(&reply).unwrap().unwrap(), "test").unwrap();
        let seen_headset = accept.finish(&Handshake::parse(&finish).unwrap().unwrap()).unwrap();
        headset.add(seen_pc.peer()).unwrap();
        pc.add(seen_headset.peer()).unwrap();
        (Arc::new(Mutex::new(headset)), pc, seen_pc.key)
    }

    /// Answers the next request to connect.
    fn answer(server: &UdpSocket, keys: &Keys) -> (Channel, SocketAddr) {
        let mut buf = [0u8; 2048];
        loop {
            let (n, from) = server.recv_from(&mut buf).unwrap();
            let Some(Ok(h)) = Handshake::parse(&buf[..n]) else { continue };
            let info = PcInfo { name: "PC".into(), hotspot: false };
            let (_, channel, reply) = openlink_protocol::secure::accept(keys, &h, &info).unwrap();
            server.send_to(&reply, from).unwrap();
            return (channel, from);
        }
    }

    /// The server goes away: the client is given up after the time asked for, not before, and
    /// what hangs on it ends too.
    #[test]
    fn a_vanished_server_is_given_up() {
        let server = proto::net::bind_udp("127.0.0.1:0").unwrap();
        let (keys, pc_keys, pc) = paired();
        let mut client = Client::connect(server.local_addr().unwrap(), keys, pc).unwrap();
        client.give_up_after(Duration::from_millis(600));
        let frames = client.video_frames().unwrap();
        let pings = std::thread::spawn(move || {
            let (channel, from) = answer(&server, &pc_keys);
            for _ in 0..5 {
                std::thread::sleep(Duration::from_millis(100));
                channel.seal(&proto::encode(&ServerMessage::ClockPing { t0: 1 }), |d| server.send_to(d, from)).unwrap();
            }
            // In the clear, or by somebody else: no sign of the server.
            let end = Instant::now();
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(50));
                let _ = server.send_to(&proto::encode(&ServerMessage::ClockPing { t0: 1 }), from);
            }
            end
        });
        client.run(&mut Still, 500.0, &AtomicBool::new(false));
        let given_up = Instant::now();
        let silent = given_up - pings.join().unwrap();
        assert!(silent >= Duration::from_millis(550), "given up after {silent:?}");
        assert!(silent < Duration::from_millis(1000), "given up only after {silent:?}");
        drop(client);
        assert!(frames.recv_timeout(Duration::from_secs(5)).is_err_and(|e| e == mpsc::RecvTimeoutError::Disconnected));
    }

    /// A server that was started again does not know the channel: the client makes a new one.
    #[test]
    fn a_restarted_server_is_connected_to_again() {
        let server = proto::net::bind_udp("127.0.0.1:0").unwrap();
        let (keys, pc_keys, pc) = paired();
        let mut client = Client::connect(server.local_addr().unwrap(), keys, pc).unwrap();
        let (state, stop) = (client.state(), Arc::new(AtomicBool::new(false)));
        let stopped = stop.clone();
        let running = std::thread::spawn(move || client.run(&mut Still, 500.0, &stopped));
        let hello = |channel: &Channel| {
            let (mut buf, mut plain) = ([0u8; 2048], [0u8; 2048]);
            loop {
                let (n, _) = server.recv_from(&mut buf).unwrap();
                if let Some(p) = channel.open(&buf[..n], &mut plain) {
                    return matches!(proto::decode(p), Ok(HeadsetMessage::Hello(_)));
                }
            }
        };
        let (first, _) = answer(&server, &pc_keys);
        assert!(hello(&first), "says Hello first");
        let (second, _) = answer(&server, &pc_keys);
        assert!(hello(&second), "and again");
        assert_eq!(state.lock().unwrap().connections, 2);
        stop.store(true, Ordering::Release);
        running.join().unwrap();
    }

    #[test]
    fn log_chunks_split_at_lines_and_characters() {
        let text = "aaaa\nbbbb\ncccc\n";
        assert_eq!(log_chunks(text, 11).collect::<Vec<_>>(), ["aaaa\nbbbb\n", "cccc\n"]);
        // A line longer than a chunk is cut, but never inside a character.
        let long = "éééé";
        let chunks: Vec<_> = log_chunks(long, 3).collect();
        assert_eq!(chunks.concat(), long);
        assert!(chunks.iter().all(|c| c.len() <= 3));
        assert_eq!(log_chunks("", 10).count(), 0);
    }
}
