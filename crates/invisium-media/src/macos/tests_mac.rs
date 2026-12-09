//! Round trip through the system's own encoder (mirrors the Windows decoder tests): a flat
//! grey picture encoded to H.264 with VTCompressionSession, decoded by our decoder.
//! Only builds and runs on a Mac; skips with a reason when the machine has no encoder.

#![allow(non_snake_case)]

use std::os::raw::c_void;
use std::sync::Mutex;

use super::ffi::*;
use crate::api::{PixelFormat, Sample, VideoCodec, VideoConfig};

type EncodeCallback = extern "C" fn(*mut c_void, *mut c_void, OSStatus, u32, CMSampleBufferRef);

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    fn VTCompressionSessionCreate(
        allocator: CFAllocatorRef,
        width: i32,
        height: i32,
        codec_type: u32,
        encoder_specification: CFDictionaryRef,
        source_image_buffer_attributes: CFDictionaryRef,
        compressed_data_allocator: CFAllocatorRef,
        output_callback: EncodeCallback,
        output_callback_ref_con: *mut c_void,
        compression_session_out: *mut *mut c_void,
    ) -> OSStatus;
    fn VTCompressionSessionEncodeFrame(
        session: *mut c_void,
        image_buffer: CVImageBufferRef,
        pts: CMTime,
        duration: CMTime,
        frame_properties: CFDictionaryRef,
        source_frame_ref_con: *mut c_void,
        info_flags_out: *mut u32,
    ) -> OSStatus;
    fn VTCompressionSessionCompleteFrames(session: *mut c_void, until: CMTime) -> OSStatus;
    fn VTCompressionSessionInvalidate(session: *mut c_void);
}

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    fn CVPixelBufferCreate(allocator: CFAllocatorRef, width: usize, height: usize, format: u32, attrs: CFDictionaryRef, out: *mut CVPixelBufferRef) -> i32;
}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMSampleBufferGetDataBuffer(sb: CMSampleBufferRef) -> CMBlockBufferRef;
    fn CMSampleBufferGetPresentationTimeStamp(sb: CMSampleBufferRef) -> CMTime;
    fn CMSampleBufferGetDecodeTimeStamp(sb: CMSampleBufferRef) -> CMTime;
    fn CMSampleBufferGetFormatDescription(sb: CMSampleBufferRef) -> CMFormatDescriptionRef;
    fn CMBlockBufferGetDataLength(bb: CMBlockBufferRef) -> usize;
    fn CMBlockBufferCopyDataBytes(bb: CMBlockBufferRef, offset: usize, len: usize, dest: *mut c_void) -> OSStatus;
    fn CMFormatDescriptionGetExtension(desc: CMFormatDescriptionRef, key: CFStringRef) -> CFTypeRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFDictionaryGetValue(dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
    fn CFDataGetLength(data: CFDataRef) -> CFIndex;
    fn CFDataGetBytePtr(data: CFDataRef) -> *const u8;
}

#[derive(Default)]
struct Encoded {
    samples: Vec<(Vec<u8>, i64, i64)>,
    avcc: Vec<u8>,
}

extern "C" fn on_encoded(ref_con: *mut c_void, _f: *mut c_void, status: OSStatus, _flags: u32, sb: CMSampleBufferRef) {
    if ref_con.is_null() || status != 0 || sb.is_null() {
        return;
    }
    // SAFETY: `ref_con` is the test's mutex, alive until the session is invalidated; `sb` is
    // live during the callback; every pointer read below comes from it and is bounds-checked.
    unsafe {
        let enc = &*(ref_con as *const Mutex<Encoded>);
        let mut enc = enc.lock().unwrap_or_else(|p| p.into_inner());
        let bb = CMSampleBufferGetDataBuffer(sb);
        if bb.is_null() {
            return;
        }
        let len = CMBlockBufferGetDataLength(bb);
        let mut data = vec![0u8; len];
        if CMBlockBufferCopyDataBytes(bb, 0, len, data.as_mut_ptr() as *mut c_void) == 0 {
            let pts = CMSampleBufferGetPresentationTimeStamp(sb).to_micros().unwrap_or(0);
            let dts = CMSampleBufferGetDecodeTimeStamp(sb).to_micros().unwrap_or(pts);
            enc.samples.push((data, pts, dts));
        }
        if enc.avcc.is_empty() {
            let fd = CMSampleBufferGetFormatDescription(sb);
            let atoms = CMFormatDescriptionGetExtension(fd, kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms);
            let Some(key) = new_string("avcC") else { return };
            if !atoms.is_null() {
                let d = CFDictionaryGetValue(atoms, key.get());
                if !d.is_null() {
                    let n = CFDataGetLength(d).max(0) as usize;
                    enc.avcc = std::slice::from_raw_parts(CFDataGetBytePtr(d), n).to_vec();
                }
            }
        }
    }
}

