//! Paced VR encode benchmark: does the encoder keep 120 Hz, and what does scheduling cost?
//! `serial` holds the encoder until a (simulated) send finishes; `pipelined` overlaps them.
use amf::*;
use std::sync::{atomic::{AtomicBool, AtomicU64, Ordering::*}, mpsc};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

const POOL: usize = 12;
/// Textured, moving, slightly noisy picture so CBR has real work to do.
fn picture(w: u32, h: u32, n: u32) -> Vec<u8> {
    let mut v = vec![128u8; (w * h * 3 / 2) as usize];
    let hash = |x: u32, y: u32| { let mut a = x.wrapping_mul(374761393) ^ y.wrapping_mul(668265263); a = (a ^ (a >> 13)).wrapping_mul(1274126177); (a >> 24) as i32 };
    let shift = n * 6;
    for y in 0..h { for x in 0..w {
        let (sx, sy) = (x + shift, y + shift / 3);
        let coarse = hash(sx / 32, sy / 32) / 2;
        let fine = hash(sx / 2, sy / 2) / 6;
        let noise = hash(x ^ (n * 7919), y) / 32;
        v[(y * w + x) as usize] = (30 + coarse + fine + noise).clamp(16, 235) as u8;
    } }
    let uv = (w * h) as usize;
    for y in 0..h / 2 { for x in 0..w / 2 {
        let i = uv + (y * w + x * 2) as usize;
        v[i] = (96 + hash((x + shift / 2) / 24, y / 24) / 4) as u8;
        v[i + 1] = (96 + hash((x + shift / 2) / 24 + 999, y / 24) / 4) as u8;
    } }
    v
}
fn spin_until(t: Instant) {
    loop {
        let now = Instant::now();
        if now >= t { return; }
        if t - now > Duration::from_millis(2) { std::thread::sleep(Duration::from_millis(1)); } else { std::hint::spin_loop(); }
    }
}
fn pct(v: &mut [f64], p: f64) -> f64 { if v.is_empty() { return f64::NAN; } v.sort_by(f64::total_cmp); v[((v.len() - 1) as f64 * p) as usize] }

struct Case { name: &'static str, codec: Codec, w: u32, h: u32, mbps: u64, split: bool, serial: bool, send_ms: f64 }

fn run(gpu: &Gpu, c: &Case, secs: u32) -> Result<(), Error> {
    const FPS: u32 = 120;
    let parts = if c.split { 2 } else { 1 };
    let pw = c.w / parts;
    let pics: Vec<ID3D11Texture2D> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..POOL as u32).map(|n| s.spawn(move || picture(pw, c.h, n))).collect();
        hs.into_iter().map(|h| nv12_texture(gpu, pw, c.h, &h.join().unwrap())).collect::<Result<_, _>>()
    })?;
    let encs: Vec<Encoder> = (0..parts).map(|i| Encoder::new(gpu, Config { codec: c.codec, width: pw, height: c.h, fps: FPS,
        bitrate: c.mbps * 1_000_000 / parts as u64, instance: c.split.then_some(i) })).collect::<Result<_, _>>()?;
    for w in &encs[0].warnings { println!("    note: {w}"); }
    let total = (secs * FPS) as usize;
    let t0 = Instant::now();
    let submitted: Vec<AtomicU64> = (0..total).map(|_| AtomicU64::new(0)).collect();
    let (busy, done) = (AtomicU64::new(0), AtomicBool::new(false));
    let (tx, rx) = mpsc::channel::<(i64, usize, f64, Option<i64>)>();
    let (mut enc_ms, mut all_ms, mut qps, mut bytes, mut dropped, mut delivered) = (vec![], vec![], vec![], 0usize, 0usize, 0usize);
    std::thread::scope(|s| -> Result<(), Error> {
        for e in &encs {
            let (tx, done, submitted) = (tx.clone(), &done, &submitted);
            s.spawn(move || loop {
                match e.poll() {
                    Ok(Some(p)) => {
                        let ms = t0.elapsed().as_nanos() as f64 / 1e6 - submitted[p.pts as usize].load(Acquire) as f64 / 1e6;
                        if tx.send((p.pts, p.data().len(), ms, p.avg_qp)).is_err() { return; }
                    }
                    Ok(None) => { if done.load(Acquire) { return; } std::thread::yield_now(); }
                    Err(e) => { eprintln!("    {e}"); return; }
                }
            });
        }
        drop(tx);
        let busy = &busy; let submitted2 = &submitted;
        let send = Duration::from_secs_f64(c.send_ms / 1e3);
        let sender = s.spawn(move || {
            let mut pend = std::collections::HashMap::<i64, (u32, usize, f64, i64)>::new();
            let (mut a, mut b, mut q, mut n, mut k) = (vec![], vec![], vec![], 0usize, 0usize);
            for (pts, len, ms, qp) in rx {
                let e = pend.entry(pts).or_default();
                e.0 += 1; e.1 += len; e.2 = e.2.max(ms); e.3 += qp.unwrap_or(0);
                if e.0 < parts { continue; }
                let e = pend.remove(&pts).unwrap();
                spin_until(Instant::now() + send);
                busy.fetch_sub(1, AcqRel);
                if pts >= FPS as i64 / 2 { // skip warm-up
                    a.push(e.2); n += e.1; k += 1; if qp.is_some() { q.push(e.3 as f64 / parts as f64); }
                    b.push(t0.elapsed().as_nanos() as f64 / 1e6 - submitted2[pts as usize].load(Acquire) as f64 / 1e6);
                }
            }
            (a, b, q, n, k)
        });
        let start = Instant::now() + Duration::from_millis(20);
        let limit = if c.serial { 1 } else { 3 }; // frames in flight
        for f in 0..total {
            spin_until(start + Duration::from_nanos(1_000_000_000 / FPS as u64 * f as u64));
            if busy.load(Acquire) >= limit { if f >= FPS as usize / 2 { dropped += 1; } continue; }
            busy.fetch_add(1, AcqRel);
            submitted[f].store(t0.elapsed().as_nanos() as u64, Release);
            for e in &encs { if !e.submit(&pics[f % POOL], f as i64, f == 0)? { eprintln!("    input full at {f}"); } }
        }
        std::thread::sleep(Duration::from_millis(120));
        done.store(true, Release);
        (enc_ms, all_ms, qps, bytes, delivered) = sender.join().unwrap();
        Ok(())
    })?;
    let t = secs as f64 - 0.5;
    println!("{:<34} {:>4}x{:<4} {:>4} | {:>5.1} {:>4} | {:>5.2} {:>5.2} {:>5.2} | {:>6.2} {:>6.2} | {:>6.0} {:>4.0}",
        c.name, c.w, c.h, c.mbps, delivered as f64 / t, dropped, pct(&mut enc_ms, 0.5), pct(&mut enc_ms, 0.99), pct(&mut enc_ms, 1.0),
        pct(&mut all_ms, 0.5), pct(&mut all_ms, 0.99), bytes as f64 * 8.0 / 1e6 / t, pct(&mut qps, 0.5));
    Ok(())
}

