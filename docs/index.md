# laravel-rust-zipstream

Rust port of [`stechstudio/laravel-zipstream`](https://github.com/stechstudio/laravel-zipstream) and [`maennchen/zipstream-php`](https://github.com/maennchen/ZipStream-PHP): streaming ZIP and ZIP64 archive downloads for Laravel for Rust.

It builds and streams ZIP and ZIP64 archives in bounded memory from raw bytes, local files, Laravel Storage disks, custom sources, and opt-in SSRF-guarded remote URLs, with upfront `Content-Length` prediction for stored archives and a framework-free core crate (`laravel-rust-zipstream-core`).

| If you want to… | Read |
| --- | --- |
| Install the package and stream your first ZIP download | [Getting started](getting-started.md) |
| Configure compression, conflicts, limits, and remote fetch policies | [Configuration](configuration.md) |
| Follow end-to-end recipes for routes, storage disks, caching, core usage, and custom sources | [Cookbook](cookbook.md) |
| Map PHP methods, config keys, and exceptions to Rust | [Migrating from PHP](migrating-from-php.md) |
| Diagnose entry-name, SSRF, size-limit, or extraction errors | [Troubleshooting](troubleshooting.md) |
| Review trust boundaries, zip-slip rejection, SSRF guards, and memory bounds | [Security](security.md) |

See the [README](../README.md#differences-from-php) for the summary of every deliberate difference from the PHP packages.

Community package, not affiliated with Laravel.
