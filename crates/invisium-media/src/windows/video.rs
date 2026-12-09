//! The operating system's video decoders: Media Foundation decoder transforms used directly.
//!
//! Hardware first: the system's H.264 / HEVC decoder transform is given a Direct3D 11 device
//! manager and then decodes on the GPU (DXVA); without one (or when hardware is not wanted)
//! the same transform decodes in software. Pictures are copied out as NV12.

use std::collections::VecDeque;

use windows::core::{Interface, GUID};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Media::MediaFoundation::*;

use super::mft::{self, err, Mft, Pulled};
use super::nal;
use crate::api::{ColorMatrix, MediaError, Micros, PixelFormat, Plane, Sample, VideoCodec, VideoConfig, VideoDecoder, VideoFrame};

/// The biggest picture we accept from a decoder (16384 x 16384), so a broken output type
/// cannot make us allocate without bound.
const MAX_SIDE: u32 = 16384;

pub fn subtype(codec: VideoCodec) -> GUID {
    match codec {
        VideoCodec::H264 => MFVideoFormat_H264,
        VideoCodec::Hevc => MFVideoFormat_HEVC,
        VideoCodec::Vp9 => MFVideoFormat_VP90,
        VideoCodec::Av1 => MFVideoFormat_AV1,
    }
}

/// Synchronous decoder transforms for the codec (software ones and the system's DXVA-capable
/// ones; asynchronous hardware-vendor transforms are not used in this version).
fn candidates(codec: VideoCodec) -> Vec<IMFActivate> {
    mft::enumerate(
        MFT_CATEGORY_VIDEO_DECODER,
        MFT_ENUM_FLAG(MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_LOCALMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0),
        Some((MFMediaType_Video, subtype(codec))),
        None,
    )
}

pub fn supported(codec: VideoCodec) -> bool {
    !candidates(codec).is_empty()
}

