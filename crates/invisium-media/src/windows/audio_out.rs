//! The operating system's sound device: WASAPI shared mode on the default render device.
//!
//! One device thread of our own owns every COM object (it starts COM for itself). The sink
//! the player holds only shares a bounded, mutex-guarded queue of samples, an atomic played
//! count and a command channel with that thread, so it is `Send` without any claim about COM
//! objects crossing threads. The device takes 32-bit float samples in its mix format; when the
//! mix format is not float, we ask for float at the same rate and channels and let the audio
//! engine convert (`AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM`). The played count comes from
//! `IAudioClock`, so it counts what reached the loudspeaker. Volume scales the samples as they
//! are copied into the device buffer (this stream only, never the system's volume).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioClient, IAudioClock, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
};
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use crate::api::{AudioSink, MediaError};

/// How much sound the queue between `write` and the device holds, in milliseconds.
const QUEUE_MS: u64 = 1000;
/// The device buffer asked for, in 100-ns units (100 ms).
const DEVICE_BUFFER_HNS: i64 = 1_000_000;
/// How long the device thread sleeps at most between looks at its commands (milliseconds).
const WAKE_MS: u32 = 10;
/// How long `open` and the commands wait for the device thread.
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(2);
/// Bounds on what we accept from the device's mix format.
const MAX_CHANNELS: u16 = 32;
const MAX_RATE: u32 = 768_000;

type CommandSender = Sender<(Command, Sender<Result<(), MediaError>>)>;
type CommandReceiver = Receiver<(Command, Sender<Result<(), MediaError>>)>;

/// The default output device.
pub fn open() -> Result<Box<dyn AudioSink>, MediaError> {
    let shared = Arc::new(Shared {
        state: Mutex::new(State { queue: VecDeque::new(), cap_samples: 0, volume: 1.0, error: None }),
        played: AtomicU64::new(0),
        dead: AtomicBool::new(false),
    });
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(u32, u16), MediaError>>();
    let thread_shared = Arc::clone(&shared);
    let handle = std::thread::Builder::new()
        .name("invisium-audio-out".into())
        .spawn(move || device_thread(thread_shared, cmd_rx, ready_tx))
        .map_err(|e| MediaError::Device(format!("cannot start the sound thread: {e}")))?;
    let (rate, channels) = match ready_rx.recv_timeout(OPEN_TIMEOUT) {
        Ok(Ok(format)) => format,
        Ok(Err(e)) => {
            let _ = handle.join();
            return Err(e);
        }
        Err(_) => {
            // The thread is stuck or gone; dropping the command sender makes it quit if it
            // ever comes back. Do not wait for it.
            return Err(MediaError::Device("the sound device did not open in time".into()));
        }
    };
    Ok(Box::new(WasapiSink { shared, commands: Some(cmd_tx), thread: Some(handle), rate, channels }))
}

/// What the sink and the device thread share.
struct Shared {
    state: Mutex<State>,
    /// Frames that reached the loudspeaker since the last reset (from `IAudioClock`).
    played: AtomicU64,
    /// The device thread has stopped (device lost or error); `state.error` says why.
    dead: AtomicBool,
}

struct State {
    /// Interleaved samples waiting for the device, at most `cap_samples`.
    queue: VecDeque<f32>,
    cap_samples: usize,
    volume: f32,
    error: Option<String>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // A panic while holding the lock leaves plain data behind; keep going with it.
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn device_error(&self) -> MediaError {
        let why = self.lock().error.clone().unwrap_or_else(|| "the sound device stopped".into());
        MediaError::Device(why)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Start,
    Pause,
    Reset,
}

struct WasapiSink {
    shared: Arc<Shared>,
    /// `None` only while dropping.
    commands: Option<CommandSender>,
    thread: Option<std::thread::JoinHandle<()>>,
    rate: u32,
    channels: u16,
}

impl WasapiSink {
    fn command(&mut self, command: Command) -> Result<(), MediaError> {
        if self.shared.dead.load(Ordering::Acquire) {
            return Err(self.shared.device_error());
        }
        let (reply_tx, reply_rx) = mpsc::channel();
        let sent = self.commands.as_ref().map(|c| c.send((command, reply_tx)).is_ok()).unwrap_or(false);
        if !sent {
            return Err(self.shared.device_error());
        }
        match reply_rx.recv_timeout(COMMAND_TIMEOUT) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err(MediaError::Device("the sound device does not answer".into())),
            Err(RecvTimeoutError::Disconnected) => Err(self.shared.device_error()),
        }
    }
}

