#![no_main]
#![forbid(unsafe_code)]

use laravel_rust_zipstream_core::{HttpHeaderOptions, build_http_headers};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    let input = String::from_utf8_lossy(bytes);
    let mut fields = input.splitn(3, '\0');
    let options = HttpHeaderOptions {
        output_name: fields.next().map(str::to_owned),
        content_disposition: fields.next().unwrap_or("attachment").into(),
        content_type: fields.next().unwrap_or("application/x-zip").into(),
        content_length: Some(bytes.len() as u64),
        public_cache: bytes.first().is_some_and(|byte| byte % 2 == 0),
    };
    for options in [
        options,
        HttpHeaderOptions {
            output_name: Some(input.into_owned()),
            ..HttpHeaderOptions::default()
        },
    ] {
        if let Ok(headers) = build_http_headers(&options) {
            let expected = if options.public_cache {
                "public, must-revalidate"
            } else {
                "private, no-store"
            };
            assert!(headers.contains(&("Cache-Control", expected.into())));
            assert_eq!(
                headers.contains(&("Pragma", "public".into())),
                options.public_cache
            );
            for (_, value) in headers {
                assert!(!value.chars().any(|ch| ch.is_ascii_control()));
            }
        }
    }
});