/// A decoder for this stream.
pub fn decoder(config: &VideoConfig, prefer_hardware: bool) -> Result<Box<dyn VideoDecoder>, MediaError> {
    if !matches!(config.codec, VideoCodec::H264 | VideoCodec::Hevc) {
        return Err(MediaError::Unsupported(format!("{:?} decoding is not built yet", config.codec)));
    }
    if !mft::ensure_started() {
        return Err(MediaError::Device("Media Foundation did not start".into()));
    }
    let params = match config.codec {
        VideoCodec::H264 => nal::avcc(&config.extra)?,
        _ => nal::hvcc(&config.extra)?,
    };
    let list = candidates(config.codec);
    if list.is_empty() {
        return Err(MediaError::Unsupported(format!("no {:?} decoder on this machine", config.codec)));
    }
    let mut last = MediaError::Unsupported("no decoder accepted the stream".into());
    for act in &list {
        if prefer_hardware {
            // If the GPU path fails, the software one below is tried next.
            if let Ok(d) = Dec::open(act, config, &params, true) {
                return Ok(Box::new(d));
            }
        }
        match Dec::open(act, config, &params, false) {
            Ok(d) => return Ok(Box::new(d)),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// A Direct3D 11 device with video support and its Media Foundation manager.
struct Gpu {
    _device: ID3D11Device,
    manager: IMFDXGIDeviceManager,
}

fn gpu() -> Result<Gpu, MediaError> {
    // SAFETY: plain device creation with out-pointers that live for the call; the device is
    // made thread-safe before the manager hands it to the decoder's own threads.
    unsafe {
        let mut device: Option<ID3D11Device> = None;
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_VIDEO_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, None)
            .map_err(|e| err(MediaError::Device, "Direct3D 11 device", e))?;
        let device = device.ok_or_else(|| MediaError::Device("no Direct3D 11 device".into()))?;
        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        let mut token = 0u32;
        let mut manager: Option<IMFDXGIDeviceManager> = None;
        MFCreateDXGIDeviceManager(&mut token, &mut manager).map_err(|e| err(MediaError::Device, "device manager", e))?;
        let manager = manager.ok_or_else(|| MediaError::Device("no device manager".into()))?;
        manager.ResetDevice(&device, token).map_err(|e| err(MediaError::Device, "device manager reset", e))?;
        Ok(Gpu { _device: device, manager })
    }
}

/// What the current output type says about the pictures.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OutFormat {
    pub width: u32,
    pub height: u32,
    /// Visible rectangle: x, y, width, height.
    pub crop: (u32, u32, u32, u32),
    pub stride: Option<usize>,
    pub matrix: ColorMatrix,
    pub full_range: bool,
}

struct Dec {
    mft: Mft,
    _gpu: Option<Gpu>,
    hardware: bool,
    params: nal::Params,
    /// Parameter sets go in front of the first keyframe after a start or a reset.
    need_params: bool,
    format: Option<OutFormat>,
    /// Samples the transform did not take yet (it was full): (data, pts, duration, keyframe).
    waiting: VecDeque<(Vec<u8>, Micros, Micros, bool)>,
    ready: VecDeque<VideoFrame>,
    draining: bool,
    drained: bool,
}

// SAFETY: see `Mft`; the GPU objects are only touched by the transform (multithread-protected).
unsafe impl Send for Dec {}

impl Dec {
    fn open(act: &IMFActivate, config: &VideoConfig, params: &nal::Params, hardware: bool) -> Result<Dec, MediaError> {
        // SAFETY: activating a transform the system enumerated for us.
        let t: IMFTransform = unsafe { act.ActivateObject() }.map_err(|e| err(MediaError::Unsupported, "activate decoder", e))?;
        let m = Mft::new(t);
        let mut gpu_used = None;
        if hardware {
            // SAFETY: attribute reads on the live transform.
            let aware = unsafe { m.t.GetAttributes().and_then(|a| a.GetUINT32(&MF_SA_D3D11_AWARE)) }.unwrap_or(0) != 0;
            if !aware {
                return Err(MediaError::Unsupported("decoder is not Direct3D 11 aware".into()));
            }
            let g = gpu()?;
            m.message(MFT_MESSAGE_SET_D3D_MANAGER, g.manager.as_raw() as usize)?;
            gpu_used = Some(g);
        }
        // SAFETY: setting types built here on the live transform.
        unsafe {
            if let Ok(a) = m.t.GetAttributes() {
                let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            let inp = mft::new_type(MFMediaType_Video, subtype(config.codec))?;
            if config.coded_width > 0 && config.coded_height > 0 && config.coded_width <= MAX_SIDE && config.coded_height <= MAX_SIDE {
                let _ = inp.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(config.coded_width) << 32) | u64::from(config.coded_height));
            }
            let _ = inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32);
            m.t.SetInputType(0, &inp, 0).map_err(|e| err(MediaError::Unsupported, "input type", e))?;
        }
        let mut d = Dec { mft: m, _gpu: gpu_used, hardware, params: params.clone(), need_params: true, format: None, waiting: VecDeque::new(), ready: VecDeque::new(), draining: false, drained: false };
        d.set_output_type()?;
        d.mft.message(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        d.mft.message(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        Ok(d)
    }

    /// Picks NV12 among the output types offered and reads the picture format from it.
    fn set_output_type(&mut self) -> Result<(), MediaError> {
        for i in 0..64 {
            // SAFETY: enumerating the transform's own offered types.
            let ty = match unsafe { self.mft.t.GetOutputAvailableType(0, i) } {
                Ok(t) => t,
                Err(_) => break,
            };
            // SAFETY: attribute read on a type the transform gave us.
            let sub = unsafe { ty.GetGUID(&MF_MT_SUBTYPE) }.unwrap_or_default();
            if sub != MFVideoFormat_NV12 {
                continue;
            }
            // SAFETY: setting a type the transform itself offered.
            unsafe { self.mft.t.SetOutputType(0, &ty, 0) }.map_err(|e| err(MediaError::Decode, "output type", e))?;
            self.mft.refresh_output_info()?;
            // SAFETY: reading back the type now set.
            let cur = unsafe { self.mft.t.GetOutputCurrentType(0) }.unwrap_or(ty);
            self.format = read_format(&cur);
            return Ok(());
        }
        Err(MediaError::Unsupported("decoder offers no NV12 output".into()))
    }

    fn feed_waiting(&mut self) -> Result<(), MediaError> {
        while let Some((data, pts, dur, key)) = self.waiting.pop_front() {
            if !self.mft.push(&data, pts, dur, key)? {
                self.waiting.push_front((data, pts, dur, key));
                return Ok(());
            }
        }
        Ok(())
    }

    /// Takes what the transform has ready into `ready`, offering it waiting input as it goes.
    fn drain_some(&mut self) -> Result<(), MediaError> {
        for _ in 0..64 {
            match self.mft.pull()? {
                Pulled::Sample(s) => {
                    if let Some(f) = self.copy_out(&s)? {
                        self.ready.push_back(f);
                    }
                }
                Pulled::StreamChange => self.set_output_type()?,
                Pulled::NeedMoreInput => {
                    if self.waiting.is_empty() {
                        if self.draining {
                            self.drained = true;
                        }
                        return Ok(());
                    }
                    self.feed_waiting()?;
                }
            }
            if !self.ready.is_empty() && !self.draining && self.waiting.is_empty() {
                return Ok(());
            }
        }
        Ok(())
    }

    fn copy_out(&self, s: &IMFSample) -> Result<Option<VideoFrame>, MediaError> {
        let Some(f) = self.format else { return Ok(None) };
        // SAFETY: plain reads on the sample.
        let (pts, duration) = unsafe { (s.GetSampleTime().unwrap_or(0), s.GetSampleDuration().unwrap_or(0)) };
        let planes = copy_nv12(s, &f)?;
        Ok(Some(VideoFrame { pts: mft::from_hns(pts), duration: mft::from_hns(duration), width: f.crop.2, height: f.crop.3, format: PixelFormat::Nv12, matrix: f.matrix, full_range: f.full_range, planes }))
    }
}

fn read_format(t: &IMFMediaType) -> Option<OutFormat> {
    // SAFETY: attribute reads on a live media type; the aperture blob is read into a local of
    // exactly its size (GetBlob fails if the stored blob is bigger).
    unsafe {
        let size = t.GetUINT64(&MF_MT_FRAME_SIZE).ok()?;
        let (width, height) = ((size >> 32) as u32, size as u32);
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
            return None;
        }
        let mut crop = (0, 0, width, height);
        let mut area = MFVideoArea::default();
        let bytes = std::slice::from_raw_parts_mut(&mut area as *mut MFVideoArea as *mut u8, std::mem::size_of::<MFVideoArea>());
        if t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None).is_ok() {
            let (x, y) = (area.OffsetX.value.max(0) as u32 & !1, area.OffsetY.value.max(0) as u32 & !1);
            let (w, h) = (area.Area.cx.max(0) as u32, area.Area.cy.max(0) as u32);
            if w > 0 && h > 0 && x.saturating_add(w) <= width && y.saturating_add(h) <= height {
                crop = (x, y, w, h);
            }
        }
        let stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).ok().map(|s| s as i32).filter(|s| *s >= width as i32).map(|s| s as usize);
        let matrix = match t.GetUINT32(&MF_MT_YUV_MATRIX).map(|m| m as i32) {
            Ok(m) if m == MFVideoTransferMatrix_BT601.0 => ColorMatrix::Bt601,
            Ok(m) if m == MFVideoTransferMatrix_BT2020_10.0 || m == MFVideoTransferMatrix_BT2020_12.0 => ColorMatrix::Bt2020,
            Ok(m) if m == MFVideoTransferMatrix_BT709.0 => ColorMatrix::Bt709,
            // Unknown: BT.709 for HD sizes, BT.601 below (what players commonly assume).
            _ if height >= 720 => ColorMatrix::Bt709,
            _ => ColorMatrix::Bt601,
        };
        let full_range = t.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE).map(|r| r as i32 == MFNominalRange_0_255.0).unwrap_or(false);
        Some(OutFormat { width, height, crop, stride, matrix, full_range })
    }
}