impl AudioSink for WasapiSink {
    fn format(&self) -> (u32, u16) {
        (self.rate, self.channels)
    }

    fn write(&mut self, samples: &[f32]) -> Result<usize, MediaError> {
        if self.shared.dead.load(Ordering::Acquire) {
            return Err(self.shared.device_error());
        }
        let channels = usize::from(self.channels.max(1));
        let mut state = self.shared.lock();
        let room_frames = state.cap_samples.saturating_sub(state.queue.len()) / channels;
        let frames = (samples.len() / channels).min(room_frames);
        state.queue.extend(&samples[..frames * channels]);
        Ok(frames)
    }

    fn played_frames(&self) -> u64 {
        self.shared.played.load(Ordering::Acquire)
    }

    fn start(&mut self) -> Result<(), MediaError> {
        self.command(Command::Start)
    }

    fn pause(&mut self) -> Result<(), MediaError> {
        self.command(Command::Pause)
    }

    fn reset(&mut self) -> Result<(), MediaError> {
        self.command(Command::Reset)
    }

    fn set_volume(&mut self, volume: f32) {
        let volume = if volume.is_nan() { 0.0 } else { volume.clamp(0.0, 1.0) };
        self.shared.lock().volume = volume;
    }
}

impl Drop for WasapiSink {
    fn drop(&mut self) {
        // Closing the command channel tells the thread to stop the stream and quit; it looks at
        // its commands at least every `WAKE_MS`.
        self.commands = None;
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// The device thread: starts COM for itself, opens the device, reports the format, then runs
/// until the sink goes away or the device fails.
fn device_thread(shared: Arc<Shared>, commands: CommandReceiver, ready: Sender<Result<(u32, u16), MediaError>>) {
    // SAFETY: a plain call starting COM on this new thread; the matching uninitialize runs at
    // the end of this function, after every COM object made here has been dropped.
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if hr.is_err() {
        shared.lock().error = Some(format!("COM did not start: {hr:?}"));
        shared.dead.store(true, Ordering::Release);
        let _ = ready.send(Err(MediaError::Device(format!("COM did not start: {hr:?}"))));
        return;
    }
    let result = match Device::open() {
        Ok(device) => {
            {
                let mut state = shared.lock();
                let rate = u64::from(device.rate.min(MAX_RATE));
                state.cap_samples = (rate * QUEUE_MS / 1000) as usize * usize::from(device.channels);
            }
            let _ = ready.send(Ok((device.rate, device.channels)));
            let outcome = run(&device, &shared, &commands);
            device.close();
            outcome
        }
        Err(e) => {
            let _ = ready.send(Err(e));
            Ok(())
        }
    };
    if let Err(e) = result {
        shared.lock().error = Some(e);
    }
    shared.dead.store(true, Ordering::Release);
    // SAFETY: pairs with the successful CoInitializeEx above; `Device` was consumed above.
    unsafe { CoUninitialize() };
}

/// The opened stream and everything it needs; lives on the device thread only.
struct Device {
    client: IAudioClient,
    render: IAudioRenderClient,
    clock: IAudioClock,
    event: HANDLE,
    buffer_frames: u32,
    rate: u32,
    channels: u16,
    /// Ticks per second of `clock`.
    frequency: u64,
}

impl Device {
    fn open() -> Result<Device, MediaError> {
        let dev = |what: &str, e: windows::core::Error| MediaError::Device(format!("{what}: {e}"));
        // SAFETY: COM was started on this thread; the class id and interface are the documented
        // pair for the device enumerator.
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|e| dev("no device enumerator", e))?;
        // SAFETY: a plain COM call on a live interface.
        let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
            .map_err(|e| dev("no default sound output device", e))?;
        // SAFETY: a plain COM call on a live interface; no activation parameters.
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(|e| dev("cannot open the sound device", e))?;

        // SAFETY: GetMixFormat hands out a CoTaskMemAlloc'd format that we read (unaligned,
        // as the structs are packed) and free exactly once below.
        let mix = unsafe { client.GetMixFormat() }.map_err(|e| dev("no mix format", e))?;
        if mix.is_null() {
            return Err(MediaError::Device("the device gave no mix format".into()));
        }
        // SAFETY: `mix` is non-null and points at least at a WAVEFORMATEX.
        let base: WAVEFORMATEX = unsafe { std::ptr::read_unaligned(mix) };
        let extensible = u32::from(base.wFormatTag) == WAVE_FORMAT_EXTENSIBLE && base.cbSize >= 22;
        let ext: Option<WAVEFORMATEXTENSIBLE> = if extensible {
            // SAFETY: cbSize says the extensible part follows the base format in the block.
            Some(unsafe { std::ptr::read_unaligned(mix as *const WAVEFORMATEXTENSIBLE) })
        } else {
            None
        };
        // SAFETY: frees the block GetMixFormat allocated; not used afterwards.
        unsafe { CoTaskMemFree(Some(mix as *const _)) };

        let channels = base.nChannels;
        let rate = base.nSamplesPerSec;
        if channels == 0 || channels > MAX_CHANNELS || rate == 0 || rate > MAX_RATE {
            return Err(MediaError::Unsupported(format!("odd device format: {rate} Hz, {channels} channels")));
        }
        let sub_format = ext.map(|e| e.SubFormat);
        let mix_is_float = base.wBitsPerSample == 32
            && (u32::from(base.wFormatTag) == WAVE_FORMAT_IEEE_FLOAT || sub_format == Some(KSDATAFORMAT_SUBTYPE_IEEE_FLOAT));
        let channel_mask = ext.map(|e| e.dwChannelMask).unwrap_or(0);
        let format = float_format(rate, channels, channel_mask);
        let mut flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
        if !mix_is_float {
            flags |= AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        }
        // SAFETY: `format` is a complete WAVEFORMATEXTENSIBLE that outlives the call; WASAPI
        // copies it.
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                DEVICE_BUFFER_HNS,
                0,
                &format as *const WAVEFORMATEXTENSIBLE as *const WAVEFORMATEX,
                None,
            )
        }
        .map_err(|e| dev("the sound device refused the stream", e))?;

