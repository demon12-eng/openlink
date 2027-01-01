//! Pairing and the encrypted channel between the headset and the PC.
//!
//! Everything the two say to each other goes through here, so that no other device on the
//! network can pose as the headset or the PC, watch the picture, listen to the microphone or
//! send controller input. (The driver's link stays on the PC's loopback and is not covered.)
//!
//! * **Keys**: each side has a key pair of its own and a list of the ones it is paired with
//!   ([`Keys`]).
//! * **Connecting** (every time): a Noise `IK` handshake, one round trip. The headset encrypts its
//!   first message to the PC's stored key, so only that PC can answer, and the PC only answers
//!   headsets in its list. It is also how the headset finds the PC: a broadcast that anyone may
//!   hear, but only the right PC can answer.
//! * **Pairing** (once): a Noise `XX` handshake gives a channel to *somebody*. The headset shows a
//!   random [`Code`], the user types it on the PC, and SPAKE2 proves to each side that the other
//!   knows it, without giving an impostor anything to try codes against: it gets one guess per
//!   code. The proof covers the handshake's hash, so somebody in between, with one handshake to
//!   each side, fails too.
//! * **Datagrams** after a handshake: `[MAGIC][session: 4][counter: u64 LE][AES-256-GCM of the
//!   datagram as it was before]`. Counters may arrive out of order, but each only once.
//!
//! Handshake datagrams are `[MAGIC][PROTOCOL_VERSION: u16 LE][kind][token: u32 LE][Noise message]`;
//! an answer repeats the token of the message it answers.

use crate::PROTOCOL_VERSION;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use snow::{Builder, HandshakeState, StatelessTransportState};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use zeroize::Zeroizing;

pub type PublicKey = [u8; 32];

const HANDSHAKE_MAGIC: [u8; 4] = *b"OLHS";
const HANDSHAKE_HEADER: usize = 11;
const SEALED_MAGIC: [u8; 4] = *b"OLSE";
const SEALED_HEADER: usize = 16;
const TAG: usize = 16;
/// What sealing adds to a datagram. The largest, [`crate::MAX_DATAGRAM`], stays within a 1500
/// byte network packet with it, over IPv6 too.
pub const OVERHEAD: usize = SEALED_HEADER + TAG;

const CONNECT: &str = "Noise_IK_25519_AESGCM_SHA256";
const PAIR: &str = "Noise_XX_25519_AESGCM_SHA256";
/// Longest name of a device, in bytes.
const MAX_NAME: usize = 48;

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    // Without the system's random numbers there is no security to be had.
    getrandom::fill(&mut bytes).expect("random numbers from the operating system");
    bytes
}

/// A name as another device gave it, fit to show and store: one line, not too long.
fn clean_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > MAX_NAME {
            break;
        }
        out.push(c);
    }
    let out = out.trim();
    if out.is_empty() { "unnamed".into() } else { out.into() }
}

// ------------------------------------------------------------------------------------------------
// Keys
// ------------------------------------------------------------------------------------------------

/// A device this one is paired with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub key: PublicKey,
    pub name: String,
}

/// This device's own secret key and the devices it is paired with, kept in a file.
pub struct Keys {
    path: Option<PathBuf>,
    secret: Zeroizing<[u8; 32]>,
    peers: Vec<Peer>,
}

const KEYS_HEADER: &str = "OpenLink pairing keys. Keep this file to yourself.";

