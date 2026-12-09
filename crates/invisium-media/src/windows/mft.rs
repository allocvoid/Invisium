//! A Media Foundation transform used directly: start-up, finding one, feeding it and draining
//! it. Shared by the video and audio decoders (and by the tests' encoders).

use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::sync::OnceLock;

use windows::core::GUID;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

use crate::api::{MediaError, Micros};

thread_local! {
    static COM_READY: Cell<bool> = const { Cell::new(false) };
}

/// Joins this thread to COM's multithreaded apartment (once per thread) and starts Media
/// Foundation (once per process). False if Media Foundation does not start.
pub fn ensure_started() -> bool {
    if !COM_READY.with(|c| c.get()) {
        // SAFETY: plain COM start-up for this thread; a thread already in another apartment
        // returns an error we ignore (calls then go through that apartment).
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        COM_READY.with(|c| c.set(true));
    }
    static MF: OnceLock<bool> = OnceLock::new();
    // SAFETY: MFStartup with the version constant the headers give; never shut down (the
    // process keeps Media Foundation for its whole life).
    *MF.get_or_init(|| unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.is_ok())
}

pub fn err(kind: fn(String) -> MediaError, what: &str, e: windows::core::Error) -> MediaError {
    kind(format!("{what}: {e}"))
}

/// Transforms of a category that take `input` (major type, subtype) and give `output`, best first.
pub fn enumerate(category: GUID, flags: MFT_ENUM_FLAG, input: Option<(GUID, GUID)>, output: Option<(GUID, GUID)>) -> Vec<IMFActivate> {
    if !ensure_started() {
        return Vec::new();
    }
    let inp = input.map(|(m, s)| MFT_REGISTER_TYPE_INFO { guidMajorType: m, guidSubtype: s });
    let out = output.map(|(m, s)| MFT_REGISTER_TYPE_INFO { guidMajorType: m, guidSubtype: s });
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: the type infos outlive the call; MFTEnumEx fills an array it allocated with
    // CoTaskMemAlloc, which we read `count` entries of, take ownership of, and free once.
    unsafe {
        if MFTEnumEx(category, flags, inp.as_ref().map(|p| p as *const _), out.as_ref().map(|p| p as *const _), &mut list, &mut count).is_err() || list.is_null() {
            return Vec::new();
        }
        let mut found = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            if let Some(a) = std::ptr::replace(list.add(i), None) {
                found.push(a);
            }
        }
        CoTaskMemFree(Some(list as *const _));
        found
    }
}

/// 100-nanosecond units from microseconds, without overflow.
pub fn to_hns(t: Micros) -> i64 {
    t.saturating_mul(10)
}

pub fn from_hns(t: i64) -> Micros {
    t / 10
}

/// What draining the transform once gave.
pub enum Pulled {
    Sample(IMFSample),
    NeedMoreInput,
    /// The output format changed: the caller sets the new output type and pulls again.
    StreamChange,
}

/// A synchronous transform with one input and one output stream.
pub struct Mft {
    pub t: IMFTransform,
    provides_samples: bool,
    out_size: u32,
}

// SAFETY: the transforms we use are free-threaded objects in the multithreaded apartment, and
// `Mft` is only ever used through `&mut` from one thread at a time.
unsafe impl Send for Mft {}

impl Mft {
    pub fn new(t: IMFTransform) -> Self {
        Mft { t, provides_samples: false, out_size: 0 }
    }

    /// Reads the output stream's buffer needs again (after setting or changing the output type).
    pub fn refresh_output_info(&mut self) -> Result<(), MediaError> {
        // SAFETY: a plain query on a live transform.
        let info = unsafe { self.t.GetOutputStreamInfo(0) }.map_err(|e| err(MediaError::Decode, "output stream info", e))?;
        let provides = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
        self.provides_samples = info.dwFlags & provides != 0;
        self.out_size = info.cbSize.max(1);
        Ok(())
    }

    pub fn message(&self, m: MFT_MESSAGE_TYPE, param: usize) -> Result<(), MediaError> {
        // SAFETY: the messages we send take no pointer argument except SET_D3D_MANAGER, whose
        // pointer the caller keeps alive (the transform takes its own reference).
        unsafe { self.t.ProcessMessage(m, param) }.map_err(|e| err(MediaError::Decode, "message", e))
    }