        // SAFETY: an unnamed auto-reset event with default security; closed in `close`.
        let event = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.map_err(|e| dev("no event", e))?;
        // SAFETY: plain COM calls on the initialised client; the event stays open as long as
        // the client uses it (it is closed after the stream is stopped, in `close`).
        let rest = unsafe {
            (|| {
                client.SetEventHandle(event)?;
                let buffer_frames = client.GetBufferSize()?;
                let render: IAudioRenderClient = client.GetService()?;
                let clock: IAudioClock = client.GetService()?;
                let frequency = clock.GetFrequency()?;
                Ok::<_, windows::core::Error>((buffer_frames, render, clock, frequency))
            })()
        };
        match rest {
            Ok((buffer_frames, render, clock, frequency)) if frequency > 0 && buffer_frames > 0 => {
                Ok(Device { client, render, clock, event, buffer_frames, rate, channels, frequency })
            }
            other => {
                // SAFETY: the event was made above and nothing else holds it.
                let _ = unsafe { CloseHandle(event) };
                match other {
                    Err(e) => Err(dev("the sound device stream did not start", e)),
                    Ok(_) => Err(MediaError::Device("the sound device reports no buffer or clock".into())),
                }
            }
        }
    }

    /// Frames played so far by the device clock.
    fn clock_frames(&self) -> Result<u64, String> {
        let mut position = 0u64;
        // SAFETY: a plain COM call writing one u64 we own.
        unsafe { self.clock.GetPosition(&mut position, None) }.map_err(|e| format!("sound clock: {e}"))?;
        Ok((u128::from(position) * u128::from(self.rate) / u128::from(self.frequency)).min(u128::from(u64::MAX)) as u64)
    }

    /// Moves as much of the queue as the device buffer has room for.
    fn fill(&self, shared: &Shared) -> Result<(), String> {
        // SAFETY: a plain COM call on the initialised client.
        let padding = unsafe { self.client.GetCurrentPadding() }.map_err(|e| format!("sound device: {e}"))?;
        let free = self.buffer_frames.saturating_sub(padding);
        if free == 0 {
            return Ok(());
        }
        let channels = usize::from(self.channels);
        let mut state = shared.lock();
        let frames = (state.queue.len() / channels).min(free as usize);
        if frames == 0 {
            return Ok(());
        }
        let volume = state.volume;
        // SAFETY: GetBuffer gives a writable block of `frames` frames in the float format we
        // initialised with (channels * 4 bytes each, aligned for f32); we write exactly that
        // many samples and release the same count.
        unsafe {
            let data = self.render.GetBuffer(frames as u32).map_err(|e| format!("sound buffer: {e}"))?;
            if data.is_null() {
                return Err("the sound device gave no buffer".into());
            }
            let out = std::slice::from_raw_parts_mut(data as *mut f32, frames * channels);
            for (slot, sample) in out.iter_mut().zip(state.queue.drain(..frames * channels)) {
                let s = if sample.is_finite() { sample * volume } else { 0.0 };
                *slot = s.clamp(-1.0, 1.0);
            }
            self.render.ReleaseBuffer(frames as u32, 0).map_err(|e| format!("sound buffer: {e}"))?;
        }
        Ok(())
    }

    fn close(self) {
        // SAFETY: stopping an initialised client is always allowed; the event is closed after
        // the stream no longer signals it, and only here.
        unsafe {
            let _ = self.client.Stop();
            let _ = CloseHandle(self.event);
        }
    }
}