impl Keys {
    /// Reads `path`, or makes a new key and that file if there is none. A file that cannot be
    /// understood is moved aside rather than overwritten.
    pub fn load(path: &Path) -> io::Result<Self> {
        match std::fs::read_to_string(path).map(Zeroizing::new) {
            Ok(text) => {
                if let Some((secret, peers)) = Self::parse(&text) {
                    return Ok(Self { path: Some(path.into()), secret, peers });
                }
                let aside = path.with_extension("damaged");
                log::error!("{} is damaged; moved to {}. Devices have to be paired again", path.display(), aside.display());
                std::fs::rename(path, aside)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let keys = Self { path: Some(path.into()), ..Self::unsaved() };
        keys.save()?;
        Ok(keys)
    }

    /// A new key that is kept nowhere: for tests, or where there is no place for a file.
    pub fn unsaved() -> Self {
        // Any 32 random bytes are an X25519 secret key.
        Self { path: None, secret: Zeroizing::new(random()), peers: Vec::new() }
    }

    fn parse(text: &str) -> Option<(Zeroizing<[u8; 32]>, Vec<Peer>)> {
        let mut lines = text.lines();
        if lines.next()? != KEYS_HEADER {
            return None;
        }
        let secret = Zeroizing::new(from_hex(lines.next()?.strip_prefix("secret ")?)?);
        let mut peers = Vec::new();
        for line in lines.filter(|l| !l.is_empty()) {
            let (key, name) = line.strip_prefix("paired ")?.split_once(' ')?;
            peers.push(Peer { key: from_hex(key)?, name: clean_name(name) });
        }
        Some((secret, peers))
    }

    fn save(&self) -> io::Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut text = Zeroizing::new(format!("{KEYS_HEADER}\nsecret {}\n", *to_hex(&self.secret)));
        for p in &self.peers {
            let _ = writeln!(text, "paired {} {}", *to_hex(&p.key), p.name);
        }
        // Written beside it and moved into place, so that a crash cannot lose the key.
        let new = path.with_extension("new");
        write_private(&new, text.as_bytes())?;
        std::fs::rename(&new, path)
    }

    pub fn peers(&self) -> &[Peer] {
        &self.peers
    }

    pub fn knows(&self, key: &PublicKey) -> bool {
        self.peers.iter().any(|p| p.key == *key)
    }

    /// Pairs with `peer` from now on. On an error it is not paired.
    pub fn add(&mut self, peer: Peer) -> io::Result<()> {
        let before = self.peers.clone();
        self.peers.retain(|p| p.key != peer.key);
        self.peers.push(Peer { name: clean_name(&peer.name), ..peer });
        self.save().inspect_err(|_| self.peers = before)
    }

    /// Forgets the device with `key`. It is refused from now on even if that cannot be saved.
    pub fn remove(&mut self, key: &PublicKey) -> io::Result<()> {
        self.peers.retain(|p| p.key != *key);
        self.save()
    }
}

/// Creates or replaces `path`, readable by this user only. (On Windows and Android the folder it
/// is in already is.)
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn to_hex(bytes: &[u8; 32]) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(64));
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn from_hex(s: &str) -> Option<[u8; 32]> {
    let mut out = [0; 32];
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

// ------------------------------------------------------------------------------------------------
// The channel
// ------------------------------------------------------------------------------------------------

/// Which counters arrived already. Wide enough for a whole frame's datagrams to overtake a packet
/// another thread was sending meanwhile.
struct Window {
    /// The counter after the newest one seen.
    next: u64,
    seen: [u64; Window::WORDS],
}

impl Window {
    const WORDS: usize = 64;
    const BITS: u64 = 64 * Self::WORDS as u64;

    fn slot(counter: u64) -> (usize, u64) {
        ((counter / 64) as usize % Self::WORDS, 1 << (counter % 64))
    }

    fn is_new(&self, counter: u64) -> bool {
        let (word, bit) = Self::slot(counter);
        counter >= self.next || (self.next - counter <= Self::BITS && self.seen[word] & bit == 0)
    }

    fn note(&mut self, counter: u64) {
        if counter >= self.next {
            if counter - self.next >= Self::BITS {
                self.seen = [0; Self::WORDS];
            } else {
                for c in self.next..=counter {
                    let (word, bit) = Self::slot(c);
                    self.seen[word] &= !bit;
                }
            }
            self.next = counter + 1;
        }
        let (word, bit) = Self::slot(counter);
        self.seen[word] |= bit;
    }
}

/// An encrypted channel to the other side, for any number of threads.
pub struct Channel {
    noise: StatelessTransportState,
    session: [u8; 4],
    counter: AtomicU64,
    window: Mutex<Window>,
}

impl Channel {
    fn new(noise: HandshakeState) -> Option<Self> {
        let session = noise.get_handshake_hash()[..4].try_into().ok()?;
        Some(Self {
            noise: noise.into_stateless_transport_mode().ok()?,
            session,
            counter: AtomicU64::new(0),
            window: Mutex::new(Window { next: 0, seen: [0; Window::WORDS] }),
        })
    }

    /// Hands `send` the datagram that carries `plain`.
    pub fn seal<R>(&self, plain: &[u8], send: impl FnOnce(&[u8]) -> R) -> R {
        thread_local!(static BUFFER: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) });
        BUFFER.with_borrow_mut(|out| {
            let counter = self.counter.fetch_add(1, Ordering::Relaxed);
            out.clear();
            out.extend_from_slice(&SEALED_MAGIC);
            out.extend_from_slice(&self.session);
            out.extend_from_slice(&counter.to_le_bytes());
            out.resize(plain.len() + OVERHEAD, 0);
            self.noise.write_message(counter, plain, &mut out[SEALED_HEADER..]).expect("a datagram within Noise's 64 KiB");
            send(out)
        })
    }

    /// What `datagram` carries, put into `out` (at least as long as it): `None` if it is not from
    /// the other side of this channel, was changed on the way, or arrived before.
    pub fn open<'a>(&self, datagram: &[u8], out: &'a mut [u8]) -> Option<&'a [u8]> {
        if !is_sealed(datagram) || datagram[4..8] != self.session {
            return None;
        }
        let counter = u64::from_le_bytes(datagram[8..16].try_into().unwrap());
        if counter == u64::MAX || !self.window.lock().unwrap().is_new(counter) {
            return None;
        }
        let n = self.noise.read_message(counter, &datagram[SEALED_HEADER..], out).ok()?;
        // Only a genuine datagram moves the window. Looked at again: another thread may have
        // opened a copy of it meanwhile.
        let mut window = self.window.lock().unwrap();
        if !window.is_new(counter) {
            return None;
        }
        window.note(counter);
        Some(&out[..n])
    }
}