/// Copies the visible part of an NV12 picture out of a sample (memory or GPU buffer).
fn copy_nv12(s: &IMFSample, f: &OutFormat) -> Result<Vec<Plane>, MediaError> {
    // SAFETY: the buffer stays locked while read; the slices made cover only the length the
    // lock reports, and `cut_nv12` bounds-checks every row against them.
    unsafe {
        let b = s.GetBufferByIndex(0).map_err(|e| err(MediaError::Decode, "picture buffer", e))?;
        if let Ok(b2) = b.cast::<IMF2DBuffer2>() {
            let (mut scan0, mut pitch, mut start, mut len) = (std::ptr::null_mut(), 0i32, std::ptr::null_mut(), 0u32);
            b2.Lock2DSize(MF2DBuffer_LockFlags_Read, &mut scan0, &mut pitch, &mut start, &mut len).map_err(|e| err(MediaError::Decode, "lock picture", e))?;
            let r = if pitch <= 0 || scan0.is_null() || start.is_null() || (scan0 as usize) < (start as usize) {
                Err(MediaError::Decode("bottom-up or empty picture".into()))
            } else {
                let skip = (scan0 as usize - start as usize).min(len as usize);
                cut_nv12(std::slice::from_raw_parts(scan0, len as usize - skip), pitch as usize, f)
            };
            let _ = b2.Unlock2D();
            return r;
        }
        let mut p: *mut u8 = std::ptr::null_mut();
        let mut cur = 0u32;
        b.Lock(&mut p, None, Some(&mut cur)).map_err(|e| err(MediaError::Decode, "lock picture", e))?;
        let r = if p.is_null() { Err(MediaError::Decode("empty picture".into())) } else { cut_nv12(std::slice::from_raw_parts(p, cur as usize), f.stride.unwrap_or(f.width as usize), f) };
        let _ = b.Unlock();
        r
    }
}