#[test]
fn flat_grey_h264_from_the_system_encoder_decodes_back_to_grey() {
    const W: usize = 128;
    const H: usize = 96;
    const FRAMES: i64 = 10;
    let enc: Box<Mutex<Encoded>> = Box::default();
    let mut session: *mut c_void = std::ptr::null_mut();
    // SAFETY: test-only calls with live arguments; the context outlives the session.
    let status = unsafe {
        VTCompressionSessionCreate(
            std::ptr::null(),
            W as i32,
            H as i32,
            kCMVideoCodecType_H264,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            on_encoded,
            &*enc as *const Mutex<Encoded> as *mut c_void,
            &mut session,
        )
    };
    if status != 0 || session.is_null() {
        println!("skipped: no H.264 encoder ({status})");
        return;
    }
    for i in 0..FRAMES {
        let mut pb: CVPixelBufferRef = std::ptr::null_mut();
        // SAFETY: test-only; the buffer is filled while locked and released after encoding.
        unsafe {
            assert_eq!(CVPixelBufferCreate(std::ptr::null(), W, H, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, std::ptr::null(), &mut pb), 0);
            CVPixelBufferLockBaseAddress(pb, 0);
            for (plane, value) in [(0usize, 126u8), (1usize, 128u8)] {
                let base = CVPixelBufferGetBaseAddressOfPlane(pb, plane) as *mut u8;
                let size = CVPixelBufferGetBytesPerRowOfPlane(pb, plane) * CVPixelBufferGetHeightOfPlane(pb, plane);
                std::ptr::write_bytes(base, value, size);
            }
            CVPixelBufferUnlockBaseAddress(pb, 0);
            let t = CMTime::micros(i * 40_000);
            assert_eq!(VTCompressionSessionEncodeFrame(session, pb, t, CMTime::micros(40_000), std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut()), 0);
            CFRelease(pb as CFTypeRef);
        }
    }
    // SAFETY: test-only; flushes, then stops the session (no callbacks after this).
    unsafe {
        VTCompressionSessionCompleteFrames(session, CMTime::default());
        VTCompressionSessionInvalidate(session);
        CFRelease(session as CFTypeRef);
    }
    let enc = enc.into_inner().unwrap();
    assert!(!enc.avcc.is_empty(), "encoder gave no avcC");
    let config = VideoConfig {
        codec: VideoCodec::H264,
        extra: enc.avcc.clone(),
        coded_width: W as u32,
        coded_height: H as u32,
        display_width: W as u32,
        display_height: H as u32,
        rotation: 0,
    };
    let mut d = super::video::decoder(&config, true).expect("decoder");
    println!("hardware: {}", d.hardware());
    for (i, (data, pts, dts)) in enc.samples.iter().enumerate() {
        d.push(&Sample { data: data.clone(), pts: *pts, dts: *dts, duration: 40_000, keyframe: i == 0 }).unwrap();
    }
    d.finish().unwrap();
    let mut frames = Vec::new();
    while let Some(f) = d.pull().unwrap() {
        frames.push(f);
    }
    assert_eq!(frames.len(), enc.samples.len());
    assert!(frames.windows(2).all(|w| w[0].pts < w[1].pts), "times in order");
    let f = &frames[frames.len() / 2];
    assert_eq!((f.width, f.height, f.format), (W as u32, H as u32, PixelFormat::Nv12));
    let y = f.planes[0].data[f.planes[0].stride * (H / 2) + W / 2];
    assert!((y as i32 - 126).abs() <= 4, "grey came back as {y}");
}