fn main() -> Result<(), Error> {
    unsafe { windows::Win32::Media::timeBeginPeriod(1); }
    let secs = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(4);
    let gpu = amd_gpu()?;
    let probe = Encoder::new(&gpu, Config { codec: Codec::Hevc, width: 1920, height: 1088, fps: 120, bitrate: 100_000_000, instance: None })?;
    println!("{} | HEVC hardware instances reported: {:?}\n", gpu.name, probe.hw_instances);
    drop(probe);
    println!("{:<34} {:>9} {:>4} | {:>5} {:>4} | {:^17} | {:^13} | {:>6} {:>4}", "case", "size", "Mbps", "fps", "drop", "encode p50/99/max", "enc+send 50/99", "actual", "QP");
    use Codec::*;
    let k = |name, codec, w, h, mbps, split, serial, send_ms| Case { name, codec, w, h, mbps, split, serial, send_ms };
    // `encbench 3 link`: which Link settings fit encode + send inside 8.33 ms?
    // Link's logs show sends running at a steady ~485 Mbps, so send time = frame bits / 485 Mbps.
    let link = |name, w, h, mbps: u64| k(name, H264, w, h, mbps, false, true, mbps as f64 * 1000.0 / 120.0 / 485.0);
    let link_cases = vec![
        link("Link model: as logged", 3072, 1664, 300), link("Link model: bitrate only", 3072, 1664, 150),
        link("Link model: width only", 2352, 1280, 300), link("Link model: both", 2352, 1280, 200),
        link("Link model: both, sharper", 2496, 1344, 200), link("Link model: both, lower rate", 2688, 1456, 150)];
    let normal = vec![
        k("H264 serial, Link's send time", H264, 3072, 1664, 300, false, true, 5.1),
        k("H264 overlapped, same send", H264, 3072, 1664, 300, false, false, 5.1),
        k("HEVC overlapped, same send", Hevc, 3072, 1664, 300, false, false, 5.1),
        k("HEVC encode only", Hevc, 3072, 1664, 300, false, false, 0.0),
        k("HEVC split across 2 encoders", Hevc, 3072, 1664, 300, true, false, 0.0),
        k("HEVC split, 500 Mbps", Hevc, 3072, 1664, 500, true, false, 0.0),
        k("HEVC split, panel resolution", Hevc, 4128, 2208, 400, true, false, 0.0),
        k("HEVC single, panel resolution", Hevc, 4128, 2208, 400, false, false, 0.0),
    ];
    for c in if std::env::args().nth(2).as_deref() == Some("link") { link_cases } else { normal } { if let Err(e) = run(&gpu, &c, secs) { println!("{:<34} FAILED: {e}", c.name); } }
    Ok(())
}