/// Whether `datagram` came through a [`Channel`].
pub fn is_sealed(datagram: &[u8]) -> bool {
    datagram.len() >= OVERHEAD && datagram[..4] == SEALED_MAGIC
}

// ------------------------------------------------------------------------------------------------
// Handshakes
// ------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Connect = 1,
    ConnectReply = 2,
    Pair = 3,
    PairReply = 4,
    PairFinish = 5,
}

pub struct Handshake<'a> {
    pub kind: Kind,
    pub token: u32,
    noise: &'a [u8],
}

pub fn is_handshake(datagram: &[u8]) -> bool {
    datagram.len() >= HANDSHAKE_HEADER && datagram[..4] == HANDSHAKE_MAGIC
}

impl<'a> Handshake<'a> {
    /// `Err`: the version of the other side, which is not ours. `None`: no handshake at all.
    pub fn parse(datagram: &'a [u8]) -> Option<Result<Self, u16>> {
        if !is_handshake(datagram) {
            return None;
        }
        let version = u16::from_le_bytes([datagram[4], datagram[5]]);
        if version != PROTOCOL_VERSION {
            return Some(Err(version));
        }
        let kind = match datagram[6] {
            1 => Kind::Connect,
            2 => Kind::ConnectReply,
            3 => Kind::Pair,
            4 => Kind::PairReply,
            5 => Kind::PairFinish,
            _ => return None,
        };
        let token = u32::from_le_bytes(datagram[7..11].try_into().unwrap());
        Some(Ok(Self { kind, token, noise: &datagram[HANDSHAKE_HEADER..] }))
    }
}

fn builder<'a>(pattern: &str, secret: &'a [u8; 32], prologue: &'a [u8]) -> Builder<'a> {
    let b = Builder::new(pattern.parse().expect("a valid Noise pattern"));
    b.local_private_key(secret).and_then(|b| b.prologue(prologue)).expect("each set once")
}

/// Both sides must agree on it, so a handshake cannot be passed off as another version's.
fn prologue() -> [u8; 10] {
    let v = PROTOCOL_VERSION.to_le_bytes();
    [b'O', b'p', b'e', b'n', b'L', b'i', b'n', b'k', v[0], v[1]]
}

/// The next message of `noise`, with `payload`, as a datagram.
fn write(noise: &mut HandshakeState, kind: Kind, token: u32, payload: &impl Serialize) -> Vec<u8> {
    let payload = postcard::to_allocvec(payload).expect("postcard serialisation into Vec");
    let mut out = vec![0; HANDSHAKE_HEADER + payload.len() + 256];
    out[..4].copy_from_slice(&HANDSHAKE_MAGIC);
    out[4..6].copy_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    out[6] = kind as u8;
    out[7..11].copy_from_slice(&token.to_le_bytes());
    let n = noise.write_message(&payload, &mut out[HANDSHAKE_HEADER..]).expect("room for any handshake message");
    out.truncate(HANDSHAKE_HEADER + n);
    out
}

