//! Hand-written bindings to the few CoreFoundation, CoreMedia, CoreVideo, VideoToolbox and
//! AudioToolbox calls the backend uses. Every object is an opaque pointer; `Cf` owns one
//! reference and releases it on drop.
//!
//! Signatures follow Apple's headers (CFBase.h, CMTime.h, CMFormatDescription.h,
//! CMSampleBuffer.h, CMBlockBuffer.h, CVPixelBuffer.h, VTDecompressionSession.h,
//! AudioConverter.h, AudioQueue.h, CoreAudioBaseTypes.h). Not checkable on Windows: see the
//! report of round 6 (MAC) for the ones to check first on a Mac.

#![allow(non_upper_case_globals, non_snake_case, dead_code)]

use std::os::raw::{c_char, c_void};

pub type OSStatus = i32;
pub type Boolean = u8;
pub type CFIndex = isize;
pub type CFTypeRef = *const c_void;
pub type CFAllocatorRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFDictionaryRef = *const c_void;
pub type CFMutableDictionaryRef = *mut c_void;
pub type CFNumberRef = *const c_void;
pub type CFDataRef = *const c_void;
pub type CFBooleanRef = *const c_void;
pub type CMFormatDescriptionRef = *const c_void;
pub type CMBlockBufferRef = *mut c_void;
pub type CMSampleBufferRef = *mut c_void;
pub type CVImageBufferRef = *mut c_void;
pub type CVPixelBufferRef = *mut c_void;
pub type VTDecompressionSessionRef = *mut c_void;
pub type AudioConverterRef = *mut c_void;
pub type AudioQueueRef = *mut c_void;
pub type AudioQueueBufferRef = *mut AudioQueueBuffer;

/// Opaque static the linker gives us an address for (the dictionary callback tables).
#[repr(C)]
pub struct OpaqueStatic {
    _private: [u8; 0],
}

pub const kCFNumberSInt32Type: CFIndex = 3;
pub const kCFStringEncodingUTF8: u32 = 0x0800_0100;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub static kCFTypeDictionaryKeyCallBacks: OpaqueStatic;
    pub static kCFTypeDictionaryValueCallBacks: OpaqueStatic;
    pub static kCFBooleanTrue: CFBooleanRef;
    pub static kCFBooleanFalse: CFBooleanRef;
    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> Boolean;
    pub fn CFDictionaryCreateMutable(
        allocator: CFAllocatorRef,
        capacity: CFIndex,
        key_callbacks: *const OpaqueStatic,
        value_callbacks: *const OpaqueStatic,
    ) -> CFMutableDictionaryRef;
    pub fn CFDictionarySetValue(dict: CFMutableDictionaryRef, key: *const c_void, value: *const c_void);
    pub fn CFNumberCreate(allocator: CFAllocatorRef, the_type: CFIndex, value_ptr: *const c_void) -> CFNumberRef;
    pub fn CFDataCreate(allocator: CFAllocatorRef, bytes: *const u8, length: CFIndex) -> CFDataRef;
    pub fn CFStringCreateWithCString(allocator: CFAllocatorRef, c_str: *const c_char, encoding: u32) -> CFStringRef;
}

// ---- CoreMedia -------------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CMTime {
    pub value: i64,
    pub timescale: i32,
    pub flags: u32,
    pub epoch: i64,
}

pub const kCMTimeFlags_Valid: u32 = 1;

