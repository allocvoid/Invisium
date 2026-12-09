//! The operating system's video decoders: a VideoToolbox decompression session.
//!
//! The format description is built from the container's own configuration record (`avcC`,
//! `hvcC`, `vpcC`, `av1C`) handed to CoreMedia as a sample-description extension atom, so the
//! samples go in exactly as the demuxer cut them (length-prefixed NAL units for H.264 / HEVC).
//! Pictures come out as NV12 pixel buffers and are copied into `VideoFrame` planes.

use std::collections::VecDeque;
use std::os::raw::c_void;
use std::sync::Mutex;

use super::ffi::*;
use crate::api::{ColorMatrix, MediaError, PixelFormat, Plane, Sample, VideoCodec, VideoConfig, VideoDecoder, VideoFrame};

/// Largest picture side we accept from the decoder (a bound on the copy).
const MAX_SIDE: usize = 16_384;

/// The codec type and the atom name of its configuration record.
pub fn codec_type(codec: VideoCodec) -> (u32, &'static str) {
    match codec {
        VideoCodec::H264 => (kCMVideoCodecType_H264, "avcC"),
        VideoCodec::Hevc => (kCMVideoCodecType_HEVC, "hvcC"),
        VideoCodec::Vp9 => (kCMVideoCodecType_VP9, "vpcC"),
        VideoCodec::Av1 => (kCMVideoCodecType_AV1, "av1C"),
    }
}

/// What the output callback hands to the decoder object.
#[derive(Default)]
struct Out {
    frames: VecDeque<VideoFrame>,
    error: Option<String>,
}

struct MacVideoDecoder {
    session: VTDecompressionSessionRef,
    format: Cf,
    /// Boxed so its address (given to VideoToolbox as the callback's context) never moves.
    out: Box<Mutex<Out>>,
    hardware: bool,
}

// SAFETY: the session and format description are only used through `&mut self` (one thread at
// a time); VideoToolbox sessions may be used from any thread, and the callback only touches
// `out` through its mutex.
unsafe impl Send for MacVideoDecoder {}

/// A decoder for this stream.
pub fn decoder(config: &VideoConfig, prefer_hardware: bool) -> Result<Box<dyn VideoDecoder>, MediaError> {
    let (codec, atom) = codec_type(config.codec);
    if config.extra.is_empty() {
        return Err(MediaError::Unsupported("no configuration record (in-band parameters are not read yet)".into()));
    }
    if matches!(config.codec, VideoCodec::Vp9 | VideoCodec::Av1) {
        // SAFETY: a plain call with a codec constant; it does nothing when there is no such decoder.
        unsafe { VTRegisterSupplementalVideoDecoderIfAvailable(codec) };
    }
    let w = i32::try_from(config.coded_width).ok().filter(|v| *v > 0 && *v as usize <= MAX_SIDE);
    let h = i32::try_from(config.coded_height).ok().filter(|v| *v > 0 && *v as usize <= MAX_SIDE);
    let (Some(w), Some(h)) = (w, h) else {
        return Err(MediaError::Malformed("picture size out of range".into()));
    };
    let format = format_description(codec, atom, &config.extra, w, h)?;
    let out: Box<Mutex<Out>> = Box::default();
    let attempts: &[bool] = if prefer_hardware { &[true, false] } else { &[false] };
    let mut last = 0;
    for &hw in attempts {
        match create_session(&format, &out, hw) {
            Ok(session) => return Ok(Box::new(MacVideoDecoder { session, format, out, hardware: hw })),
            Err(status) => last = status,
        }
    }
    Err(MediaError::Unsupported(format!("VTDecompressionSessionCreate failed ({last})")))
}

fn cf_fail(what: &str) -> MediaError {
    MediaError::Device(format!("{what} failed"))
}

fn format_description(codec: u32, atom: &str, record: &[u8], w: i32, h: i32) -> Result<Cf, MediaError> {
    let atoms = new_dict().ok_or_else(|| cf_fail("dictionary"))?;
    let name = new_string(atom).ok_or_else(|| cf_fail("string"))?;
    let data = new_data(record).ok_or_else(|| cf_fail("data"))?;
    dict_set(&atoms, name.get(), data.get());
    let ext = new_dict().ok_or_else(|| cf_fail("dictionary"))?;
    // SAFETY: reading a framework constant (a CFStringRef the framework keeps alive).
    let key = unsafe { kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms };
    dict_set(&ext, key, atoms.get());
    let mut fd: CMFormatDescriptionRef = std::ptr::null();
    // SAFETY: `ext` is a live dictionary; `fd` is a valid out pointer; on success we own +1.
    let status = unsafe { CMVideoFormatDescriptionCreate(std::ptr::null(), codec, w, h, ext.get(), &mut fd) };
    if status != 0 {
        return Err(MediaError::Malformed(format!("configuration record refused ({status})")));
    }
    Cf::own(fd).ok_or_else(|| cf_fail("CMVideoFormatDescriptionCreate"))
}

