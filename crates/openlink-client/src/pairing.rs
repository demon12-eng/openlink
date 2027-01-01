//! The headset's end of pairing (`openlink_protocol::secure`): finds a PC whose user asked to pair
//! a headset, shows a code, and stores that PC once it has proven that the code was typed there.

use crate::socket_for;
use openlink_protocol::secure::{Code, Handshake, Keys, PairMessage, PairStart, Proving, Stranger};
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How often everything is repeated until it is answered.
const REPEAT: Duration = Duration::from_millis(400);
/// A PC that stopped answering has ended pairing.
const PC_GONE: Duration = Duration::from_secs(5);
/// One code is shown for at most this long.
const CODE_FOR: Duration = Duration::from_secs(300);
/// Wrong answers taken before pairing is over until the app is started again. Whoever answers gets
/// to guess a code each time, and the user does not notice.
const MOST_FAILURES: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// No PC wants to pair (any more).
    Nobody,
    /// A PC waits for its user to type this.
    Code(Code),
    /// Paired: the PC is in the [`Keys`].
    Paired,
}

#[derive(Default)]
pub struct Pairing {
    guest: Option<Guest>,
    failures: u32,
    not_before: Option<Instant>,
}

/// Pairing with a PC that answered.
struct Guest {
    sock: UdpSocket,
    pc: SocketAddr,
    stranger: Stranger,
    /// Completes the handshake there.
    finish: Vec<u8>,
    code: Code,
    proving: Option<Proving>,
    /// What is repeated at the moment.
    message: PairMessage,
    sent: Option<Instant>,
    heard: Instant,
    since: Instant,
}

impl Pairing {
    /// Goes on with pairing for about `timeout`; `target` is where to look for a PC while there is
    /// none yet. `name` is what the PC calls this headset.
    pub fn step(&mut self, keys: &Mutex<Keys>, name: &str, target: SocketAddr, timeout: Duration) -> io::Result<Progress> {
        let end = Instant::now() + timeout;
        if self.guest.is_none() {
            if self.failures >= MOST_FAILURES || self.not_before.is_some_and(|t| Instant::now() < t) {
                // The time still passes: this is called over and over.
                std::thread::sleep(timeout);
                return Ok(Progress::Nobody);
            }
            self.guest = look(&keys.lock().unwrap(), name, target, end)?;
        }
        let Some(guest) = &mut self.guest else { return Ok(Progress::Nobody) };
        let progress = guest.go_on(keys, end);
        if !matches!(progress, Ok(Some(Progress::Code(_)))) {
            self.guest = None;
        }
        match progress? {
            Some(p) => Ok(p),
            None => {
                self.failures += 1;
                let wait = Duration::from_secs(1 << self.failures.min(6).saturating_sub(1));
                log::warn!("pairing: the PC did not know the code; next try in {} s", wait.as_secs());
                self.not_before = Some(Instant::now() + wait);
                Ok(Progress::Nobody)
            }
        }
    }
}

fn look(keys: &Keys, name: &str, target: SocketAddr, end: Instant) -> io::Result<Option<Guest>> {
    let sock = socket_for(target)?;
    sock.set_read_timeout(Some(Duration::from_millis(50)))?;
    let mut start = PairStart::new(keys);
    let mut sent: Option<Instant> = None;
    let mut buf = [0; 2048];
    while Instant::now() < end {
        if sent.is_none_or(|t| t.elapsed() >= REPEAT) {
            sock.send_to(start.datagram(), target)?;
            sent = Some(Instant::now());
        }
        let Some((n, pc)) = receive(&sock, &mut buf)? else { continue };
        let Some(Ok(reply)) = Handshake::parse(&buf[..n]) else { continue };
        if let Some((stranger, finish)) = start.finish(&reply, name) {
            log::info!("pairing: {} at {pc} wants to pair", stranger.name);
            let code = Code::random();
            let (proving, share) = stranger.prove(code);
            let now = Instant::now();
            return Ok(Some(Guest {
                sock,
                pc,
                stranger,
                finish,
                code,
                proving: Some(proving),
                message: PairMessage::Share(share),
                sent: None,
                heard: now,
                since: now,
            }));
        }
    }
    Ok(None)
}

/// `None` if nothing came. A refusal (nobody listens there) is no more than that.
fn receive(sock: &UdpSocket, buf: &mut [u8]) -> io::Result<Option<(usize, SocketAddr)>> {
    use io::ErrorKind::{ConnectionRefused, ConnectionReset, TimedOut, WouldBlock};
    match sock.recv_from(buf) {
        Ok(v) => Ok(Some(v)),
        Err(e) if matches!(e.kind(), ConnectionRefused | ConnectionReset | TimedOut | WouldBlock) => Ok(None),
        Err(e) => Err(e),
    }
}

impl Guest {
    fn send(&self, message: &PairMessage) -> io::Result<()> {
        let plain = postcard::to_allocvec(message).expect("postcard serialisation into Vec");
        self.stranger.channel.seal(&plain, |d| self.sock.send_to(d, self.pc)).map(|_| ())
    }

    /// `None`: the PC did not know the code.
    fn go_on(&mut self, keys: &Mutex<Keys>, end: Instant) -> io::Result<Option<Progress>> {
        let (mut buf, mut plain) = ([0; 2048], [0; 2048]);
        loop {
            if self.heard.elapsed() >= PC_GONE || self.since.elapsed() >= CODE_FOR {
                // It has proven itself and is stored; only its last answer is missing.
                let stored = matches!(self.message, PairMessage::Confirm(_));
                return Ok(Some(if stored { Progress::Paired } else { Progress::Nobody }));
            }
            if self.sent.is_none_or(|t| t.elapsed() >= REPEAT) {
                self.sent = Some(Instant::now());
                if self.proving.is_some() {
                    self.sock.send_to(&self.finish, self.pc)?;
                }
                self.send(&self.message)?;
            }
            if Instant::now() >= end {
                return Ok(Some(Progress::Code(self.code)));
            }
            let Some((n, from)) = receive(&self.sock, &mut buf)? else { continue };
            if from != self.pc {
                continue;
            }
            let Some(message) = self.stranger.channel.open(&buf[..n], &mut plain) else { continue };
            self.heard = Instant::now();
            match postcard::from_bytes(message) {
                Ok(PairMessage::Answer { share, proof }) => {
                    let Some(proving) = self.proving.take() else { continue };
                    let Some(confirm) = proving.check(&share, &proof) else {
                        self.send(&PairMessage::Refused)?;
                        return Ok(None);
                    };
                    keys.lock().unwrap().add(self.stranger.peer())?;
                    log::info!("pairing: paired with {}", self.stranger.name);
                    self.message = PairMessage::Confirm(confirm);
                    self.sent = None;
                }
                Ok(PairMessage::Done) if matches!(self.message, PairMessage::Confirm(_)) => return Ok(Some(Progress::Paired)),
                _ => {}
            }
        }
    }
}