impl CMTime {
    /// A time in microseconds.
    pub fn micros(us: i64) -> CMTime {
        CMTime { value: us, timescale: 1_000_000, flags: kCMTimeFlags_Valid, epoch: 0 }
    }
    /// Back to microseconds, without overflow; `None` when the time is not valid.
    pub fn to_micros(&self) -> Option<i64> {
        if self.flags & kCMTimeFlags_Valid == 0 || self.timescale <= 0 {
            return None;
        }
        let v = (self.value as i128) * 1_000_000 / (self.timescale as i128);
        Some(v.clamp(i64::MIN as i128, i64::MAX as i128) as i64)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CMSampleTimingInfo {
    pub duration: CMTime,
    pub presentation_time_stamp: CMTime,
    pub decode_time_stamp: CMTime,
}

pub const kCMBlockBufferAssureMemoryNowFlag: u32 = 1 << 0;

pub const kCMVideoCodecType_H264: u32 = u32::from_be_bytes(*b"avc1");
pub const kCMVideoCodecType_HEVC: u32 = u32::from_be_bytes(*b"hvc1");
pub const kCMVideoCodecType_VP9: u32 = u32::from_be_bytes(*b"vp09");
pub const kCMVideoCodecType_AV1: u32 = u32::from_be_bytes(*b"av01");

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    pub static kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms: CFStringRef;
    pub fn CMVideoFormatDescriptionCreate(
        allocator: CFAllocatorRef,
        codec_type: u32,
        width: i32,
        height: i32,
        extensions: CFDictionaryRef,
        format_description_out: *mut CMFormatDescriptionRef,
    ) -> OSStatus;
    pub fn CMBlockBufferCreateWithMemoryBlock(
        structure_allocator: CFAllocatorRef,
        memory_block: *mut c_void,
        block_length: usize,
        block_allocator: CFAllocatorRef,
        custom_block_source: *const c_void,
        offset_to_data: usize,
        data_length: usize,
        flags: u32,
        block_buffer_out: *mut CMBlockBufferRef,
    ) -> OSStatus;
    pub fn CMBlockBufferReplaceDataBytes(
        source_bytes: *const c_void,
        destination_buffer: CMBlockBufferRef,
        offset_into_destination: usize,
        data_length: usize,
    ) -> OSStatus;
    pub fn CMSampleBufferCreateReady(
        allocator: CFAllocatorRef,
        data_buffer: CMBlockBufferRef,
        format_description: CMFormatDescriptionRef,
        num_samples: CFIndex,
        num_sample_timing_entries: CFIndex,
        sample_timing_array: *const CMSampleTimingInfo,
        num_sample_size_entries: CFIndex,
        sample_size_array: *const usize,
        sample_buffer_out: *mut CMSampleBufferRef,
    ) -> OSStatus;
}

// ---- CoreVideo -------------------------------------------------------------------------------

pub const kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange: u32 = u32::from_be_bytes(*b"420v");
pub const kCVPixelFormatType_420YpCbCr8BiPlanarFullRange: u32 = u32::from_be_bytes(*b"420f");
pub const kCVPixelBufferLock_ReadOnly: u64 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CGRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    pub static kCVPixelBufferPixelFormatTypeKey: CFStringRef;
    pub static kCVImageBufferYCbCrMatrixKey: CFStringRef;
    pub static kCVImageBufferYCbCrMatrix_ITU_R_709_2: CFStringRef;
    pub static kCVImageBufferYCbCrMatrix_ITU_R_601_4: CFStringRef;
    pub static kCVImageBufferYCbCrMatrix_ITU_R_2020: CFStringRef;
    pub fn CVBufferGetAttachment(buffer: CVImageBufferRef, key: CFStringRef, attachment_mode: *mut u32) -> CFTypeRef;
    pub fn CVImageBufferGetCleanRect(image_buffer: CVImageBufferRef) -> CGRect;
    pub fn CVPixelBufferGetPixelFormatType(pixel_buffer: CVPixelBufferRef) -> u32;
    pub fn CVPixelBufferLockBaseAddress(pixel_buffer: CVPixelBufferRef, lock_flags: u64) -> i32;
    pub fn CVPixelBufferUnlockBaseAddress(pixel_buffer: CVPixelBufferRef, unlock_flags: u64) -> i32;
    pub fn CVPixelBufferGetPlaneCount(pixel_buffer: CVPixelBufferRef) -> usize;
    pub fn CVPixelBufferGetWidthOfPlane(pixel_buffer: CVPixelBufferRef, plane: usize) -> usize;
    pub fn CVPixelBufferGetHeightOfPlane(pixel_buffer: CVPixelBufferRef, plane: usize) -> usize;
    pub fn CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer: CVPixelBufferRef, plane: usize) -> usize;
    pub fn CVPixelBufferGetBaseAddressOfPlane(pixel_buffer: CVPixelBufferRef, plane: usize) -> *mut c_void;
}

// ---- VideoToolbox ----------------------------------------------------------------------------

pub type VTDecompressionOutputCallback = extern "C" fn(
    decompression_output_ref_con: *mut c_void,
    source_frame_ref_con: *mut c_void,
    status: OSStatus,
    info_flags: u32,
    image_buffer: CVImageBufferRef,
    presentation_time_stamp: CMTime,
    presentation_duration: CMTime,
);