fn create_session(format: &Cf, out: &Mutex<Out>, hardware: bool) -> Result<VTDecompressionSessionRef, OSStatus> {
    let spec = new_dict().ok_or(-1)?;
    // SAFETY: reading framework constants (CFStringRef / CFBooleanRef kept alive by the framework).
    unsafe {
        if hardware {
            dict_set(&spec, kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder, kCFBooleanTrue);
        } else {
            dict_set(&spec, kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder, kCFBooleanFalse);
        }
    }
    let attrs = new_dict().ok_or(-1)?;
    let pixel = new_i32(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange as i32).ok_or(-1)?;
    // SAFETY: reading a framework constant.
    dict_set(&attrs, unsafe { kCVPixelBufferPixelFormatTypeKey }, pixel.get());
    let record = VTDecompressionOutputCallbackRecord {
        decompression_output_callback: on_frame,
        decompression_output_ref_con: out as *const Mutex<Out> as *mut c_void,
    };
    let mut session: VTDecompressionSessionRef = std::ptr::null_mut();
    // SAFETY: every argument is a live object or a valid out pointer; the callback context
    // points at the boxed mutex, which the decoder keeps until after it invalidates the session.
    let status = unsafe {
        VTDecompressionSessionCreate(std::ptr::null(), format.get(), spec.get(), attrs.get(), &record, &mut session)
    };
    if status != 0 || session.is_null() {
        return Err(status);
    }
    Ok(session)
}

extern "C" fn on_frame(
    ref_con: *mut c_void,
    _source: *mut c_void,
    status: OSStatus,
    flags: u32,
    image: CVImageBufferRef,
    pts: CMTime,
    duration: CMTime,
) {
    if ref_con.is_null() {
        return;
    }
    // SAFETY: `ref_con` is the address of the decoder's boxed mutex, alive while the session is.
    let out = unsafe { &*(ref_con as *const Mutex<Out>) };
    let mut out = out.lock().unwrap_or_else(|p| p.into_inner());
    if status != 0 {
        out.error = Some(format!("frame refused ({status})"));
        return;
    }
    if image.is_null() || flags & kVTDecodeInfo_FrameDropped != 0 {
        return;
    }
    let pts = pts.to_micros().unwrap_or(0);
    let duration = duration.to_micros().unwrap_or(0).max(0);
    match copy_nv12(image, pts, duration) {
        Ok(frame) => {
            // Keep presentation order even if a frame comes early.
            let at = out.frames.iter().position(|f| f.pts > frame.pts).unwrap_or(out.frames.len());
            out.frames.insert(at, frame);
        }
        Err(e) => out.error = Some(e),
    }
}

fn matrix_of(image: CVImageBufferRef) -> ColorMatrix {
    // SAFETY: `image` is a live buffer during the callback; the attachment is not owned (Get
    // rule) and only compared; the constants are the framework's own.
    unsafe {
        let m = CVBufferGetAttachment(image, kCVImageBufferYCbCrMatrixKey, std::ptr::null_mut());
        if m.is_null() {
            return ColorMatrix::Bt709;
        }
        if CFEqual(m, kCVImageBufferYCbCrMatrix_ITU_R_601_4) != 0 {
            ColorMatrix::Bt601
        } else if CFEqual(m, kCVImageBufferYCbCrMatrix_ITU_R_2020) != 0 {
            ColorMatrix::Bt2020
        } else {
            ColorMatrix::Bt709
        }
    }
}

/// Copies the visible part of an NV12 pixel buffer out. Every size is checked against the
/// buffer's own plane sizes.
fn copy_nv12(image: CVImageBufferRef, pts: i64, duration: i64) -> Result<VideoFrame, String> {
    // SAFETY: `image` is a live pixel buffer for the duration of the callback.
    let fmt = unsafe { CVPixelBufferGetPixelFormatType(image) };
    let full_range = if fmt == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange {
        false
    } else if fmt == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange {
        true
    } else {
        return Err(format!("unexpected pixel format {fmt:#x}"));
    };
    let matrix = matrix_of(image);
    // SAFETY: as above; the lock is undone below on every path.
    if unsafe { CVPixelBufferLockBaseAddress(image, kCVPixelBufferLock_ReadOnly) } != 0 {
        return Err("could not lock the picture".into());
    }
    let result = copy_locked(image, pts, duration, matrix, full_range);
    // SAFETY: matches the successful lock above.
    unsafe { CVPixelBufferUnlockBaseAddress(image, kCVPixelBufferLock_ReadOnly) };
    result
}