/// Reads the other side's message. A forged one leaves `noise` as it was.
fn read<T: for<'de> Deserialize<'de>>(noise: &mut HandshakeState, message: &[u8]) -> Option<T> {
    let mut payload = [0; 2048];
    let n = noise.read_message(message, &mut payload).ok()?;
    postcard::from_bytes(&payload[..n]).ok()
}

/// What the PC tells a headset as it connects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcInfo {
    pub name: String,
    /// Connections come over the PC's own hotspot.
    pub hotspot: bool,
}

/// The headset connecting to a PC it is paired with.
pub struct Connecting {
    noise: Option<HandshakeState>,
    token: u32,
    datagram: Vec<u8>,
}

impl Connecting {
    pub fn new(keys: &Keys, pc: &PublicKey) -> Option<Self> {
        let prologue = prologue();
        let b = builder(CONNECT, &keys.secret, &prologue).remote_public_key(pc).ok()?;
        // Fails only for a stored key that is not a proper one.
        let mut noise = b.build_initiator().ok()?;
        let token = u32::from_le_bytes(random());
        let datagram = write(&mut noise, Kind::Connect, token, &());
        Some(Self { noise: Some(noise), token, datagram })
    }

    /// To send, as often as it takes.
    pub fn datagram(&self) -> &[u8] {
        &self.datagram
    }

    /// `None` unless `reply` is that PC's answer.
    pub fn finish(&mut self, reply: &Handshake) -> Option<(Channel, PcInfo)> {
        if reply.kind != Kind::ConnectReply || reply.token != self.token {
            return None;
        }
        let info: PcInfo = read(self.noise.as_mut()?, reply.noise)?;
        Some((Channel::new(self.noise.take()?)?, info))
    }
}

/// The PC answering a [`Kind::Connect`]: the headset's key, the channel to it and the answer to
/// send. `None` if it is not paired. The message may be an old one sent again by somebody else, so
/// the headset is only there once something arrives through the channel.
pub fn accept(keys: &Keys, connect: &Handshake, info: &PcInfo) -> Option<(PublicKey, Channel, Vec<u8>)> {
    if connect.kind != Kind::Connect {
        return None;
    }
    let mut noise = builder(CONNECT, &keys.secret, &prologue()).build_responder().ok()?;
    read::<()>(&mut noise, connect.noise)?;
    let headset: PublicKey = noise.get_remote_static()?.try_into().ok()?;
    if !keys.knows(&headset) {
        return None;
    }
    let reply = write(&mut noise, Kind::ConnectReply, connect.token, info);
    Some((headset, Channel::new(noise)?, reply))
}

// ------------------------------------------------------------------------------------------------
// Pairing
// ------------------------------------------------------------------------------------------------

/// What the headset shows and the user types on the PC.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Code(u32);

impl Code {
    pub const DIGITS: usize = 6;
    const COUNT: u32 = 1_000_000;

    pub fn random() -> Self {
        loop {
            // Every code equally likely: the few numbers past the last full million are left out.
            let n = u32::from_le_bytes(random());
            if n < u32::MAX - u32::MAX % Self::COUNT {
                return Self(n % Self::COUNT);
            }
        }
    }

    /// Reads a code as typed, spaces and dashes allowed.
    pub fn parse(typed: &str) -> Option<Self> {
        let digits: String = typed.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
        if digits.len() != Self::DIGITS || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok().map(Self)
    }
}

/// In two groups, which are easier to remember on the way to the keyboard.
impl std::fmt::Display for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{:03} {:03}", self.0 / 1000, self.0 % 1000)
    }
}

/// Not the code: it does not belong in logs.
impl std::fmt::Debug for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Code(..)")
    }
}

