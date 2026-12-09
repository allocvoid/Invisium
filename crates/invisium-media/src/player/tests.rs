//! The player on the fakes: a sound device whose clock the test moves, bytes held back.

use std::sync::Arc;

use super::*;
use crate::fake::*;

const MS: Micros = 1000;

struct Rig {
    player: Player,
    sink: SinkHandle,
    bytes: MemorySource,
    control: Arc<std::sync::Mutex<FakeControl>>,
    now: Micros,
    events: Vec<Event>,
}

fn rig(duration: Micros, audio: bool, available: Option<u64>, no_sink: bool, fail_at: Option<Micros>) -> Rig {
    let sink = SinkHandle::new(48_000, 2, 4_800);
    let backend = FakeBackend::new(sink.clone());
    backend.control.lock().unwrap().no_sink = no_sink;
    backend.control.lock().unwrap().video_fail_at = fail_at;
    let control = backend.control.clone();
    let len = fake_file_len(duration);
    let bytes = MemorySource::new(vec![0; len as usize], available.unwrap_or(len));
    let demux = FakeDemuxer::av(duration, 25, 10, audio);
    let player = Player::with_demuxer(Arc::new(backend), Box::new(bytes.clone()), Box::new(demux));
    Rig { player, sink, bytes, control, now: 0, events: Vec::new() }
}

impl Rig {
    /// One step of `ms` milliseconds: the device plays that long, then a tick.
    fn step(&mut self, ms: i64) {
        self.now += ms * MS;
        self.sink.advance((ms * 48) as usize);
        self.player.tick(self.now);
        self.events.extend(self.player.take_events());
        if let Some(f) = self.player.frame() {
            assert!(f.pts <= self.player.position(), "a picture shown early: {} > {}", f.pts, self.player.position());
        }
    }
    fn run(&mut self, ms: i64, steps: usize) {
        for _ in 0..steps {
            self.step(ms);
        }
    }
    fn count(&self, pred: impl Fn(&Event) -> bool) -> usize {
        self.events.iter().filter(|e| pred(e)).count()
    }
}

#[test]
fn opens_reports_metadata_and_can_play() {
    let mut r = rig(2_000 * MS, true, None, false, None);
    r.step(0);
    assert!(matches!(r.events[0], Event::Metadata { width: 320, height: 240, has_video: true, has_audio: true, duration: Some(2_000_000), .. }));
    assert_eq!(r.count(|e| *e == Event::CanPlay), 1);
    // Paused: the first picture is shown, the clock stands still and nothing is heard.
    r.run(10, 20);
    assert_eq!(r.player.position(), 0);
    assert_eq!(r.player.frame().unwrap().pts, 0);
    assert_eq!(r.sink.played(), 0);
    assert!(!r.sink.started());
}

#[test]
fn pictures_follow_the_sound_clock_and_the_sound_is_in_place() {
    let mut r = rig(2_000 * MS, true, None, false, None);
    r.step(0);
    r.player.play();
    let mut checked = 0;
    for _ in 0..300 {
        r.step(10);
        if r.player.state() != State::Ready {
            break;
        }
        let pos = r.player.position();
        // The clock is the device's played count.
        assert_eq!(pos, r.sink.played() as i64 * 1_000_000 / 48_000);
        let f = r.player.frame().unwrap();
        assert!(pos - f.pts < 40 * MS + 10 * MS, "picture {} behind the sound at {}", f.pts, pos);
        checked += 1;
    }
    assert!(checked > 150);
    assert_eq!(r.count(|e| *e == Event::Ended), 1);
    assert_eq!(r.player.state(), State::Ended);
    assert!(r.player.paused());
    // What was heard at 510 ms came from the packet at 500 ms.
    let heard = r.sink.0.lock().unwrap().heard.clone();
    assert!(heard.len() / 2 >= 1_990 * 48);
    assert!((heard[510 * 48 * 2] - fake_audio_value(500 * MS)).abs() < 1e-6);
    assert!((heard[1_250 * 48 * 2] - fake_audio_value(1_240 * MS)).abs() < 1e-6);
    assert_eq!(r.player.dropped_frames(), 0);
}