#[repr(C)]
pub struct VTDecompressionOutputCallbackRecord {
    pub decompression_output_callback: VTDecompressionOutputCallback,
    pub decompression_output_ref_con: *mut c_void,
}

pub const kVTDecodeFrame_EnableTemporalProcessing: u32 = 1 << 3;
pub const kVTDecodeInfo_FrameDropped: u32 = 1 << 1;

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    pub static kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: CFStringRef;
    pub static kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: CFStringRef;
    pub fn VTDecompressionSessionCreate(
        allocator: CFAllocatorRef,
        video_format_description: CMFormatDescriptionRef,
        video_decoder_specification: CFDictionaryRef,
        destination_image_buffer_attributes: CFDictionaryRef,
        output_callback: *const VTDecompressionOutputCallbackRecord,
        decompression_session_out: *mut VTDecompressionSessionRef,
    ) -> OSStatus;
    pub fn VTDecompressionSessionDecodeFrame(
        session: VTDecompressionSessionRef,
        sample_buffer: CMSampleBufferRef,
        decode_flags: u32,
        source_frame_ref_con: *mut c_void,
        info_flags_out: *mut u32,
    ) -> OSStatus;
    pub fn VTDecompressionSessionFinishDelayedFrames(session: VTDecompressionSessionRef) -> OSStatus;
    pub fn VTDecompressionSessionWaitForAsynchronousFrames(session: VTDecompressionSessionRef) -> OSStatus;
    pub fn VTDecompressionSessionInvalidate(session: VTDecompressionSessionRef);
    pub fn VTIsHardwareDecodeSupported(codec_type: u32) -> Boolean;
    pub fn VTRegisterSupplementalVideoDecoderIfAvailable(codec_type: u32);
}

// ---- AudioToolbox ----------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AudioStreamBasicDescription {
    pub sample_rate: f64,
    pub format_id: u32,
    pub format_flags: u32,
    pub bytes_per_packet: u32,
    pub frames_per_packet: u32,
    pub bytes_per_frame: u32,
    pub channels_per_frame: u32,
    pub bits_per_channel: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AudioBuffer {
    pub number_channels: u32,
    pub data_byte_size: u32,
    pub data: *mut c_void,
}

/// An `AudioBufferList` with room for exactly one buffer (interleaved sound needs no more).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AudioBufferList1 {
    pub number_buffers: u32,
    pub buffers: [AudioBuffer; 1],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AudioStreamPacketDescription {
    pub start_offset: i64,
    pub variable_frames_in_packet: u32,
    pub data_byte_size: u32,
}

pub const kAudioFormatLinearPCM: u32 = u32::from_be_bytes(*b"lpcm");
pub const kAudioFormatMPEG4AAC: u32 = u32::from_be_bytes(*b"aac ");
pub const kAudioFormatFlagIsFloat: u32 = 1 << 0;
pub const kAudioFormatFlagIsPacked: u32 = 1 << 3;
pub const kAudioConverterDecompressionMagicCookie: u32 = u32::from_be_bytes(*b"dmgc");

pub type AudioConverterComplexInputDataProc = extern "C" fn(
    converter: AudioConverterRef,
    io_number_data_packets: *mut u32,
    io_data: *mut AudioBufferList1,
    out_data_packet_description: *mut *mut AudioStreamPacketDescription,
    in_user_data: *mut c_void,
) -> OSStatus;

#[repr(C)]
pub struct AudioQueueBuffer {
    pub audio_data_bytes_capacity: u32,
    pub audio_data: *mut c_void,
    pub audio_data_byte_size: u32,
    pub user_data: *mut c_void,
    pub packet_description_capacity: u32,
    pub packet_descriptions: *mut AudioStreamPacketDescription,
    pub packet_description_count: u32,
}

pub type AudioQueueOutputCallback = extern "C" fn(in_user_data: *mut c_void, aq: AudioQueueRef, buffer: AudioQueueBufferRef);

pub const kAudioQueueParam_Volume: u32 = 1;