/// Goes through the channel that a pairing handshake made, which leads to somebody unknown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PairMessage {
    /// Headset, repeated until answered: its half of SPAKE2.
    Share(Vec<u8>),
    /// PC: the user has not typed the code yet.
    Wait,
    /// PC: its half, and the proof that it was given the code.
    Answer { share: Vec<u8>, proof: Vec<u8> },
    /// Headset, repeated until answered: the proof that it knows the code too. It has stored the PC.
    Confirm(Vec<u8>),
    /// PC: it has stored the headset.
    Done,
    /// Headset: that was not its code.
    Refused,
}

/// A channel to a device that is not known yet.
pub struct Stranger {
    pub key: PublicKey,
    pub name: String,
    pub channel: Channel,
    /// Differs for every handshake, and on each side of somebody in between.
    hash: Vec<u8>,
}

impl Stranger {
    fn new(noise: HandshakeState, name: &str) -> Option<Self> {
        Some(Self {
            key: noise.get_remote_static()?.try_into().ok()?,
            name: clean_name(name),
            hash: noise.get_handshake_hash().to_vec(),
            channel: Channel::new(noise)?,
        })
    }

    pub fn peer(&self) -> Peer {
        Peer { key: self.key, name: self.name.clone() }
    }

    fn identities(&self) -> [Identity; 2] {
        [&b"OpenLink headset"[..], b"OpenLink PC"].map(|who| Identity::new(&[who, &self.hash].concat()))
    }

    /// Headset: starts proving that it knows `code`. Also returns what to put in
    /// [`PairMessage::Share`].
    pub fn prove(&self, code: Code) -> (Proving, Vec<u8>) {
        let [headset, pc] = self.identities();
        let (spake, share) = Spake2::<Ed25519Group>::start_a(&password(code), &headset, &pc);
        (Proving(spake), share)
    }

    /// PC: answers the headset's `share` with the code that was typed. This is the one try the
    /// headset gets, whoever it is.
    pub fn answer(&self, code: Code, share: &[u8]) -> Option<(Answered, PairMessage)> {
        let [headset, pc] = self.identities();
        let (spake, ours) = Spake2::<Ed25519Group>::start_b(&password(code), &headset, &pc);
        let key = Zeroizing::new(spake.finish(share).ok()?);
        let proof = proof(&key, PC_PROOF).finalize().into_bytes().to_vec();
        Some((Answered(key), PairMessage::Answer { share: ours, proof }))
    }
}

fn password(code: Code) -> Password {
    Password::new(format!("{:06}", code.0))
}

const HEADSET_PROOF: &[u8] = b"OpenLink: the headset knows the code";
const PC_PROOF: &[u8] = b"OpenLink: the PC knows the code";

fn proof(key: &[u8], who: &[u8]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes keys of any length");
    mac.update(who);
    mac
}

/// Headset: waiting for the PC's proof.
pub struct Proving(Spake2<Ed25519Group>);

impl Proving {
    /// The proof for [`PairMessage::Confirm`], if the PC's was right.
    pub fn check(self, share: &[u8], pcs: &[u8]) -> Option<Vec<u8>> {
        let key = Zeroizing::new(self.0.finish(share).ok()?);
        proof(&key, PC_PROOF).verify_slice(pcs).ok()?;
        Some(proof(&key, HEADSET_PROOF).finalize().into_bytes().to_vec())
    }
}

/// PC: waiting for the headset's proof.
pub struct Answered(Zeroizing<Vec<u8>>);

impl Answered {
    pub fn check(&self, headsets: &[u8]) -> bool {
        proof(&self.0, HEADSET_PROOF).verify_slice(headsets).is_ok()
    }
}

/// The headset looking for a PC to pair with.
pub struct PairStart {
    noise: Option<HandshakeState>,
    token: u32,
    datagram: Vec<u8>,
}

impl PairStart {
    pub fn new(keys: &Keys) -> Self {
        let mut noise = builder(PAIR, &keys.secret, &prologue()).build_initiator().expect("a complete XX initiator");
        let token = u32::from_le_bytes(random());
        let datagram = write(&mut noise, Kind::Pair, token, &());
        Self { noise: Some(noise), token, datagram }
    }

    pub fn datagram(&self) -> &[u8] {
        &self.datagram
    }

