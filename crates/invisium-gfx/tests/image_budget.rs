//! The process-wide byte budget around picture decoding.

use image::{ImageBuffer, ImageFormat, Rgba, RgbaImage};
use invisium_gfx::images::{decode, decode_in, DecodeGate, DECODE_BUDGET_BYTES};
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

fn png(img: image::DynamicImage) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png).expect("encode");
    out.into_inner()
}

fn rgba_png(w: u32, h: u32) -> Vec<u8> {
    png(RgbaImage::from_fn(w, h, |x, y| Rgba([x as u8, y as u8, 7, 255])).into())
}

fn leak(g: DecodeGate) -> &'static DecodeGate {
    Box::leak(Box::new(g))
}

#[test]
fn many_threads_decoding_never_hold_more_than_the_budget() {
    // each 200x200 RGBA8 picture reserves about 1.2 MiB; the budget fits about three
    let gate = leak(DecodeGate::new(4 << 20));
    let bytes = Arc::new(rgba_png(200, 200));
    let go = Arc::new(Barrier::new(24));
    let hs: Vec<_> = (0..24)
        .map(|_| {
            let (bytes, go) = (bytes.clone(), go.clone());
            std::thread::spawn(move || {
                go.wait();
                decode_in(gate, &bytes, 2048, 2048, 40_000_000).unwrap()
            })
        })
        .collect();
    for h in hs {
        assert_eq!(h.join().unwrap().width, 200);
    }
    assert!(gate.high_water() > 0 && gate.high_water() <= gate.budget(), "high water {}", gate.high_water());
    assert_eq!(gate.in_flight(), 0);
}

#[test]
fn a_picture_larger_than_the_whole_budget_still_decodes_alone() {
    let gate = leak(DecodeGate::new(64 << 10));
    let d = decode_in(gate, &rgba_png(300, 300), 2048, 2048, 40_000_000).unwrap();
    assert_eq!((d.width, d.height), (300, 300));
    assert_eq!(gate.in_flight(), 0);
}

#[test]
fn small_reservations_pass_a_waiting_large_one_and_it_still_runs() {
    let gate = leak(DecodeGate::new(100));
    let held = gate.acquire(60);
    // a large one waits for room
    let big = std::thread::spawn(move || {
        let _p = gate.acquire(80);
        gate.in_flight()
    });
    while gate.waiting() == 0 {
        std::thread::yield_now();
    }
    // small ones that fit go past it (up to the bypass bound) without waiting
    let small_done = Arc::new(AtomicUsize::new(0));
    let hs: Vec<_> = (0..10)
        .map(|_| {
            let n = small_done.clone();
            std::thread::spawn(move || {
                let _p = gate.acquire(5);
                n.fetch_add(1, Ordering::SeqCst);
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    assert_eq!(small_done.load(Ordering::SeqCst), 10);
    drop(held);
    assert_eq!(big.join().unwrap(), 80);
    assert_eq!(gate.in_flight(), 0);
    assert!(gate.high_water() <= 100);
}

#[test]
fn a_large_waiter_is_not_starved_by_an_endless_stream_of_small_ones() {
    let gate = leak(DecodeGate::new(100));
    let stop = Arc::new(AtomicUsize::new(0));
    // keep small reservations flowing from several threads
    let hs: Vec<_> = (0..6)
        .map(|_| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                while stop.load(Ordering::SeqCst) == 0 {
                    let _p = gate.acquire(30);
                    std::thread::yield_now();
                }
            })
        })
        .collect();
    // over budget: may only run alone, and must still get its turn
    let p = gate.acquire(150);
    assert_eq!(gate.in_flight(), 150);
    drop(p);
    stop.store(1, Ordering::SeqCst);
    for h in hs {
        h.join().unwrap();
    }
    assert_eq!(gate.in_flight(), 0);
}

#[test]
fn a_panic_or_an_error_inside_a_decode_releases_its_reservation() {
    let gate = leak(DecodeGate::new(1 << 20));
    let r = std::panic::catch_unwind(|| {
        let _p = gate.acquire(1000);
        panic!("decoder blew up");
    });
    assert!(r.is_err());
    assert_eq!(gate.in_flight(), 0);
    // a valid header with cut-off pixel data: fails after the reservation was taken
    let mut cut = rgba_png(400, 400);
    cut.truncate(cut.len() / 2);
    assert!(decode_in(gate, &cut, 2048, 2048, 40_000_000).is_err());
    assert!(gate.high_water() >= 400 * 400 * 4, "the failed decode did reserve");
    assert_eq!(gate.in_flight(), 0);
}

#[test]
fn sixteen_bit_pictures_reserve_less_than_before_and_downscale_without_a_full_copy() {
    // 16-bit RGBA, downscaled: the decoder's 8 bytes a pixel plus the small result only
    let (w, h) = (1000u32, 500u32);
    let img: ImageBuffer<Rgba<u16>, Vec<u16>> = ImageBuffer::from_fn(w, h, |x, _| Rgba([x as u16 * 65, 65535, 0, 65535]));
    let bytes = png(image::DynamicImage::ImageRgba16(img));
    let gate = leak(DecodeGate::new(DECODE_BUDGET_BYTES));
    let d = decode_in(gate, &bytes, 100, 100, 40_000_000).unwrap();
    assert_eq!((d.width, d.height), (100, 50));
    let px = w as u64 * h as u64;
    let peak = gate.high_water();
    assert!(peak <= px * 8 + (1 << 20) + 100 * 50 * 4, "peak {peak}");
    assert!(peak < px * 16, "the old limit (16 bytes a pixel) was {}", px * 16);
    // green is full, red follows x
    assert_eq!(d.rgba[1], 255);
    assert_eq!(d.rgba[3], 255);
}

#[test]
fn the_global_decode_goes_through_the_process_budget() {
    let before = DecodeGate::global().high_water();
    let d = decode(&rgba_png(64, 64), 2048, 2048, 40_000_000).unwrap();
    assert_eq!(d.width, 64);
    assert!(DecodeGate::global().high_water() >= before.max(64 * 64 * 4));
    assert_eq!(DecodeGate::global().budget(), 512 << 20);
}
