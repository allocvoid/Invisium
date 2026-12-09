//! The operating system's sound device: an AudioQueue output on the default device, 32-bit
//! float interleaved stereo at 48 kHz (the queue converts to the device).
//!
//! `write` puts samples in a bounded queue (about a second); the AudioQueue's own thread calls
//! back for each finished buffer, which counts that buffer's real frames as played and refills
//! it (with silence where the queue ran dry; silence is never counted).

use std::collections::VecDeque;
use std::os::raw::c_void;
use std::sync::Mutex;

use super::ffi::*;
use crate::api::{AudioSink, MediaError};

const RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
/// Frames per device buffer (about 21 ms) and the number of buffers in flight.
const BUFFER_FRAMES: usize = 1024;
const BUFFERS: usize = 3;
/// The most frames `write` queues (one second).
const QUEUE_FRAMES: usize = RATE as usize;

#[derive(Default)]
struct Shared {
    /// Interleaved samples waiting for the device.
    queue: VecDeque<f32>,
    /// Real (not silence) frames in each buffer the device holds, in the order they were given.
    in_flight: VecDeque<usize>,
    played: u64,
    error: Option<String>,
}

struct MacSink {
    aq: AudioQueueRef,
    /// Boxed so its address (the callback's context) never moves; freed after the queue.
    shared: Box<Mutex<Shared>>,
}

// SAFETY: the queue handle is used only through `&mut self` / `&self` calls that AudioQueue
// allows from any thread; the callback reaches `shared` only through its mutex.
unsafe impl Send for MacSink {}

/// Fills one buffer from the queue and gives it to the device. Called with the lock held.
fn refill(shared: &mut Shared, aq: AudioQueueRef, buffer: AudioQueueBufferRef) {
    if buffer.is_null() {
        return;
    }
    // SAFETY: `buffer` is one of the queue's own buffers, handed to us by AudioQueue (or just
    // allocated); its data pointer is valid for `audio_data_bytes_capacity` bytes.
    let buf = unsafe { &mut *buffer };
    let room = (buf.audio_data_bytes_capacity as usize / 4).min(BUFFER_FRAMES * CHANNELS as usize);
    if buf.audio_data.is_null() || room == 0 {
        return;
    }
    // SAFETY: as above; f32 alignment holds for AudioQueue's allocations.
    let out = unsafe { std::slice::from_raw_parts_mut(buf.audio_data as *mut f32, room) };
    let real = shared.queue.len().min(room) / CHANNELS as usize * CHANNELS as usize;
    for (o, s) in out.iter_mut().zip(shared.queue.drain(..real)) {
        *o = s;
    }
    for o in &mut out[real..] {
        *o = 0.0;
    }
    buf.audio_data_byte_size = (room * 4) as u32;
    // SAFETY: the queue and buffer are live; no packet descriptions for linear PCM.
    let status = unsafe { AudioQueueEnqueueBuffer(aq, buffer, 0, std::ptr::null()) };
    if status != 0 {
        shared.error = Some(format!("AudioQueueEnqueueBuffer ({status})"));
        return;
    }
    shared.in_flight.push_back(real / CHANNELS as usize);
}

extern "C" fn on_buffer_done(user: *mut c_void, aq: AudioQueueRef, buffer: AudioQueueBufferRef) {
    if user.is_null() {
        return;
    }
    // SAFETY: `user` is the sink's boxed mutex, which outlives the queue (disposed first).
    let shared = unsafe { &*(user as *const Mutex<Shared>) };
    let mut shared = shared.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(done) = shared.in_flight.pop_front() {
        shared.played += done as u64;
    }
    refill(&mut shared, aq, buffer);
}

fn device(what: &str, status: OSStatus) -> MediaError {
    MediaError::Device(format!("{what} ({status})"))
}

