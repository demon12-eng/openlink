//! Hand-written bindings for the slice of AMD AMF this project needs.
//! Slot numbers follow the C vtables in AMF 1.5.3 `public/include/core/*.h`.
#![cfg(windows)]
use std::{ffi::c_void, fmt, mem::transmute, ptr::null_mut};
use windows::core::{s, w, Interface, Result as WinResult, GUID};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::{Direct3D::*, Direct3D11::*, Dxgi::Common::*, Dxgi::*};
use windows::Win32::System::LibraryLoader::*;

type Raw = *mut c_void;
const VERSION: u64 = (1 << 48) | (5 << 32) | (3 << 16);
const DX11_0: i32 = 110;
const NV12: i32 = 1;
const IID_BUFFER: GUID = GUID::from_u128(0xb04b7248_b6f0_4321_b691_baa4740f9fcb);

pub mod code {
    pub const OK: i32 = 0;
    pub const EOF: i32 = 23;
    pub const REPEAT: i32 = 24;
    pub const INPUT_FULL: i32 = 25;
}

#[derive(Debug)]
pub struct Error { pub call: String, pub code: i32 }
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result { write!(f, "{} failed: {}", self.call, self.code) }
}
impl std::error::Error for Error {}
impl From<windows::core::Error> for Error {
    fn from(e: windows::core::Error) -> Self { Error { call: e.to_string(), code: e.code().0 } }
}
fn chk(call: &str, code: i32) -> Result<(), Error> {
    if code == 0 { Ok(()) } else { Err(Error { call: call.into(), code }) }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Variant { ty: i32, val: [u64; 2] }
#[derive(Clone, Copy, Debug)]
pub enum Val { Bool(bool), Int(i64), Rate(u32, u32) }
impl From<Val> for Variant {
    fn from(v: Val) -> Self {
        match v {
            Val::Bool(b) => Variant { ty: 1, val: [b as u64, 0] },
            Val::Int(i) => Variant { ty: 2, val: [i as u64, 0] },
            Val::Rate(n, d) => Variant { ty: 7, val: [n as u64 | (d as u64) << 32, 0] },
        }
    }
}

/// Owned AMF object. All AMF interfaces share the refcount and property slots.
struct Obj(Raw);
unsafe impl Send for Obj {}
unsafe impl Sync for Obj {}
impl Drop for Obj {
    fn drop(&mut self) {
        unsafe { transmute::<Raw, extern "system" fn(Raw) -> i32>(self.slot(1))(self.0); }
    }
}
impl Obj {
    unsafe fn slot(&self, i: usize) -> Raw { *(*(self.0 as *const *const Raw)).add(i) }
    fn set(&self, name: &str, v: Val) -> i32 {
        let n: Vec<u16> = name.encode_utf16().chain([0]).collect();
        unsafe { transmute::<Raw, extern "system" fn(Raw, *const u16, Variant) -> i32>(self.slot(3))(self.0, n.as_ptr(), v.into()) }
    }
    fn get_int(&self, name: &str) -> Option<i64> {
        let n: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let mut v = Variant { ty: 0, val: [0; 2] };
        let r = unsafe { transmute::<Raw, extern "system" fn(Raw, *const u16, *mut Variant) -> i32>(self.slot(4))(self.0, n.as_ptr(), &mut v) };
        (r == 0 && (v.ty == 2 || v.ty == 1)).then_some(v.val[0] as i64)
    }
}

pub struct Gpu { pub device: ID3D11Device, pub ctx: ID3D11DeviceContext, pub name: String }
/// D3D11 device on the AMD adapter; AMF needs its own vendor's GPU.
pub fn amd_gpu() -> Result<Gpu, Error> {
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            i += 1;
            let d = a.GetDesc1()?;
            if d.VendorId != 0x1002 { continue; }
            let (mut dev, mut ctx) = (None, None);
            D3D11CreateDevice(&a, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
            let (device, ctx) = (dev.unwrap(), ctx.unwrap());
            let _ = ctx.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let name = String::from_utf16_lossy(&d.Description).trim_end_matches('\0').to_string();
            return Ok(Gpu { device, ctx, name });
        }
    }
    Err(Error { call: "find AMD adapter".into(), code: -1 })
}
/// NV12 texture initialised from tightly packed data.
pub fn nv12_texture(gpu: &Gpu, w: u32, h: u32, data: &[u8]) -> WinResult<ID3D11Texture2D> {
    assert_eq!(data.len(), (w * h * 3 / 2) as usize);
    let desc = D3D11_TEXTURE2D_DESC { Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32, CPUAccessFlags: 0, MiscFlags: 0 };
    let init = D3D11_SUBRESOURCE_DATA { pSysMem: data.as_ptr() as _, SysMemPitch: w, SysMemSlicePitch: 0 };
    let mut t = None;
    unsafe { gpu.device.CreateTexture2D(&desc, Some(&init), Some(&mut t))?; }
    Ok(t.unwrap())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Codec { H264, Hevc }
#[derive(Clone, Copy, Debug)]
pub struct Config { pub codec: Codec, pub width: u32, pub height: u32, pub fps: u32, pub bitrate: u64, pub instance: Option<u32> }

pub struct Encoder { comp: Obj, ctx: Obj, cfg: Config, pub warnings: Vec<String>, pub hw_instances: Option<i64> }
pub struct Packet { buf: Obj, pub pts: i64, pub avg_qp: Option<i64> }
impl Packet {
    pub fn data(&self) -> &[u8] {
        unsafe {
            let n = transmute::<Raw, extern "system" fn(Raw) -> usize>(self.buf.slot(24))(self.buf.0);
            let p = transmute::<Raw, extern "system" fn(Raw) -> *const u8>(self.buf.slot(25))(self.buf.0);
            std::slice::from_raw_parts(p, n)
        }
    }
}

impl Encoder {
    pub fn new(gpu: &Gpu, cfg: Config) -> Result<Self, Error> {
        unsafe {
            let dll = LoadLibraryExW(w!("amfrt64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
            let init = GetProcAddress(dll, s!("AMFInit")).ok_or(Error { call: "AMFInit lookup".into(), code: -1 })?;
            let init: extern "system" fn(u64, *mut Raw) -> i32 = transmute(init);
            let mut fac: Raw = null_mut();
            chk("AMFInit", init(VERSION, &mut fac))?;
            // The factory is a process-wide singleton without refcounting.
            let fslot = |i: usize| *(*(fac as *const *const Raw)).add(i);
            let mut c: Raw = null_mut();
            chk("CreateContext", transmute::<Raw, extern "system" fn(Raw, *mut Raw) -> i32>(fslot(0))(fac, &mut c))?;
            let ctx = Obj(c);
            chk("InitDX11", transmute::<Raw, extern "system" fn(Raw, Raw, i32) -> i32>(ctx.slot(18))(ctx.0, gpu.device.as_raw(), DX11_0))?;
            let id = match cfg.codec { Codec::H264 => w!("AMFVideoEncoderVCE_AVC"), Codec::Hevc => w!("AMFVideoEncoderHW_HEVC") };
            let mut e: Raw = null_mut();
            chk("CreateComponent", transmute::<Raw, extern "system" fn(Raw, Raw, *const u16, *mut Raw) -> i32>(fslot(1))(fac, ctx.0, id.0, &mut e))?;
            let comp = Obj(e);
            let mut warnings = vec![];
            let frame_bits = (cfg.bitrate / cfg.fps as u64) as i64;
            let br = cfg.bitrate as i64;
            use Val::*;
            // Usage goes first: it resets everything else to its own defaults.
            let props: Vec<(&str, Val)> = match cfg.codec {
                Codec::Hevc => vec![("HevcUsage", Int(1)), ("HevcQualityPreset", Int(10)), ("HevcRateControlMethod", Int(3)),
                    ("HevcTargetBitrate", Int(br)), ("HevcPeakBitrate", Int(br)), ("HevcFrameRate", Rate(cfg.fps, 1)),
                    ("HevcVBVBufferSize", Int(frame_bits)), ("HevcEnforceHRD", Bool(true)), ("LowLatencyInternal", Bool(true)),
                    ("HevcGOPSize", Int(0)), ("HevcQueryTimeout", Int(50))],
                Codec::H264 => vec![("Usage", Int(1)), ("QualityPreset", Int(1)), ("RateControlMethod", Int(1)),
                    ("TargetBitrate", Int(br)), ("PeakBitrate", Int(br)), ("FrameRate", Rate(cfg.fps, 1)),
                    ("VBVBufferSize", Int(frame_bits)), ("EnforceHRD", Bool(true)), ("LowLatencyInternal", Bool(true)),
                    ("IDRPeriod", Int(0)), ("QueryTimeout", Int(50))],
            };
            for (n, v) in props { let r = comp.set(n, v); if r != 0 { warnings.push(format!("{n}={v:?} rejected ({r})")); } }
            if let (Some(i), Codec::Hevc) = (cfg.instance, cfg.codec) {
                let r = comp.set("HevcEncoderInstance", Int(i as i64));
                if r != 0 { warnings.push(format!("HevcEncoderInstance={i} rejected ({r})")); }
            }
            let mut caps: Raw = null_mut();
            let r = transmute::<Raw, extern "system" fn(Raw, *mut Raw) -> i32>(comp.slot(26))(comp.0, &mut caps);
            let hw_instances = (r == 0 && !caps.is_null()).then(|| Obj(caps)).and_then(|c| c.get_int("HevcNumOfHwInstances"));
            chk("Init", transmute::<Raw, extern "system" fn(Raw, i32, i32, i32) -> i32>(comp.slot(17))(comp.0, NV12, cfg.width as i32, cfg.height as i32))?;
            Ok(Encoder { comp, ctx, cfg, warnings, hw_instances })
        }
    }
    /// Queue a texture without copying it. Ok(false) means the queue is full and the frame was not taken.
    /// The texture must stay unmodified until its packet comes out.
    pub fn submit(&self, tex: &ID3D11Texture2D, pts: i64, idr: bool) -> Result<bool, Error> {
        unsafe {
            let mut s: Raw = null_mut();
            chk("CreateSurfaceFromDX11Native", transmute::<Raw, extern "system" fn(Raw, Raw, *mut Raw, Raw) -> i32>(self.ctx.slot(49))(self.ctx.0, tex.as_raw(), &mut s, null_mut()))?;
            let s = Obj(s);
            transmute::<Raw, extern "system" fn(Raw, i64)>(s.slot(19))(s.0, pts);
            if self.cfg.codec == Codec::Hevc { s.set("HevcStatisticsFeedback", Val::Bool(true)); }
            if idr {
                match self.cfg.codec { // picture type IDR
                    Codec::Hevc => { s.set("HevcForcePictureType", Val::Int(2)); s.set("HevcInsertHeader", Val::Bool(true)); }
                    Codec::H264 => { s.set("ForcePictureType", Val::Int(2)); s.set("InsertSPS", Val::Bool(true)); s.set("InsertPPS", Val::Bool(true)); }
                }
            }
            match transmute::<Raw, extern "system" fn(Raw, Raw) -> i32>(self.comp.slot(22))(self.comp.0, s.0) {
                code::INPUT_FULL => Ok(false),
                r => chk("SubmitInput", r).map(|_| true),
            }
        }
    }
    /// Wait up to the query timeout for a packet. Ok(None): nothing ready yet.
    pub fn poll(&self) -> Result<Option<Packet>, Error> {
        unsafe {
            let mut d: Raw = null_mut();
            let r = transmute::<Raw, extern "system" fn(Raw, *mut Raw) -> i32>(self.comp.slot(23))(self.comp.0, &mut d);
            if d.is_null() {
                return match r { 0 | code::REPEAT | code::EOF => Ok(None), r => Err(Error { call: "QueryOutput".into(), code: r }) };
            }
            let d = Obj(d);
            let mut b: Raw = null_mut();
            chk("QueryInterface(AMFBuffer)", transmute::<Raw, extern "system" fn(Raw, *const GUID, *mut Raw) -> i32>(d.slot(2))(d.0, &IID_BUFFER, &mut b))?;
            let buf = Obj(b);
            let pts = transmute::<Raw, extern "system" fn(Raw) -> i64>(buf.slot(20))(buf.0);
            let avg_qp = buf.get_int("HevcStatisticsFeedbackAvgQP");
            Ok(Some(Packet { buf, pts, avg_qp }))
        }
    }
}
impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { transmute::<Raw, extern "system" fn(Raw) -> i32>(self.comp.slot(19))(self.comp.0); }
    }
}
