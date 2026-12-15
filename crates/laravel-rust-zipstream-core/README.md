# laravel-rust-zipstream-core

Rust port of [maennchen/zipstream-php](https://github.com/maennchen/ZipStream-PHP) 3.2.2
and the framework-free utilities of [stechstudio/laravel-zipstream](https://github.com/stechstudio/laravel-zipstream)
5.15.0. Stream ZIP and ZIP64 archives to a writer, or drive the encoder one chunk at a time.

`ZipStream` writes to a synchronous sink. `ZipArchiveEncoder` emits ZIP records and payload
chunks into a caller-managed buffer. Both support STORE and raw DEFLATE.

Entry names with traversal segments, backslashes, ASCII controls, or Windows-illegal characters
are rejected. Use a callback to replay a non-seekable source after simulating an archive.

Community package, not affiliated with Laravel. Licensed under MIT.

## Differences from PHP

The encoder rejects unsafe entry paths. The Rust DEFLATE backend can produce different
compressed bytes from PHP's zlib for the same payload.
