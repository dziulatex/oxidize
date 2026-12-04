//! PHP -> Rust scope framing over php-fpm (fpm_wire.rs): the start of a
//! scope response (`scope_start`: CGI head, scope Content-Type, `opened` as
//! the very first body line with the nonce) and frame lines inside a scope
//! (`take_frame`, `parse_frame`). PHP output is attacker-influenced (it can
//! reflect request data), so all of it is fuzzed as raw bytes.
//!
//! Oracles: no panic; a scope opens only on a scope stream whose first body
//! line is an `opened` frame with this nonce; the decision on a prefix holds
//! for the whole response (reading more bytes never changes it); every frame
//! taken inside a scope carries the nonce and buffers only shrink.
#![no_main]

use libfuzzer_sys::fuzz_target;
use oxidize_server::fpm_wire::{
    first_line, is_scope_stream, parse_frame, scope_start, take_frame, ScopeStart, FRAME_MARK,
};

const NONCE: &str = "0123456789abcdef0123456789abcdef";

fuzz_target!(|data: &[u8]| {
    let (split, raw) = match data.split_first() {
        Some((s, rest)) => (*s as usize, rest),
        None => return,
    };

    let start = scope_start(raw, NONCE);
    if let ScopeStart::Opened(frame, end) = &start {
        assert!(*end <= raw.len() && raw[end - 1] == b'\n');
        assert_eq!(frame["n"], NONCE);
        assert_eq!(frame["t"], "opened");
        let at = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        assert!(is_scope_stream(&raw[..at]));
        let line = &raw[at..*end];
        let mark = line.iter().position(|&b| b == FRAME_MARK).unwrap();
        assert!(
            line[..mark].iter().all(u8::is_ascii_whitespace),
            "output before opened"
        );
    }
    // A decision on a prefix is final.
    let cut = split * raw.len() / 255;
    match scope_start(&raw[..cut], NONCE) {
        ScopeStart::Incomplete => {}
        ScopeStart::Answer => assert_eq!(start, ScopeStart::Answer),
        ScopeStart::Refused => assert_eq!(start, ScopeStart::Refused),
        opened @ ScopeStart::Opened(..) => assert_eq!(start, opened),
    }

    if let Some((s, e)) = first_line(raw) {
        assert!(s <= e && raw[e] == b'\n');
        assert!(raw[..s].iter().all(u8::is_ascii_whitespace));
    }
    if parse_frame(raw, NONCE).is_some() {
        assert_eq!(raw.first(), Some(&FRAME_MARK));
    }

    for nonce in [Some(NONCE), None] {
        let mut buf = raw.to_vec();
        loop {
            let before = buf.len();
            match take_frame(&mut buf, nonce) {
                None => break,
                Some(Ok(frame)) => {
                    if nonce.is_some() {
                        assert_eq!(frame["n"], NONCE);
                    }
                }
                Some(Err(_)) => {}
            }
            assert!(buf.len() < before);
        }
        assert!(!buf.contains(&b'\n'), "complete lines left behind");
    }
});