/// The visible rectangle of an NV12 picture laid out with `pitch`, as tight planes.
pub(crate) fn cut_nv12(src: &[u8], pitch: usize, f: &OutFormat) -> Result<Vec<Plane>, MediaError> {
    let (x, y, w, h) = (f.crop.0 as usize, f.crop.1 as usize, f.crop.2 as usize, f.crop.3 as usize);
    let bad = || MediaError::Decode("picture buffer smaller than its format".into());
    let uv_base = pitch.checked_mul(f.height as usize).ok_or_else(bad)?;
    let uv_w = w.div_ceil(2) * 2;
    let uv_h = h.div_ceil(2);
    if w == 0 || h == 0 || pitch < f.width as usize || x + uv_w > pitch {
        return Err(bad());
    }
    let need_y = (y + h - 1) * pitch + x + w;
    let need_uv = uv_base + (y / 2 + uv_h - 1) * pitch + x + uv_w;
    if src.len() < need_y.max(need_uv) {
        return Err(bad());
    }
    let mut yp = Vec::with_capacity(w * h);
    for r in 0..h {
        let o = (y + r) * pitch + x;
        yp.extend_from_slice(&src[o..o + w]);
    }
    let mut uv = Vec::with_capacity(uv_w * uv_h);
    for r in 0..uv_h {
        let o = uv_base + (y / 2 + r) * pitch + x;
        uv.extend_from_slice(&src[o..o + uv_w]);
    }
    Ok(vec![Plane { data: yp, stride: w }, Plane { data: uv, stride: uv_w }])
}

impl VideoDecoder for Dec {
    fn push(&mut self, sample: &Sample) -> Result<(), MediaError> {
        mft::ensure_started();
        if self.draining {
            return Err(MediaError::Decode("push after finish".into()));
        }
        if self.need_params && !sample.keyframe {
            // Nothing can be decoded before the first keyframe: skip.
            return Ok(());
        }
        let data = nal::to_annex_b(&sample.data, &self.params, self.need_params)?;
        self.need_params = false;
        // Bounded: only a few samples ever wait inside us.
        if self.waiting.len() >= 16 {
            return Err(MediaError::Decode("decoder is not taking input".into()));
        }
        self.waiting.push_back((data, sample.pts, sample.duration, sample.keyframe));
        self.feed_waiting()?;
        if !self.waiting.is_empty() {
            self.drain_some()?;
        }
        Ok(())
    }

    fn pull(&mut self) -> Result<Option<VideoFrame>, MediaError> {
        mft::ensure_started();
        if self.ready.is_empty() && !self.drained {
            self.drain_some()?;
        }
        Ok(self.ready.pop_front())
    }

    fn finish(&mut self) -> Result<(), MediaError> {
        mft::ensure_started();
        // Hand over what still waits (draining into `ready` to make room), then ask the
        // transform to give out everything it holds.
        for _ in 0..64 {
            if self.waiting.is_empty() {
                break;
            }
            self.drain_some()?;
        }
        self.waiting.clear();
        self.mft.message(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
        self.mft.message(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        self.draining = true;
        Ok(())
    }

    fn reset(&mut self) -> Result<(), MediaError> {
        mft::ensure_started();
        self.mft.message(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
        self.waiting.clear();
        self.ready.clear();
        self.need_params = true;
        if self.draining {
            self.mft.message(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        self.draining = false;
        self.drained = false;
        Ok(())
    }

    fn hardware(&self) -> bool {
        self.hardware
    }
}