#[test]
fn late_pictures_are_dropped_and_none_shown_early() {
    // No sound: the monotonic clock. The caller's ticks stall for half a second.
    let mut r = rig(2_000 * MS, false, None, false, None);
    r.step(0);
    r.player.play();
    r.step(0);
    assert!(r.events.contains(&Event::Playing));
    r.now += 500 * MS;
    for _ in 0..10 {
        r.step(0);
    }
    assert_eq!(r.player.position(), 500 * MS);
    assert_eq!(r.player.frame().unwrap().pts, 480 * MS);
    assert!(r.player.dropped_frames() >= 8, "{}", r.player.dropped_frames());
}

#[test]
fn seek_while_paused_shows_the_picture_at_the_target() {
    let mut r = rig(3_000 * MS, true, None, false, None);
    r.step(0);
    r.player.seek(1_050 * MS);
    r.run(10, 5);
    assert!(r.events.contains(&Event::Seeked(1_050 * MS)));
    assert!(!r.events.contains(&Event::Playing));
    assert_eq!(r.player.position(), 1_050 * MS);
    // Keyframes every 400 ms: decoding starts at 800 ms, the picture covering 1050 is 1040.
    assert_eq!(r.player.frame().unwrap().pts, 1_040 * MS);
    assert_eq!(r.player.dropped_frames(), 0);
    assert_eq!(r.sink.played(), 0);
    // Playing from there: the first sound heard is from the target on.
    r.player.play();
    r.run(10, 20);
    let heard = r.sink.0.lock().unwrap().heard.clone();
    assert!((heard[0] - fake_audio_value(1_040 * MS)).abs() < 1e-6, "{}", heard[0]);
    assert!(r.player.position() > 1_100 * MS);
}

#[test]
fn seek_while_playing_goes_on_playing_from_the_target() {
    let mut r = rig(3_000 * MS, true, None, false, None);
    r.step(0);
    r.player.play();
    r.run(10, 30);
    let heard_before = r.sink.0.lock().unwrap().heard.len();
    r.player.seek(2_000 * MS);
    assert_eq!(r.player.position(), 2_000 * MS);
    r.run(10, 30);
    let seeked = r.events.iter().position(|e| *e == Event::Seeked(2_000 * MS)).expect("seeked");
    assert!(r.events[seeked..].contains(&Event::Playing));
    let pos = r.player.position();
    assert!(pos > 2_100 * MS && pos < 2_400 * MS, "{pos}");
    assert!(pos - r.player.frame().unwrap().pts < 50 * MS);
    let heard = r.sink.0.lock().unwrap().heard.clone();
    assert!((heard[heard_before] - fake_audio_value(2_000 * MS)).abs() < 1e-6);
}

#[test]
fn a_stalled_source_gives_waiting_then_playing() {
    let mut r = rig(2_000 * MS, true, Some(fake_byte_for(500 * MS)), false, None);
    r.step(0);
    r.player.play();
    r.run(10, 100);
    let pos = r.player.position();
    assert!((400 * MS..=520 * MS).contains(&pos), "{pos}");
    assert_eq!(r.count(|e| *e == Event::Waiting), 1);
    assert_eq!(r.count(|e| *e == Event::Playing), 1);
    // Standing still while waiting.
    r.run(10, 10);
    assert_eq!(r.player.position(), pos);
    r.bytes.set_available(u64::MAX);
    r.run(10, 200);
    assert_eq!(r.count(|e| *e == Event::Playing), 2);
    assert_eq!(r.count(|e| *e == Event::Ended), 1);
    assert!(r.events.iter().any(|e| matches!(e, Event::Buffered(v) if v[0].1 >= 1_990 * MS)));
}

#[test]
fn a_decoder_error_stops_everything() {
    let mut r = rig(2_000 * MS, true, None, false, Some(600 * MS));
    r.step(0);
    r.player.play();
    r.run(10, 100);
    assert_eq!(r.player.state(), State::Error);
    assert_eq!(r.count(|e| matches!(e, Event::Error(MediaError::Decode(_)))), 1);
    assert!(!r.sink.started());
    let pos = r.player.position();
    r.run(10, 10);
    assert_eq!(r.player.position(), pos);
    assert_eq!(r.count(|e| matches!(e, Event::Error(_))), 1);
}