    /// Offers one sample. `Ok(false)`: the transform is full; drain it and offer again.
    pub fn push(&mut self, data: &[u8], pts: Micros, duration: Micros, keyframe: bool) -> Result<bool, MediaError> {
        let len = u32::try_from(data.len()).map_err(|_| MediaError::Decode("sample too large".into()))?;
        // SAFETY: the buffer is created with room for `len` bytes, locked, written within that
        // length, and unlocked before it is handed to the transform.
        unsafe {
            let buf = MFCreateMemoryBuffer(len.max(1)).map_err(|e| err(MediaError::Device, "buffer", e))?;
            let mut p: *mut u8 = std::ptr::null_mut();
            buf.Lock(&mut p, None, None).map_err(|e| err(MediaError::Device, "lock", e))?;
            if !data.is_empty() {
                std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            }
            let _ = buf.Unlock();
            buf.SetCurrentLength(len).map_err(|e| err(MediaError::Device, "length", e))?;
            let s = MFCreateSample().map_err(|e| err(MediaError::Device, "sample", e))?;
            s.AddBuffer(&buf).map_err(|e| err(MediaError::Device, "add buffer", e))?;
            let _ = s.SetSampleTime(to_hns(pts));
            let _ = s.SetSampleDuration(to_hns(duration.max(0)));
            if keyframe {
                let _ = s.SetUINT32(&MFSampleExtension_CleanPoint, 1);
            }
            match self.t.ProcessInput(0, &s, 0) {
                Ok(()) => Ok(true),
                Err(e) if e.code() == MF_E_NOTACCEPTING => Ok(false),
                Err(e) => Err(err(MediaError::Decode, "input", e)),
            }
        }
    }

    pub fn pull(&mut self) -> Result<Pulled, MediaError> {
        // SAFETY: the output structure owns at most one sample reference, which we take back
        // out of the ManuallyDrop fields exactly once below, so nothing leaks or drops twice.
        unsafe {
            let mut out = MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(None), dwStatus: 0, pEvents: ManuallyDrop::new(None) };
            if !self.provides_samples {
                let s = MFCreateSample().map_err(|e| err(MediaError::Device, "sample", e))?;
                let b = MFCreateMemoryBuffer(self.out_size).map_err(|e| err(MediaError::Device, "buffer", e))?;
                s.AddBuffer(&b).map_err(|e| err(MediaError::Device, "add buffer", e))?;
                out.pSample = ManuallyDrop::new(Some(s));
            }
            let mut status = 0u32;
            let r = self.t.ProcessOutput(0, std::slice::from_mut(&mut out), &mut status);
            let sample = ManuallyDrop::take(&mut out.pSample);
            drop(ManuallyDrop::take(&mut out.pEvents));
            match r {
                Ok(()) => sample.map(Pulled::Sample).ok_or_else(|| MediaError::Decode("no output sample".into())),
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(Pulled::NeedMoreInput),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => Ok(Pulled::StreamChange),
                Err(e) => Err(err(MediaError::Decode, "output", e)),
            }
        }
    }
}

/// Copies a sample's bytes out (one contiguous buffer), at most `cap` bytes.
pub fn sample_bytes(s: &IMFSample, cap: usize) -> Result<Vec<u8>, MediaError> {
    // SAFETY: the buffer is locked while read, and only `cur` bytes (what it says it holds,
    // further bounded by `cap`) are read from the pointer it gives.
    unsafe {
        let b = s.ConvertToContiguousBuffer().map_err(|e| err(MediaError::Decode, "buffer", e))?;
        let mut p: *mut u8 = std::ptr::null_mut();
        let mut cur = 0u32;
        b.Lock(&mut p, None, Some(&mut cur)).map_err(|e| err(MediaError::Decode, "lock", e))?;
        let n = (cur as usize).min(cap);
        let v = if p.is_null() { Vec::new() } else { std::slice::from_raw_parts(p, n).to_vec() };
        let _ = b.Unlock();
        Ok(v)
    }
}

pub fn new_type(major: GUID, sub: GUID) -> Result<IMFMediaType, MediaError> {
    // SAFETY: creating and filling a fresh attribute store.
    unsafe {
        let t = MFCreateMediaType().map_err(|e| err(MediaError::Device, "media type", e))?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &major).map_err(|e| err(MediaError::Device, "major type", e))?;
        t.SetGUID(&MF_MT_SUBTYPE, &sub).map_err(|e| err(MediaError::Device, "subtype", e))?;
        Ok(t)
    }
}