    /// Takes a PC's answer: that PC, and the datagram that completes the handshake there.
    pub fn finish(&mut self, reply: &Handshake, my_name: &str) -> Option<(Stranger, Vec<u8>)> {
        if reply.kind != Kind::PairReply || reply.token != self.token {
            return None;
        }
        let name: String = read(self.noise.as_mut()?, reply.noise)?;
        let mut noise = self.noise.take()?;
        let datagram = write(&mut noise, Kind::PairFinish, self.token, &my_name);
        Some((Stranger::new(noise, &name)?, datagram))
    }
}

/// The PC with a headset that wants to pair.
pub struct PairAccept {
    noise: Option<HandshakeState>,
    token: u32,
    reply: Vec<u8>,
}

impl PairAccept {
    pub fn new(keys: &Keys, pair: &Handshake, my_name: &str) -> Option<Self> {
        if pair.kind != Kind::Pair {
            return None;
        }
        let mut noise = builder(PAIR, &keys.secret, &prologue()).build_responder().ok()?;
        read::<()>(&mut noise, pair.noise)?;
        let reply = write(&mut noise, Kind::PairReply, pair.token, &my_name);
        Some(Self { noise: Some(noise), token: pair.token, reply })
    }

    pub fn token(&self) -> u32 {
        self.token
    }

    pub fn reply(&self) -> &[u8] {
        &self.reply
    }

