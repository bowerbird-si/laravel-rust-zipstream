#![no_main]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use laravel_rust_zipstream::{RemoteFetchPolicy, is_public_ip, validate_remote_url};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    let raw = String::from_utf8_lossy(bytes);
    let policy = RemoteFetchPolicy::default();
    assert!(validate_remote_url(&raw, &policy).is_err());
    let policy = policy.enabled(true).allow_http(true);
    for known_blocked in [
        "http://127.0.0.1/",
        "http://169.254.169.254/",
        "http://168.63.129.16/",
        "https://10.0.0.1/",
        "https://[fd00:ec2::254]/",
        "https://[::ffff:127.0.0.1]/",
    ] {
        assert!(validate_remote_url(known_blocked, &policy).is_err());
    }
    if let Ok(url) = validate_remote_url(&raw, &policy) {
        assert!(matches!(url.scheme(), "http" | "https"));
        assert!(url.username().is_empty());
        assert!(url.password().is_none());
        let host = url.host_str().unwrap_or_default();
        assert!(!host.is_empty());
        if let Ok(ip) = host.trim_matches(['[', ']']).parse() {
            assert!(is_public_ip(ip));
        }
    }

    if let Ok(octets) = <[u8; 4]>::try_from(bytes.get(..4).unwrap_or_default()) {
        let ip = Ipv4Addr::from(octets);
        assert_eq!(is_public_ip(ip.into()), is_public_ip(ip.to_ipv6_mapped().into()));
    }
    if let Ok(octets) = <[u8; 16]>::try_from(bytes.get(..16).unwrap_or_default()) {
        let ip = IpAddr::V6(Ipv6Addr::from(octets));
        let _ = is_public_ip(ip);
    }
});