fn copy_locked(image: CVImageBufferRef, pts: i64, duration: i64, matrix: ColorMatrix, full_range: bool) -> Result<VideoFrame, String> {
    // SAFETY: the buffer is live and locked; these calls only read its description.
    let (planes, yw, yh, cw, ch) = unsafe {
        (
            CVPixelBufferGetPlaneCount(image),
            CVPixelBufferGetWidthOfPlane(image, 0),
            CVPixelBufferGetHeightOfPlane(image, 0),
            CVPixelBufferGetWidthOfPlane(image, 1),
            CVPixelBufferGetHeightOfPlane(image, 1),
        )
    };
    if planes != 2 || yw == 0 || yh == 0 || yw > MAX_SIDE || yh > MAX_SIDE || cw < yw.div_ceil(2) || ch < yh.div_ceil(2) {
        return Err("unexpected picture layout".into());
    }
    // The visible rectangle, kept inside the buffer and on even coordinates.
    // SAFETY: reads the buffer's clean-aperture description.
    let clean = unsafe { CVImageBufferGetCleanRect(image) };
    let fit = |v: f64, max: usize| -> usize {
        if v.is_finite() && v > 0.0 {
            (v as usize).min(max)
        } else {
            0
        }
    };
    let x0 = fit(clean.x, yw) & !1;
    let y0 = fit(clean.y, yh) & !1;
    let mut w = fit(clean.width, yw - x0);
    let mut h = fit(clean.height, yh - y0);
    if w == 0 || h == 0 {
        w = yw - x0;
        h = yh - y0;
    }
    if w == 0 || h == 0 {
        return Err("empty picture".into());
    }
    let mut out_planes = Vec::with_capacity(2);
    // (plane, first row, rows, first byte, bytes per row)
    let uv_w = w.div_ceil(2) * 2;
    let parts = [(0usize, y0, h, x0, w), (1usize, y0 / 2, h.div_ceil(2), x0, uv_w)];
    for (plane, row0, rows, byte0, row_bytes) in parts {
        // SAFETY: the buffer is locked; these read its layout.
        let (base, stride, plane_h) = unsafe {
            (
                CVPixelBufferGetBaseAddressOfPlane(image, plane) as *const u8,
                CVPixelBufferGetBytesPerRowOfPlane(image, plane),
                CVPixelBufferGetHeightOfPlane(image, plane),
            )
        };
        if base.is_null() || byte0 + row_bytes > stride || row0 + rows > plane_h {
            return Err("picture plane smaller than its description".into());
        }
        let mut data = Vec::with_capacity(row_bytes * rows);
        for r in row0..row0 + rows {
            // SAFETY: row `r` < plane height and `byte0 + row_bytes` <= bytes per row, so the
            // slice lies inside the locked plane.
            let row = unsafe { std::slice::from_raw_parts(base.add(r * stride + byte0), row_bytes) };
            data.extend_from_slice(row);
        }
        out_planes.push(Plane { data, stride: row_bytes });
    }
    Ok(VideoFrame {
        pts,
        duration,
        width: w as u32,
        height: h as u32,
        format: PixelFormat::Nv12,
        matrix,
        full_range,
        planes: out_planes,
    })
}

impl MacVideoDecoder {
    fn take_error(&self) -> Result<(), MediaError> {
        let mut out = self.out.lock().unwrap_or_else(|p| p.into_inner());
        match out.error.take() {
            Some(e) => Err(MediaError::Decode(e)),
            None => Ok(()),
        }
    }

    fn sample_buffer(&self, sample: &Sample) -> Result<Cf, MediaError> {
        let len = sample.data.len();
        let mut block: CMBlockBufferRef = std::ptr::null_mut();
        // SAFETY: CoreMedia allocates its own block of `len` bytes (no memory of ours is
        // referenced); `block` is a valid out pointer.
        let status = unsafe {
            CMBlockBufferCreateWithMemoryBlock(
                std::ptr::null(),
                std::ptr::null_mut(),
                len,
                std::ptr::null(),
                std::ptr::null(),
                0,
                len,
                kCMBlockBufferAssureMemoryNowFlag,
                &mut block,
            )
        };
        let block = match Cf::own(block as CFTypeRef) {
            Some(b) if status == 0 => b,
            _ => return Err(MediaError::Device(format!("CMBlockBufferCreateWithMemoryBlock ({status})"))),
        };
        // SAFETY: copies `len` bytes from our slice into the block of exactly `len` bytes.
        let status = unsafe { CMBlockBufferReplaceDataBytes(sample.data.as_ptr() as *const c_void, block.get() as CMBlockBufferRef, 0, len) };
        if status != 0 {
            return Err(MediaError::Device(format!("CMBlockBufferReplaceDataBytes ({status})")));
        }
        let timing = CMSampleTimingInfo {
            duration: CMTime::micros(sample.duration.max(0)),
            presentation_time_stamp: CMTime::micros(sample.pts),
            decode_time_stamp: CMTime::micros(sample.dts),
        };
        let mut sb: CMSampleBufferRef = std::ptr::null_mut();
        // SAFETY: block and format are live; timing and size are single entries that live
        // across the call; the sample buffer retains the block.
        let status = unsafe {
            CMSampleBufferCreateReady(std::ptr::null(), block.get() as CMBlockBufferRef, self.format.get(), 1, 1, &timing, 1, &len, &mut sb)
        };
        match Cf::own(sb as CFTypeRef) {
            Some(s) if status == 0 => Ok(s),
            _ => Err(MediaError::Device(format!("CMSampleBufferCreateReady ({status})"))),
        }
    }

