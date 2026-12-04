//! FastCGI records from php-fpm (`read_record`, used by request scopes) and
//! the CGI response head parsing of every proxied answer (`parse_cgi`,
//! `FpmReply::into_http`).
//!
//! Oracles: no panic, no allocation beyond one record (64 KiB + padding);
//! STDOUT data is exactly the record's content; whatever head PHP prints,
//! the HTTP response is well formed (a status outside 100..=999 becomes 502).
#![no_main]

use libfuzzer_sys::fuzz_target;
use oxidize_server::fpm::parse_cgi;
use oxidize_server::fpm_wire::{read_record, Read1};
use std::io::Cursor;

fuzz_target!(|data: &[u8]| {
    let mut cursor = Cursor::new(data);
    let mut stdout = 0usize;
    loop {
        match read_record(&mut cursor) {
            Ok(Read1::Stdout(bytes)) => {
                assert!(bytes.len() <= 65535);
                stdout += bytes.len();
            }
            Ok(Read1::End) | Err(_) => break,
        }
    }
    assert!(stdout <= data.len());

    let reply = parse_cgi(data);
    let status = reply.status;
    let header_count = reply.headers.len();
    let res = reply.into_http();
    if (100..=999).contains(&status) {
        assert_eq!(res.status().as_u16(), status);
    } else {
        assert_eq!(res.status().as_u16(), 502);
    }
    assert!(res.headers().len() <= header_count);
});