/// 32-bit float, interleaved, at the device's rate and channels.
fn float_format(rate: u32, channels: u16, channel_mask: u32) -> WAVEFORMATEXTENSIBLE {
    let block_align = channels * 4;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: channels,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate.saturating_mul(u32::from(block_align)),
            nBlockAlign: block_align,
            wBitsPerSample: 32,
            cbSize: (std::mem::size_of::<WAVEFORMATEXTENSIBLE>() - std::mem::size_of::<WAVEFORMATEX>()) as u16,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
        dwChannelMask: channel_mask,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

/// The device loop. Returns why it stopped when it was a device failure.
fn run(device: &Device, shared: &Shared, commands: &CommandReceiver) -> Result<(), String> {
    let mut running = false;
    // The clock position at the last reset (the clock restarts at zero after `Reset`, but we
    // do not rely on it).
    let mut base = device.clock_frames()?;
    loop {
        loop {
            match commands.try_recv() {
                Ok((command, reply)) => {
                    let result = apply(device, shared, command, &mut running, &mut base);
                    let failed = result.as_ref().err().cloned();
                    if let Some(e) = &failed {
                        // Record why before answering, so a caller that sees the error and asks
                        // again gets the same reason.
                        shared.lock().error = Some(e.clone());
                        shared.dead.store(true, Ordering::Release);
                    }
                    let _ = reply.send(result.map_err(MediaError::Device));
                    if let Some(e) = failed {
                        return Err(e);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }
        if running {
            device.fill(shared)?;
        }
        shared.played.store(device.clock_frames()?.saturating_sub(base), Ordering::Release);
        // SAFETY: waits on our own open event with a timeout; the result only paces the loop.
        let _ = unsafe { WaitForSingleObject(device.event, WAKE_MS) };
    }
}

fn apply(device: &Device, shared: &Shared, command: Command, running: &mut bool, base: &mut u64) -> Result<(), String> {
    let err = |e: windows::core::Error| format!("sound device: {e}");
    match command {
        Command::Start => {
            if !*running {
                // Fill first so the stream does not begin with a gap.
                device.fill(shared)?;
                // SAFETY: a plain COM call; the client is stopped here.
                unsafe { device.client.Start() }.map_err(err)?;
                *running = true;
            }
        }
        Command::Pause => {
            if *running {
                // SAFETY: a plain COM call on the running client.
                unsafe { device.client.Stop() }.map_err(err)?;
                *running = false;
            }
        }
        Command::Reset => {
            // SAFETY: plain COM calls; Reset needs a stopped stream, which Stop gives.
            unsafe {
                if *running {
                    device.client.Stop().map_err(err)?;
                }
                device.client.Reset().map_err(err)?;
            }
            shared.lock().queue.clear();
            *base = device.clock_frames()?;
            if *running {
                // SAFETY: a plain COM call; the client was stopped above.
                unsafe { device.client.Start() }.map_err(err)?;
            }
        }
    }
    shared.played.store(device.clock_frames()?.saturating_sub(*base), Ordering::Release);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// Opens the default device, or prints why the test is skipped.
    fn open_or_skip(test: &str) -> Option<Box<dyn AudioSink>> {
        match open() {
            Ok(sink) => Some(sink),
            Err(e) => {
                eprintln!("{test}: skipped, no sound device here ({e})");
                None
            }
        }
    }

    fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < limit {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        done()
    }

    #[test]
    fn float_format_is_complete_extensible_float() {
        let f = float_format(48_000, 2, 3);
        let tag = f.Format.wFormatTag;
        let align = f.Format.nBlockAlign;
        let avg = f.Format.nAvgBytesPerSec;
        let cb = f.Format.cbSize;
        let sub = f.SubFormat;
        assert_eq!(u32::from(tag), WAVE_FORMAT_EXTENSIBLE);
        assert_eq!(align, 8);
        assert_eq!(avg, 384_000);
        assert_eq!(cb, 22);
        assert_eq!(sub, KSDATAFORMAT_SUBTYPE_IEEE_FLOAT);
    }

    #[test]
    fn a_second_of_silence_plays_stops_when_paused_and_resets_to_zero() {
        let Some(mut sink) = open_or_skip("silence_clock") else { return };
        // Silence only, and the stream's own volume at zero as well: nothing is ever audible.
        sink.set_volume(0.0);
        let (rate, channels) = sink.format();
        assert!(rate > 0 && channels > 0);
        let silence = vec![0.0f32; rate as usize * usize::from(channels)];
        let taken = sink.write(&silence).expect("write");
        assert!(taken > 0 && taken <= rate as usize, "took {taken} of {rate} frames");
        assert_eq!(sink.played_frames(), 0, "nothing plays before start");

        sink.start().expect("start");
        assert!(wait_until(Duration::from_secs(3), || sink.played_frames() > 0), "the device clock did not advance");

        sink.pause().expect("pause");
        let at_pause = sink.played_frames();
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(sink.played_frames(), at_pause, "the clock moved while paused");
        assert!(at_pause <= taken as u64, "played {at_pause} but only {taken} were written");

        sink.reset().expect("reset");
        assert_eq!(sink.played_frames(), 0, "reset sets the played count to zero");
        // Nothing is queued after the reset: starting again plays nothing.
        sink.start().expect("start again");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(sink.played_frames(), 0, "the reset dropped the queue");
        sink.pause().expect("pause again");
    }

    #[test]
    fn the_queue_is_bounded_and_takes_whole_frames_only() {
        let Some(mut sink) = open_or_skip("queue_bound") else { return };
        sink.set_volume(0.0);
        let (rate, channels) = sink.format();
        let channels = usize::from(channels);
        // Three seconds offered while stopped: about one second is taken, then none.
        let silence = vec![0.0f32; rate as usize * channels * 3];
        let first = sink.write(&silence).expect("write");
        assert!(first > 0 && first <= rate as usize, "took {first} frames at {rate} Hz");
        assert_eq!(sink.write(&silence).expect("write"), 0, "a full queue takes nothing");
        sink.reset().expect("reset");
        // A partial frame is never taken.
        if channels > 1 {
            assert_eq!(sink.write(&silence[..channels - 1]).expect("write"), 0);
        }
        assert_eq!(sink.write(&silence[..channels * 10]).expect("write"), 10);
        assert_eq!(sink.played_frames(), 0);
    }

    #[test]
    fn a_lost_device_is_a_device_error_not_a_crash() {
        // What the sink sees after its device thread stopped on a failure (for example the
        // device was unplugged: AUDCLNT_E_DEVICE_INVALIDATED from any call).
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                queue: VecDeque::new(),
                cap_samples: 100,
                volume: 1.0,
                error: Some("sound device: the device went away".into()),
            }),
            played: AtomicU64::new(42),
            dead: AtomicBool::new(true),
        });
        let mut sink = WasapiSink { shared, commands: None, thread: None, rate: 48_000, channels: 2 };
        let device_error = |r: Result<(), MediaError>| matches!(r, Err(MediaError::Device(m)) if m.contains("went away"));
        assert!(matches!(sink.write(&[0.0; 4]), Err(MediaError::Device(_))));
        assert!(device_error(sink.start()));
        assert!(device_error(sink.pause()));
        assert!(device_error(sink.reset()));
        sink.set_volume(0.5);
        assert_eq!(sink.played_frames(), 42, "the last count stays readable");
    }

    #[test]
    fn dropping_a_running_sink_stops_its_thread() {
        let Some(mut sink) = open_or_skip("drop_running") else { return };
        sink.set_volume(0.0);
        let (rate, channels) = sink.format();
        let silence = vec![0.0f32; (rate as usize / 10) * usize::from(channels)];
        sink.write(&silence).expect("write");
        sink.start().expect("start");
        let start = Instant::now();
        drop(sink);
        assert!(start.elapsed() < Duration::from_secs(2), "drop waited too long for the sound thread");
    }

    #[test]
    fn volume_takes_any_number() {
        let Some(mut sink) = open_or_skip("volume") else { return };
        for v in [f32::NAN, -1.0, 0.0, 0.5, 1.0, 7.0, f32::INFINITY] {
            sink.set_volume(v);
        }
        sink.set_volume(0.0);
        assert!(sink.write(&[0.0; 64]).is_ok());
    }
}