    fn drain(&mut self) {
        // SAFETY: the session is live until drop.
        unsafe {
            VTDecompressionSessionFinishDelayedFrames(self.session);
            VTDecompressionSessionWaitForAsynchronousFrames(self.session);
        }
    }
}

impl VideoDecoder for MacVideoDecoder {
    fn push(&mut self, sample: &Sample) -> Result<(), MediaError> {
        if sample.data.is_empty() {
            return Ok(());
        }
        let sb = self.sample_buffer(sample)?;
        let mut info = 0u32;
        // SAFETY: session and sample buffer are live; the frame context is unused (null).
        let status = unsafe {
            VTDecompressionSessionDecodeFrame(
                self.session,
                sb.get() as CMSampleBufferRef,
                kVTDecodeFrame_EnableTemporalProcessing,
                std::ptr::null_mut(),
                &mut info,
            )
        };
        if status != 0 {
            return Err(MediaError::Decode(format!("VTDecompressionSessionDecodeFrame ({status})")));
        }
        self.take_error()
    }

    fn pull(&mut self) -> Result<Option<VideoFrame>, MediaError> {
        self.take_error()?;
        let mut out = self.out.lock().unwrap_or_else(|p| p.into_inner());
        Ok(out.frames.pop_front())
    }

    fn finish(&mut self) -> Result<(), MediaError> {
        self.drain();
        self.take_error()
    }

    fn reset(&mut self) -> Result<(), MediaError> {
        self.drain();
        let mut out = self.out.lock().unwrap_or_else(|p| p.into_inner());
        out.frames.clear();
        out.error = None;
        Ok(())
    }

    fn hardware(&self) -> bool {
        self.hardware
    }
}

impl Drop for MacVideoDecoder {
    fn drop(&mut self) {
        // SAFETY: the session is live and ours; after invalidation no callback runs, so the
        // boxed `out` may be freed after this; the release drops our +1 reference.
        unsafe {
            VTDecompressionSessionWaitForAsynchronousFrames(self.session);
            VTDecompressionSessionInvalidate(self.session);
            CFRelease(self.session as CFTypeRef);
        }
    }
}

/// True if a session for this codec can be made now: H.264 and HEVC every supported Mac
/// decodes (in software at least); VP9 / AV1 only where the system reports a decoder.
pub fn supported(codec: VideoCodec) -> bool {
    let (ty, _) = codec_type(codec);
    match codec {
        VideoCodec::H264 | VideoCodec::Hevc => true,
        VideoCodec::Vp9 | VideoCodec::Av1 => {
            // SAFETY: plain calls with a codec constant.
            unsafe {
                VTRegisterSupplementalVideoDecoderIfAvailable(ty);
                VTIsHardwareDecodeSupported(ty) != 0
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cm_time_round_trips_and_never_overflows() {
        assert_eq!(CMTime::micros(1_234_567).to_micros(), Some(1_234_567));
        let big = CMTime { value: i64::MAX, timescale: 1, flags: kCMTimeFlags_Valid, epoch: 0 };
        assert_eq!(big.to_micros(), Some(i64::MAX));
        assert_eq!(CMTime::default().to_micros(), None);
    }

    #[test]
    fn garbage_configuration_gives_an_error_not_a_crash() {
        let config = VideoConfig {
            codec: VideoCodec::H264,
            extra: vec![0xff; 7],
            coded_width: 64,
            coded_height: 64,
            display_width: 64,
            display_height: 64,
            rotation: 0,
        };
        // Either refused at creation or at the first sample; never a panic.
        if let Ok(mut d) = decoder(&config, true) {
            let s = Sample { data: vec![0, 0, 0, 2, 0x65, 0x88], pts: 0, dts: 0, duration: 40_000, keyframe: true };
            let _ = d.push(&s);
            let _ = d.finish();
            while let Ok(Some(_)) = d.pull() {}
        }
    }
}