    pub fn finish(&mut self, finish: &Handshake) -> Option<Stranger> {
        if finish.kind != Kind::PairFinish || finish.token != self.token {
            return None;
        }
        let name: String = read(self.noise.as_mut()?, finish.noise)?;
        Stranger::new(self.noise.take()?, &name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(datagram: &[u8]) -> Handshake<'_> {
        Handshake::parse(datagram).unwrap().unwrap()
    }

    fn public(keys: &Keys) -> PublicKey {
        // What the other side sees of it.
        let pc = Keys::unsaved();
        strangers(keys, &pc).1.key
    }

    /// A pairing handshake: the PC as the headset sees it, and the headset as the PC does.
    fn strangers(headset: &Keys, pc: &Keys) -> (Stranger, Stranger) {
        let mut start = PairStart::new(headset);
        let mut accept = PairAccept::new(pc, &parse(start.datagram()), "my PC").unwrap();
        let (seen_pc, finish) = start.finish(&parse(accept.reply()), "Quest 3").unwrap();
        (seen_pc, accept.finish(&parse(&finish)).unwrap())
    }

    fn paired() -> (Keys, Keys, PublicKey) {
        let (headset, mut pc) = (Keys::unsaved(), Keys::unsaved());
        pc.add(Peer { key: public(&headset), name: "Quest 3".into() }).unwrap();
        let key = public(&pc);
        (headset, pc, key)
    }

    fn info() -> PcInfo {
        PcInfo { name: "my PC".into(), hotspot: false }
    }

    fn channels() -> (Channel, Channel) {
        let (headset, pc, key) = paired();
        let mut connecting = Connecting::new(&headset, &key).unwrap();
        let (_, at_pc, reply) = accept(&pc, &parse(connecting.datagram()), &info()).unwrap();
        (connecting.finish(&parse(&reply)).unwrap().0, at_pc)
    }

    fn sealed(c: &Channel, plain: &[u8]) -> Vec<u8> {
        c.seal(plain, <[u8]>::to_vec)
    }

    #[test]
    fn a_paired_headset_connects_and_both_ways_carry_data() {
        let (a, b) = channels();
        let mut buf = [0; 2048];
        assert_eq!(b.open(&sealed(&a, b"tracking"), &mut buf), Some(&b"tracking"[..]));
        assert_eq!(a.open(&sealed(&b, b"video"), &mut buf), Some(&b"video"[..]));
        // What one side sent does not come back to it as the other's.
        assert_eq!(a.open(&sealed(&a, b"tracking"), &mut buf), None);
        let largest = sealed(&a, &[7; crate::MAX_DATAGRAM]);
        assert_eq!(largest.len(), crate::MAX_DATAGRAM + OVERHEAD);
        assert!(largest.len() + 48 <= 1500, "fits a network packet with IPv6 and UDP headers");
        assert!(!largest.windows(8).any(|w| w == [7; 8]), "not in the clear");
    }

    #[test]
    fn changed_and_repeated_datagrams_are_refused() {
        let (a, b) = channels();
        let mut buf = [0; 2048];
        let good = sealed(&a, b"trigger pulled");
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] ^= 1;
            assert_eq!(b.open(&bad, &mut buf), None, "byte {i}");
        }
        for n in 0..good.len() {
            assert_eq!(b.open(&good[..n], &mut buf), None, "cut to {n}");
        }
        assert!(b.open(&good, &mut buf).is_some(), "the forgeries did not use up its counter");
        assert_eq!(b.open(&good, &mut buf), None, "a second time");
        // Another connection of the same two devices has other keys.
        let (_, other) = channels();
        assert_eq!(other.open(&sealed(&a, b"x"), &mut buf), None);
    }

    #[test]
    fn datagrams_may_overtake_each_other_but_only_so_far() {
        let (a, b) = channels();
        let mut buf = [0; 2048];
        let all: Vec<_> = (0..Window::BITS + 50).map(|i| sealed(&a, &i.to_le_bytes())).collect();
        assert!(b.open(&all[600], &mut buf).is_some());
        assert!((0..600).rev().all(|i| b.open(&all[i], &mut buf).is_some()));
        assert!((0..=600).all(|i| b.open(&all[i], &mut buf).is_none()), "each only once");
        assert!(b.open(all.last().unwrap(), &mut buf).is_some());
        assert!(b.open(&all[601], &mut buf).is_some(), "late, never seen");
        assert!(b.open(&all[49], &mut buf).is_none(), "too old to tell");
        assert!((602..all.len() - 1).all(|i| b.open(&all[i], &mut buf).is_some()));
        assert!((0..all.len()).all(|i| b.open(&all[i], &mut buf).is_none()));
    }

    #[test]
    fn only_paired_headsets_are_answered() {
        let (headset, mut pc, key) = paired();
        let stranger = Keys::unsaved();
        let hello = Connecting::new(&stranger, &key).unwrap();
        assert!(accept(&pc, &parse(hello.datagram()), &info()).is_none());
        let hello = Connecting::new(&headset, &key).unwrap();
        assert!(accept(&pc, &parse(hello.datagram()), &info()).is_some());
        pc.remove(&public(&headset)).unwrap();
        assert!(accept(&pc, &parse(hello.datagram()), &info()).is_none(), "removed");
    }

    #[test]
    fn a_forged_answer_neither_works_nor_stops_the_real_one() {
        let (headset, pc, key) = paired();
        let mut connecting = Connecting::new(&headset, &key).unwrap();
        let (_, _, reply) = accept(&pc, &parse(connecting.datagram()), &info()).unwrap();
        let mut forged = reply.clone();
        *forged.last_mut().unwrap() ^= 1;
        assert!(connecting.finish(&parse(&forged)).is_none());
        // Another PC, which took the headset in as well, cannot even read the message.
        let mut other = Keys::unsaved();
        other.add(Peer { key: public(&headset), name: "Quest 3".into() }).unwrap();
        assert!(accept(&other, &parse(connecting.datagram()), &info()).is_none());
        assert_eq!(connecting.finish(&parse(&reply)).unwrap().1, info());
    }

    #[test]
    fn a_handshake_played_back_gives_no_channel_to_who_plays_it() {
        let (headset, pc, key) = paired();
        let mut connecting = Connecting::new(&headset, &key).unwrap();
        let recorded = connecting.datagram().to_vec();
        let (_, _, reply) = accept(&pc, &parse(&recorded), &info()).unwrap();
        let (real, _) = connecting.finish(&parse(&reply)).unwrap();
        let old = sealed(&real, b"hello");
        let (_, again, _) = accept(&pc, &parse(&recorded), &info()).unwrap();
        assert!(again.open(&old, &mut [0; 2048]).is_none());
    }

    #[test]
    fn another_version_is_told_apart() {
        let (headset, _, key) = paired();
        let mut d = Connecting::new(&headset, &key).unwrap().datagram().to_vec();
        d[4..6].copy_from_slice(&(PROTOCOL_VERSION + 1).to_le_bytes());
        assert_eq!(Handshake::parse(&d).unwrap().err(), Some(PROTOCOL_VERSION + 1));
        assert!(Handshake::parse(b"OLNK....................").is_none());
    }

    /// Runs the proof over two handshakes' ends; whether the headset and then the PC accept.
    fn exchange(seen_pc: &Stranger, seen_headset: &Stranger, shown: Code, typed: Code) -> (bool, bool) {
        let (proving, share) = seen_pc.prove(shown);
        let (answered, message) = seen_headset.answer(typed, &share).unwrap();
        let PairMessage::Answer { share, proof } = message else { panic!() };
        match proving.check(&share, &proof) {
            Some(confirm) => (true, answered.check(&confirm)),
            None => (false, answered.check(&[0; 32])),
        }
    }

    #[test]
    fn the_right_code_pairs_and_a_wrong_one_does_not() {
        let (headset, pc) = (Keys::unsaved(), Keys::unsaved());
        let (seen_pc, seen_headset) = strangers(&headset, &pc);
        assert_eq!((seen_pc.name.as_str(), seen_headset.name.as_str()), ("my PC", "Quest 3"));
        let code = Code::parse("012 345").unwrap();
        assert_eq!(exchange(&seen_pc, &seen_headset, code, code), (true, true));
        assert_eq!(exchange(&seen_pc, &seen_headset, code, Code::parse("012346").unwrap()), (false, false));
    }

    #[test]
    fn somebody_in_between_fails_even_with_the_right_code_typed() {
        let (headset, pc, between) = (Keys::unsaved(), Keys::unsaved(), Keys::unsaved());
        let (seen_by_headset, _) = strangers(&headset, &between);
        let (_, seen_by_pc) = strangers(&between, &pc);
        let code = Code::random();
        // It passes the proofs on unchanged.
        assert_eq!(exchange(&seen_by_headset, &seen_by_pc, code, code), (false, false));
    }

    #[test]
    fn codes_are_six_digits_and_forgiving_to_type() {
        for _ in 0..1000 {
            let c = Code::random();
            assert_eq!(c.to_string().len(), 7);
            assert_eq!(Code::parse(&c.to_string()), Some(c));
        }
        assert_eq!(Code::parse(" 000-007 "), Some(Code(7)));
        assert!(["", "12345", "1234567", "12a456", "-1 2345", "+12345", "１２３４５６"].iter().all(|s| Code::parse(s).is_none()));
        assert_eq!(format!("{:?}", Code(123456)), "Code(..)");
    }

    #[test]
    fn keys_survive_a_restart_and_a_damaged_file_is_kept_aside() {
        let dir = std::env::temp_dir().join(format!("openlink-keys-{:x}", u64::from_le_bytes(random())));
        let path = dir.join("pairing.keys");
        let mut keys = Keys::load(&path).unwrap();
        keys.add(Peer { key: [9; 32], name: "Quest\n3 \u{7}é".into() }).unwrap();
        keys.add(Peer { key: [8; 32], name: "x".repeat(500) }).unwrap();
        keys.add(Peer { key: [9; 32], name: "again".into() }).unwrap();
        let read = Keys::load(&path).unwrap();
        assert_eq!(*read.secret, *keys.secret);
        assert_eq!(read.peers(), keys.peers());
        assert_eq!(read.peers().iter().map(|p| p.name.len()).collect::<Vec<_>>(), [MAX_NAME, 5]);
        std::fs::write(&path, "nonsense").unwrap();
        let new = Keys::load(&path).unwrap();
        assert!(new.peers().is_empty() && *new.secret != *keys.secret);
        assert_eq!(std::fs::read_to_string(dir.join("pairing.damaged")).unwrap(), "nonsense");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// `cargo test --release -p openlink-protocol --features secure -- --ignored --nocapture speed`
    #[test]
    #[ignore = "a measurement"]
    fn speed() {
        let (a, b) = channels();
        let plain = [7; crate::MAX_DATAGRAM];
        let n = 200_000u32;
        let start = std::time::Instant::now();
        for _ in 0..n {
            a.seal(&plain, |d| std::hint::black_box(d.len()));
        }
        let seal = start.elapsed() / n;
        let all: Vec<_> = (0..4000).map(|_| sealed(&a, &plain)).collect();
        let mut buf = [0; 2048];
        let start = std::time::Instant::now();
        for d in &all {
            std::hint::black_box(b.open(d, &mut buf).unwrap());
        }
        println!("per 1400 byte datagram: seal {seal:?}, open {:?}", start.elapsed() / all.len() as u32);
    }
}