#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    pub fn AudioConverterNew(
        source_format: *const AudioStreamBasicDescription,
        destination_format: *const AudioStreamBasicDescription,
        out_audio_converter: *mut AudioConverterRef,
    ) -> OSStatus;
    pub fn AudioConverterDispose(converter: AudioConverterRef) -> OSStatus;
    pub fn AudioConverterReset(converter: AudioConverterRef) -> OSStatus;
    pub fn AudioConverterSetProperty(
        converter: AudioConverterRef,
        property_id: u32,
        property_data_size: u32,
        property_data: *const c_void,
    ) -> OSStatus;
    pub fn AudioConverterFillComplexBuffer(
        converter: AudioConverterRef,
        input_data_proc: AudioConverterComplexInputDataProc,
        input_data_proc_user_data: *mut c_void,
        io_output_data_packet_size: *mut u32,
        out_output_data: *mut AudioBufferList1,
        out_packet_description: *mut AudioStreamPacketDescription,
    ) -> OSStatus;

    pub fn AudioQueueNewOutput(
        format: *const AudioStreamBasicDescription,
        callback: AudioQueueOutputCallback,
        user_data: *mut c_void,
        callback_run_loop: *const c_void,
        callback_run_loop_mode: CFStringRef,
        flags: u32,
        out_aq: *mut AudioQueueRef,
    ) -> OSStatus;
    pub fn AudioQueueAllocateBuffer(aq: AudioQueueRef, buffer_byte_size: u32, out_buffer: *mut AudioQueueBufferRef) -> OSStatus;
    pub fn AudioQueueEnqueueBuffer(
        aq: AudioQueueRef,
        buffer: AudioQueueBufferRef,
        num_packet_descs: u32,
        packet_descs: *const AudioStreamPacketDescription,
    ) -> OSStatus;
    pub fn AudioQueueStart(aq: AudioQueueRef, start_time: *const c_void) -> OSStatus;
    pub fn AudioQueuePause(aq: AudioQueueRef) -> OSStatus;
    pub fn AudioQueueDispose(aq: AudioQueueRef, immediate: Boolean) -> OSStatus;
    pub fn AudioQueueSetParameter(aq: AudioQueueRef, param_id: u32, value: f32) -> OSStatus;
}

/// One owned CoreFoundation reference, released on drop.
pub struct Cf(CFTypeRef);

impl Cf {
    /// Takes ownership of a +1 reference (from a Create/Copy call); `None` for null.
    pub fn own(p: CFTypeRef) -> Option<Cf> {
        if p.is_null() {
            None
        } else {
            Some(Cf(p))
        }
    }
    pub fn get(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        // SAFETY: `Cf` holds exactly one non-null reference it owns (see `own`).
        unsafe { CFRelease(self.0) }
    }
}

// SAFETY: CoreFoundation's reference counting is thread-safe and the objects we hold
// (dictionaries, numbers, data, format descriptions) are immutable once built.
unsafe impl Send for Cf {}

/// A new mutable dictionary with CF-type keys and values.
pub fn new_dict() -> Option<Cf> {
    // SAFETY: the callback tables are the framework's own statics; we pass their addresses.
    Cf::own(unsafe {
        CFDictionaryCreateMutable(std::ptr::null(), 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks)
    })
}

/// Sets `key` to `value` in a dictionary made by `new_dict` (the dictionary retains both).
pub fn dict_set(dict: &Cf, key: CFTypeRef, value: CFTypeRef) {
    // SAFETY: `dict` is a live mutable dictionary from `new_dict`; key and value are live CF
    // objects the caller holds; the dictionary retains them.
    unsafe { CFDictionarySetValue(dict.get() as CFMutableDictionaryRef, key, value) }
}

pub fn new_i32(v: i32) -> Option<Cf> {
    // SAFETY: `v` lives across the call and matches kCFNumberSInt32Type.
    Cf::own(unsafe { CFNumberCreate(std::ptr::null(), kCFNumberSInt32Type, &v as *const i32 as *const c_void) })
}

pub fn new_data(bytes: &[u8]) -> Option<Cf> {
    let len = CFIndex::try_from(bytes.len()).ok()?;
    // SAFETY: the slice is valid for `len` bytes; CFDataCreate copies them.
    Cf::own(unsafe { CFDataCreate(std::ptr::null(), bytes.as_ptr(), len) })
}

/// A CFString from a short ASCII name (`name` must not contain a NUL byte).
pub fn new_string(name: &str) -> Option<Cf> {
    let c = std::ffi::CString::new(name).ok()?;
    // SAFETY: `c` is a NUL-terminated UTF-8 string that lives across the call (copied).
    Cf::own(unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), kCFStringEncodingUTF8) })
}
