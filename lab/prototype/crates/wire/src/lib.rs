//! Video framing over datagrams. No I/O here, so host and headset share and test the same code.
//! Every fragment except the last in a frame carries exactly `PAYLOAD` bytes.
pub const HEADER: usize = 24;
/// Fits a 1500-byte USB-NCM MTU with IPv6 (40) and UDP (8) headers.
pub const DATAGRAM: usize = 1448;
pub const PAYLOAD: usize = DATAGRAM - HEADER;
const MAGIC: u16 = 0x514C;
pub const MAX_FRAME: usize = 8 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header { pub flags: u16, pub frame: u32, pub index: u16, pub count: u16, pub len: u32, pub pts_us: u64 }
pub const KEYFRAME: u16 = 1;

impl Header {
    pub fn write(&self, b: &mut [u8]) {
        b[0..2].copy_from_slice(&MAGIC.to_le_bytes());
        b[2..4].copy_from_slice(&self.flags.to_le_bytes());
        b[4..8].copy_from_slice(&self.frame.to_le_bytes());
        b[8..10].copy_from_slice(&self.index.to_le_bytes());
        b[10..12].copy_from_slice(&self.count.to_le_bytes());
        b[12..16].copy_from_slice(&self.len.to_le_bytes());
        b[16..24].copy_from_slice(&self.pts_us.to_le_bytes());
    }
    /// Validates everything the reassembler relies on; the network is untrusted input.
    pub fn read(d: &[u8]) -> Option<(Header, &[u8])> {
        if d.len() < HEADER || d.len() > DATAGRAM || u16::from_le_bytes([d[0], d[1]]) != MAGIC { return None; }
        let u16_ = |i: usize| u16::from_le_bytes([d[i], d[i + 1]]);
        let u32_ = |i: usize| u32::from_le_bytes(d[i..i + 4].try_into().unwrap());
        let h = Header { flags: u16_(2), frame: u32_(4), index: u16_(8), count: u16_(10), len: u32_(12), pts_us: u64::from_le_bytes(d[16..24].try_into().unwrap()) };
        let len = h.len as usize;
        if len == 0 || len > MAX_FRAME || h.count as usize != len.div_ceil(PAYLOAD) || h.index >= h.count { return None; }
        let want = if h.index + 1 == h.count { len - h.index as usize * PAYLOAD } else { PAYLOAD };
        (d.len() - HEADER == want).then_some((h, &d[HEADER..]))
    }
}
/// Lay a frame out as back-to-back datagrams, ready for segmentation offload.
pub fn packetize(frame: u32, pts_us: u64, flags: u16, data: &[u8], out: &mut Vec<u8>) {
    assert!(!data.is_empty() && data.len() <= MAX_FRAME);
    out.clear();
    let count = data.len().div_ceil(PAYLOAD) as u16;
    for (i, c) in data.chunks(PAYLOAD).enumerate() {
        let at = out.len();
        out.resize(at + HEADER, 0);
        Header { flags, frame, index: i as u16, count, len: data.len() as u32, pts_us }.write(&mut out[at..]);
        out.extend_from_slice(c);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Frame { pub frame: u32, pub pts_us: u64, pub flags: u16, pub data: Vec<u8> }
#[derive(Default)]
struct Slot { head: Option<Header>, seen: Vec<bool>, got: usize, data: Vec<u8> }
/// Rebuilds frames. A newer completed frame retires older ones: late video is useless in VR.
pub struct Reassembler { slots: [Slot; 4], next: Option<u32>, pub lost: u64, pub rejected: u64 }
impl Default for Reassembler { fn default() -> Self { Reassembler { slots: Default::default(), next: None, lost: 0, rejected: 0 } } }
impl Reassembler {
    pub fn push(&mut self, datagram: &[u8]) -> Option<Frame> {
        let Some((h, body)) = Header::read(datagram) else { self.rejected += 1; return None };
        if let Some(n) = self.next { if (h.frame.wrapping_sub(n) as i32) < 0 { return None; } }
        let s = &mut self.slots[h.frame as usize % 4];
        match s.head {
            Some(o) if o.frame == h.frame => if (o.len, o.pts_us, o.flags) != (h.len, h.pts_us, h.flags) { self.rejected += 1; return None; },
            Some(o) if (h.frame.wrapping_sub(o.frame) as i32) < 0 => return None,
            _ => { s.head = Some(h); s.got = 0; s.seen.clear(); s.seen.resize(h.count as usize, false); s.data.resize(h.len as usize, 0); }
        }
        let i = h.index as usize;
        if std::mem::replace(&mut s.seen[i], true) { return None; }
        s.data[i * PAYLOAD..i * PAYLOAD + body.len()].copy_from_slice(body);
        s.got += 1;
        if s.got < h.count as usize { return None; }
        let data = std::mem::take(&mut s.data);
        s.head = None;
        if let Some(n) = self.next { self.lost += h.frame.wrapping_sub(n) as u64; }
        self.next = Some(h.frame.wrapping_add(1));
        Some(Frame { frame: h.frame, pts_us: h.pts_us, flags: h.flags, data })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pkts(f: u32, n: usize) -> (Vec<u8>, Vec<Vec<u8>>) {
        let d: Vec<u8> = (0..n).map(|i| (i as u32 * 31 + f) as u8).collect();
        let mut o = vec![]; packetize(f, f as u64 * 8333, 0, &d, &mut o);
        (d, o.chunks(DATAGRAM).map(|c| c.to_vec()).collect())
    }
    #[test] fn sizes_round_trip() {
        for n in [1, PAYLOAD - 1, PAYLOAD, PAYLOAD + 1, 312_500] {
            let (d, p) = pkts(7, n); let mut r = Reassembler::default();
            let got: Vec<_> = p.iter().filter_map(|x| r.push(x)).collect();
            assert_eq!(got.len(), 1); assert_eq!(got[0].data, d);
        }
    }
    #[test] fn reordered_and_duplicated() {
        let (d, mut p) = pkts(1, 50_000); p.reverse(); let dup = p[3].clone(); p.insert(5, dup);
        let mut r = Reassembler::default();
        let got: Vec<_> = p.iter().filter_map(|x| r.push(x)).collect();
        assert_eq!(got.len(), 1); assert_eq!(got[0].data, d);
    }
    #[test] fn loss_skips_frame_and_is_counted() {
        let mut r = Reassembler::default(); let mut out = vec![];
        for f in 0..5 { for (i, x) in pkts(f, 20_000).1.iter().enumerate() { if f == 2 && i == 4 { continue; } if let Some(g) = r.push(x) { out.push(g.frame); } } }
        assert_eq!(out, [0, 1, 3, 4]); assert_eq!(r.lost, 1);
    }
    #[test] fn late_frame_never_goes_backwards() {
        let mut r = Reassembler::default(); let (a, b) = (pkts(1, 5000).1, pkts(2, 5000).1);
        r.push(&a[0]); let mut out = vec![];
        for x in b.iter().chain(&a[1..]) { if let Some(g) = r.push(x) { out.push(g.frame); } }
        assert_eq!(out, [2]);
    }
    #[test] fn frame_counter_wraps() {
        let mut r = Reassembler::default(); let mut out = vec![];
        for f in [u32::MAX - 1, u32::MAX, 0, 1] { for x in pkts(f, 3000).1 { if let Some(g) = r.push(&x) { out.push(g.frame); } } }
        assert_eq!(out, [u32::MAX - 1, u32::MAX, 0, 1]); assert_eq!(r.lost, 0);
    }
    #[test] fn garbage_is_rejected_not_panicking() {
        let mut r = Reassembler::default(); let (_, p) = pkts(1, 5000); let mut a = 1u32;
        for n in 0..20_000usize {
            let mut x = p[n % p.len()].clone();
            for _ in 0..3 { a ^= a << 13; a ^= a >> 17; a ^= a << 5; let i = a as usize % 24; x[i] ^= (a >> 8) as u8; }
            x.truncate(x.len() - (a as usize >> 20) % 3); r.push(&x);
        }
        assert!(r.rejected > 0);
    }
}
