# Changelog

All notable changes to this package. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow the package standards'
versioning rules: while the version is `0.x`, a minor release may break, a patch never does.

## [Unreleased]

## [0.4.0] - 2026-12-27

Requires `laravel-rust` 0.7 (was 0.5).

### Changed

- **Breaking:** requires `laravel-rust` 0.7 (was 0.5).

### Migration from 0.3
Update your dependencies in `Cargo.toml`.
Before:

```toml
[dependencies]
laravel-rust-zipstream = "0.3"
```

After:

```toml
[dependencies]
laravel-rust-zipstream = "0.4"
```

If you use only `laravel-rust-zipstream-core`, update it to `"0.4"`. The core crate remains independent of Laravel.

## [0.3.0] - 2026-12-24

Requires `laravel-rust` 0.5 (was 0.4).

### Changed

- **Breaking:** requires `laravel-rust` 0.5 (was 0.4).

### Added

- A Discord community badge, a "Questions and help" contact in the issue chooser and `SUPPORT.md`.
- `LICENSES/MIT.txt` at the root and in the core crate: the licence file of `maennchen/zipstream-php` 3.2.2, the second upstream in `NOTICE`, which the package kit's `oss-check` requires.

### Fixed

- The install lines and requirement lines in `README.md` and the guides name the current versions.

### Migration from 0.2

Update your dependencies in `Cargo.toml`.

Before:

```toml
[dependencies]
laravel-rust-zipstream = "0.2"
```

After:

```toml
[dependencies]
laravel-rust-zipstream = "0.3"
```

If you use only `laravel-rust-zipstream-core`, update it to `"0.3"`. The core crate remains independent of Laravel.

## [0.2.0] - 2026-12-17

Requires `laravel-rust` 0.4 (was 0.3).

### Changed

- **Breaking:** requires `laravel-rust` 0.4 (was 0.3).

### Migration from 0.1

Update your dependencies in `Cargo.toml`.

Before:

```toml
[dependencies]
laravel-rust = "0.3"
laravel-rust-zipstream = "0.1"
```

After:

```toml
[dependencies]
laravel-rust = "0.4"
laravel-rust-zipstream = "0.2"
```

If you use only `laravel-rust-zipstream-core`, update it to `"0.2"`. The core crate remains independent of Laravel.

## [0.1.0] - 2026-12-15

Requires `laravel-rust` 0.3 and Rust 1.99.

### Added

- Framework-free core crate (`laravel-rust-zipstream-core`) porting `maennchen/zipstream-php` 3.2.2:
  streaming ZIP and ZIP64 archive creation (`ZipStream` and sans-IO `ZipArchiveEncoder`), `STORE`
  and raw `DEFLATE` (levels 0–9), 32-bit and ZIP64 data descriptors, precalculated headers,
  `OperationMode::SimulateStrict` and `SimulateLax` size prediction, UTC MS-DOS timestamp encoding,
  `EntryNameRegistry` conflict resolution (`skip`, `replace`, `rename`), RFC 5987 HTTP download
  header generation, and archive limits (`max_entries`, `max_entry_size`, `max_total_size`,
  `max_metadata_bytes`, `max_comment_bytes`, bounded `chunk_size`).
- Laravel for Rust adapter crate (`laravel-rust-zipstream`) porting `stechstudio/laravel-zipstream`
  5.15.0: fluent `Zip` / `ZipBuilder`, streamed HTTP download responses with upfront
  `Content-Length` prediction, local/raw/Laravel Storage disk/custom/opt-in remote sources,
  stream tee caching (`cache`, `cache_to_disk`), direct saving (`save_to`, `save_to_disk`),
  `ZipStreaming` / `ZipStreamed` / `ZipSizePredictionFailed` events, `ZipStreamConfig`, and
  `ZipStreamServiceProvider`.
- 50 PHP-generated conformance fixtures (`maennchen/zipstream-php` 3.2.2 and
  `stechstudio/laravel-zipstream` 5.15.0), threat model (`design/threat-model.md`), user
  documentation in `docs/`, and three libFuzzer targets (`entry_name`, `http_headers`,
  `remote_url`).

### Security

- Fail-closed entry-name and output-name validation rejecting traversal segments, backslashes,
  Windows drive prefixes, UNC/device paths, NUL/control characters, Windows-illegal punctuation,
  trailing dots or spaces, and reserved Windows device stems.
- Remote HTTP/HTTPS sources disabled by default (`ZIPSTREAM_ALLOW_REMOTE_FILES=false`); when
  enabled, enforces HTTPS-only by default, optional host allowlists, public-IP validation
  (blocking loopback, RFC 1918, CGNAT, link-local, cloud metadata, Azure `168.63.129.16`, ULA,
  and mapped IPv6), DNS pinning with proxies disabled, validated redirects, and timeouts.
- Download responses default to `Cache-Control: private, no-store` without `Pragma: public`
  (explicit `public_cache(true)` opt-in required for shared caching).
- Unix local outputs anchor temp creation, atomic publication (`renameat`), and cleanup to a
  verified directory descriptor under a reserved staging filename prefix.