#[test]
fn without_a_sound_device_the_pictures_play_on_the_monotonic_clock() {
    let mut r = rig(1_000 * MS, true, None, true, None);
    r.step(0);
    assert!(matches!(r.events[0], Event::Metadata { has_audio: false, .. }));
    r.player.play();
    r.run(10, 50);
    let pos = r.player.position();
    assert!((480 * MS..=510 * MS).contains(&pos), "{pos}");
    r.run(10, 60);
    assert_eq!(r.count(|e| *e == Event::Ended), 1);
    assert_eq!(r.player.position(), 1_000 * MS);
}

#[test]
fn pause_stops_the_clock_and_play_after_the_end_starts_over() {
    let mut r = rig(1_000 * MS, true, None, false, None);
    r.step(0);
    r.player.play();
    r.run(10, 30);
    r.player.pause();
    let pos = r.player.position();
    r.run(10, 20);
    assert_eq!(r.player.position(), pos);
    assert!(!r.sink.started());
    r.player.play();
    r.run(10, 120);
    assert_eq!(r.player.state(), State::Ended);
    r.player.play();
    r.run(10, 5);
    assert!(r.player.position() < 100 * MS);
    assert_eq!(r.player.state(), State::Ready);
}

#[test]
fn volume_mute_and_rate() {
    let mut r = rig(1_000 * MS, true, None, false, None);
    r.step(0);
    r.player.set_volume(0.5);
    assert_eq!(r.sink.volume(), 0.5);
    r.player.set_muted(true);
    assert_eq!(r.sink.volume(), 0.0);
    r.player.set_muted(false);
    assert_eq!(r.sink.volume(), 0.5);
    assert!(r.player.set_rate(1.0).is_ok());
    assert!(r.player.set_rate(2.0).is_err());
}

#[test]
fn a_container_that_needs_more_bytes_opens_when_they_come() {
    let sink = SinkHandle::new(48_000, 2, 4_800);
    let backend = FakeBackend::new(sink.clone());
    let len = fake_file_len(1_000 * MS);
    let bytes = MemorySource::new(vec![0; len as usize], 0);
    let mut demux = Some(FakeDemuxer::av(1_000 * MS, 25, 10, true));
    let opener: Opener = Box::new(move |src: &mut dyn ByteSource| {
        let mut head = [0u8; 16];
        match src.read_at(0, &mut head) {
            Read::Bytes(_) => Ok(Opened::Ready(Box::new(demux.take().unwrap()))),
            _ => Ok(Opened::Pending),
        }
    });
    let mut p = Player::new(Arc::new(backend), Box::new(bytes.clone()), opener);
    p.seek(300 * MS);
    for t in 0..5 {
        p.tick(t * 10 * MS);
    }
    assert_eq!(p.state(), State::Opening);
    assert!(p.take_events().is_empty());
    bytes.set_available(u64::MAX);
    p.tick(100 * MS);
    p.tick(110 * MS);
    let ev = p.take_events();
    assert!(matches!(ev[0], Event::Metadata { .. }));
    assert!(ev.contains(&Event::Seeked(300 * MS)), "{ev:?}");
    assert_eq!(p.frame().unwrap().pts, 280 * MS);
}

#[test]
fn a_decoder_error_in_the_middle_is_reported_once() {
    let mut r = rig(2_000 * MS, false, None, false, None);
    r.step(0);
    r.player.play();
    r.run(10, 20);
    r.control.lock().unwrap().video_fail_at = Some(0);
    r.run(10, 20);
    assert_eq!(r.player.state(), State::Error);
    assert_eq!(r.count(|e| matches!(e, Event::Error(_))), 1);
    r.player.play();
    r.player.seek(0);
    r.run(10, 5);
    assert_eq!(r.player.state(), State::Error);
}
