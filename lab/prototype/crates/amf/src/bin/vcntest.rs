//! Can the two VCN engines on Navi 21 work on one frame at once?
//! Submits N encoders' worth of half-width pictures together and times the slowest.
use amf::*;
use std::time::{Duration, Instant};
fn main() -> Result<(), Error> {
    unsafe { windows::Win32::Media::timeBeginPeriod(1); }
    let gpu = amd_gpu()?;
    for (w, h) in [(3072u32, 1664u32), (4128, 2208)] {
        let mk = |pw: u32| -> Result<Vec<_>, Error> { (0..4u32).map(|n| {
            let mut d = vec![128u8; (pw * h * 3 / 2) as usize];
            let mut a = 0x9E37u32 + n;
            for (i, p) in d[..(pw * h) as usize].iter_mut().enumerate() {
                a ^= a << 13; a ^= a >> 17; a ^= a << 5;
                *p = (60 + ((i as u32 % pw + n * 6) / 16 * 37 % 90) + a % 24) as u8;
            }
            nv12_texture(&gpu, pw, h, &d).map_err(Into::into) }).collect() };
        let (full, half) = (mk(w)?, mk(w / 2)?);
        for (label, inst, pics, pw) in [
            ("full frame, one encoder", vec![None], &full, w),
            ("one half alone", vec![None], &half, w / 2),
            ("two halves, driver picks", vec![None, None], &half, w / 2),
            ("two halves, both engine 0", vec![Some(0), Some(0)], &half, w / 2),
            ("two halves, engines 0 and 1", vec![Some(0), Some(1)], &half, w / 2),
        ] {
            let n = inst.len() as u64;
            let encs = inst.iter().map(|&i| Encoder::new(&gpu, Config { codec: Codec::Hevc, width: pw, height: h, fps: 120,
                bitrate: 300_000_000 * pw as u64 / w as u64, instance: i })).collect::<Result<Vec<_>, _>>()?;
            for e in &encs { for m in &e.warnings { println!("  note: {m}"); } }
            let _ = n;
            let mut ms = vec![];
            for f in 0..240usize {
                let t = Instant::now();
                for e in &encs { e.submit(&pics[f % 4], f as i64, f == 0)?; }
                std::thread::scope(|s| for e in &encs { s.spawn(move || while !matches!(e.poll(), Ok(Some(_)) | Err(_)) {}); });
                if f >= 60 { ms.push(t.elapsed().as_secs_f64() * 1e3); }
                while t.elapsed() < Duration::from_micros(8333) { std::hint::spin_loop(); }
            }
            ms.sort_by(f64::total_cmp);
            println!("{w}x{h}  {label:<30} p50 {:>5.2} ms   p99 {:>5.2} ms", ms[ms.len() / 2], ms[ms.len() * 99 / 100]);
        }
    }
    Ok(())
}
