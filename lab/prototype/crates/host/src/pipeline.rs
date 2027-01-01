//! End to end on one PC: GPU encode -> datagrams -> UDP over IPv6 loopback -> reassembly.
//! Measures our own software overhead (not USB) and checks every byte survives.
use amf::*;
use std::{collections::hash_map::DefaultHasher, hash::Hasher, io::Write, net::UdpSocket, os::windows::io::AsRawSocket};
use std::sync::{atomic::{AtomicBool, AtomicU64, Ordering::*}, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Networking::WinSock::*;

const W: u32 = 3072; const H: u32 = 1664; const FPS: u64 = 120; const MBPS: u64 = 300;
fn hash(d: &[u8]) -> u64 { let mut h = DefaultHasher::new(); h.write(d); h.finish() }
fn source(n: u32) -> Vec<u8> {
    let mut v = vec![128u8; (W * H * 3 / 2) as usize];
    let r = |x: u32, y: u32| { let mut a = x.wrapping_mul(374761393) ^ y.wrapping_mul(668265263); a = (a ^ (a >> 13)).wrapping_mul(1274126177); a >> 24 };
    for y in 0..H { for x in 0..W { let s = x + n * 6;
        v[(y * W + x) as usize] = (30 + r(s / 32, y / 32) / 2 + r(s / 2, y / 2) / 6 + r(x ^ n * 7919, y) / 32).clamp(16, 235) as u8; } }
    v
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    unsafe { windows::Win32::Media::timeBeginPeriod(1); }
    let out = std::env::args().nth(1).ok_or("usage: pipeline <output dir>")?;
    const N: usize = 1200;
    let gpu = amd_gpu()?;
    let raw: Vec<Vec<u8>> = std::thread::scope(|s| (0..12).map(|n| s.spawn(move || source(n))).collect::<Vec<_>>().into_iter().map(|h| h.join().unwrap()).collect());
    let pics = raw.iter().map(|d| nv12_texture(&gpu, W, H, d)).collect::<Result<Vec<_>, _>>()?;
    let enc = Encoder::new(&gpu, Config { codec: Codec::Hevc, width: W, height: H, fps: FPS as u32, bitrate: MBPS * 1_000_000, instance: None })?;
    let rx = UdpSocket::bind("[::1]:0")?; let tx = UdpSocket::bind("[::1]:0")?;
    tx.connect(rx.local_addr()?)?; rx.set_read_timeout(Some(Duration::from_millis(200)))?;
    let opt = |s: &UdpSocket, level: i32, name: i32, v: u32| unsafe { setsockopt(SOCKET(s.as_raw_socket() as usize), level, name, Some(&v.to_ne_bytes())) };
    opt(&rx, SOL_SOCKET, SO_RCVBUF, 8 << 20); opt(&tx, SOL_SOCKET, SO_SNDBUF, 8 << 20);
    let offload = opt(&tx, IPPROTO_UDP.0, UDP_SEND_MSG_SIZE, wire::DATAGRAM as u32) == 0;
    let t0 = Instant::now(); let us = || t0.elapsed().as_nanos() as u64 / 1000;
    let sub: Vec<AtomicU64> = (0..N).map(|_| AtomicU64::new(0)).collect(); let encd: Vec<AtomicU64> = (0..N).map(|_| AtomicU64::new(0)).collect();
    let sums = Mutex::new(vec![0u64; N]); let done = AtomicBool::new(false); let qps = Mutex::new(vec![]);
    let (got, lost, rejected, stream) = std::thread::scope(|s| -> Result<_, Box<dyn std::error::Error>> {
        s.spawn(|| { let mut buf = vec![];
            loop { match enc.poll() {
                Ok(Some(p)) => {
                    let i = p.pts as usize; encd[i].store(us(), Release); let d = p.data(); sums.lock().unwrap()[i] = hash(d);
                    if let Some(q) = p.avg_qp { qps.lock().unwrap().push(q); }
                    wire::packetize(i as u32, sub[i].load(Acquire), (i == 0) as u16, d, &mut buf);
                    let step = if offload { wire::DATAGRAM * 44 } else { wire::DATAGRAM };
                    for c in buf.chunks(step) { if let Err(e) = tx.send(c) { eprintln!("send: {e}"); } }
                }
                Ok(None) => if done.load(Acquire) { return }, Err(e) => { eprintln!("{e}"); return } } } });
        let recv = s.spawn(|| { let mut r = wire::Reassembler::default(); let mut b = [0u8; 2048]; let (mut got, mut stream) = (vec![], vec![]);
            loop { match rx.recv(&mut b) {
                Ok(n) => if let Some(f) = r.push(&b[..n]) { got.push((f.frame as usize, us(), hash(&f.data), f.data.len())); if f.frame < 240 { stream.extend_from_slice(&f.data); } },
                Err(_) => if done.load(Acquire) { return (got, r.lost, r.rejected, stream) } } } });
        let start = Instant::now() + Duration::from_millis(20);
        for i in 0..N {
            let t = start + Duration::from_nanos(1_000_000_000 / FPS * i as u64);
            while Instant::now() < t { if t - Instant::now() > Duration::from_millis(2) { std::thread::sleep(Duration::from_millis(1)) } else { std::hint::spin_loop() } }
            sub[i].store(us(), Release); if !enc.submit(&pics[i % 12], i as i64, i == 0)? { println!("encoder full at {i}"); }
        }
        std::thread::sleep(Duration::from_millis(150)); done.store(true, Release);
        Ok(recv.join().unwrap())
    })?;
    let sums = sums.into_inner().unwrap(); let bad = got.iter().filter(|g| sums[g.0] != g.2).count();
    let col = |f: &dyn Fn(&(usize, u64, u64, usize)) -> f64| { let mut v: Vec<f64> = got.iter().skip(60).map(f).collect(); v.sort_by(f64::total_cmp); (v[v.len() / 2], v[v.len() * 99 / 100], v[v.len() - 1]) };
    let e = col(&|g| (encd[g.0].load(Acquire) - sub[g.0].load(Acquire)) as f64 / 1e3); let n = col(&|g| (g.1.saturating_sub(encd[g.0].load(Acquire))) as f64 / 1e3); let a = col(&|g| (g.1 - sub[g.0].load(Acquire)) as f64 / 1e3);
    let span = (got.last().unwrap().1 - got[0].1) as f64 / 1e6; let bits: usize = got.iter().map(|g| g.3 * 8).sum();
    println!("{} | {W}x{H}@{FPS} HEVC, segmentation offload: {offload}", gpu.name);
    println!("frames delivered {}/{N}, corrupted {bad}, lost {lost}, rejected datagrams {rejected}, {:.1} fps, {:.0} Mbps", got.len(), (got.len() - 1) as f64 / span, bits as f64 / span / 1e6);
    println!("ms p50/p99/max   encode {:.2}/{:.2}/{:.2}   packetize+UDP+reassemble {:.2}/{:.2}/{:.2}   total {:.2}/{:.2}/{:.2}", e.0, e.1, e.2, n.0, n.1, n.2, a.0, a.1, a.2);
    let mut q = qps.into_inner().unwrap(); q.sort(); if !q.is_empty() { println!("average QP p50 {} max {}", q[q.len() / 2], q[q.len() - 1]); }
    std::fs::File::create(format!("{out}/received.h265"))?.write_all(&stream)?;
    let mut f = std::fs::File::create(format!("{out}/source12.nv12"))?; for d in &raw { f.write_all(d)?; }
    Ok(())
}