/// The default output device.
pub fn open() -> Result<Box<dyn AudioSink>, MediaError> {
    let bytes = 4 * CHANNELS as u32;
    let format = AudioStreamBasicDescription {
        sample_rate: RATE as f64,
        format_id: kAudioFormatLinearPCM,
        format_flags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
        bytes_per_packet: bytes,
        frames_per_packet: 1,
        bytes_per_frame: bytes,
        channels_per_frame: CHANNELS as u32,
        bits_per_channel: 32,
        reserved: 0,
    };
    let shared: Box<Mutex<Shared>> = Box::default();
    let mut aq: AudioQueueRef = std::ptr::null_mut();
    // SAFETY: the format lives across the call; the context is the boxed mutex, kept by the
    // sink until after the queue is disposed; null run loop = the queue's own thread.
    let status = unsafe {
        AudioQueueNewOutput(&format, on_buffer_done, &*shared as *const Mutex<Shared> as *mut c_void, std::ptr::null(), std::ptr::null(), 0, &mut aq)
    };
    if status != 0 || aq.is_null() {
        return Err(device("AudioQueueNewOutput", status));
    }
    let sink = MacSink { aq, shared };
    {
        let mut guard = sink.shared.lock().unwrap_or_else(|p| p.into_inner());
        for _ in 0..BUFFERS {
            let mut buffer: AudioQueueBufferRef = std::ptr::null_mut();
            // SAFETY: the queue is live; `buffer` is a valid out pointer.
            let status = unsafe { AudioQueueAllocateBuffer(aq, (BUFFER_FRAMES * bytes as usize) as u32, &mut buffer) };
            if status != 0 || buffer.is_null() {
                return Err(device("AudioQueueAllocateBuffer", status));
            }
            refill(&mut guard, aq, buffer);
        }
        if let Some(e) = guard.error.take() {
            return Err(MediaError::Device(e));
        }
    }
    Ok(Box::new(sink))
}

impl MacSink {
    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl AudioSink for MacSink {
    fn format(&self) -> (u32, u16) {
        (RATE, CHANNELS)
    }

    fn write(&mut self, samples: &[f32]) -> Result<usize, MediaError> {
        let mut shared = self.lock();
        if let Some(e) = shared.error.take() {
            return Err(MediaError::Device(e));
        }
        let ch = CHANNELS as usize;
        let free = QUEUE_FRAMES.saturating_sub(shared.queue.len() / ch);
        let frames = (samples.len() / ch).min(free);
        shared.queue.extend(&samples[..frames * ch]);
        Ok(frames)
    }

    fn played_frames(&self) -> u64 {
        self.lock().played
    }

    fn start(&mut self) -> Result<(), MediaError> {
        // SAFETY: the queue is live; null start time = now.
        let status = unsafe { AudioQueueStart(self.aq, std::ptr::null()) };
        if status != 0 {
            return Err(device("AudioQueueStart", status));
        }
        Ok(())
    }

    fn pause(&mut self) -> Result<(), MediaError> {
        // SAFETY: the queue is live.
        let status = unsafe { AudioQueuePause(self.aq) };
        if status != 0 {
            return Err(device("AudioQueuePause", status));
        }
        Ok(())
    }

    fn reset(&mut self) -> Result<(), MediaError> {
        // The buffers already with the device (at most about 60 ms) play out; their frames
        // no longer count, so the played count starts again from zero now.
        let mut shared = self.lock();
        shared.queue.clear();
        shared.played = 0;
        for f in shared.in_flight.iter_mut() {
            *f = 0;
        }
        Ok(())
    }

    fn set_volume(&mut self, volume: f32) {
        let v = if volume.is_finite() { volume.clamp(0.0, 1.0) } else { 0.0 };
        // SAFETY: the queue is live; a plain parameter set.
        unsafe { AudioQueueSetParameter(self.aq, kAudioQueueParam_Volume, v) };
    }
}

impl Drop for MacSink {
    fn drop(&mut self) {
        // SAFETY: immediate disposal is synchronous: no callback runs after it returns, so
        // the boxed `shared` may be freed afterwards. The queue frees its own buffers.
        unsafe { AudioQueueDispose(self.aq, 1) };
    }
}
