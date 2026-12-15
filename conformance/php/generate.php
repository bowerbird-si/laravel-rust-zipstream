<?php

declare(strict_types=1);

date_default_timezone_set('UTC');

require __DIR__ . '/vendor/autoload.php';

use Composer\InstalledVersions;
use Illuminate\Config\Repository as ConfigRepository;
use Illuminate\Container\Container;
use Illuminate\Events\Dispatcher;
use STS\ZipStream\Builder;
use STS\ZipStream\Events\ZipStreamed;
use STS\ZipStream\Events\ZipStreaming;
use STS\ZipStream\Exceptions\FilenameMissingException;
use STS\ZipStream\Factory;
use STS\ZipStream\Models\TempFile;
use ZipStream\CompressionMethod;
use ZipStream\Exception\DosTimeOverflowException;
use ZipStream\Exception\FileNotFoundException;
use ZipStream\Exception\FileSizeIncorrectException;
use ZipStream\Exception\SimulationFileUnknownException;
use ZipStream\OperationMode;
use ZipStream\ZipStream;

// Minimal global helpers expected by stechstudio/laravel-zipstream and config/zipstream.php.
if (!function_exists('app')) {
    function app(?string $abstract = null, array $parameters = []): mixed
    {
        $container = Container::getInstance();
        if ($abstract === null) {
            return $container;
        }
        return $container->make($abstract, $parameters);
    }
}

if (!function_exists('config')) {
    function config(array|string|null $key = null, mixed $default = null): mixed
    {
        $repo = Container::getInstance()->make('config');
        if ($key === null) {
            return $repo;
        }
        if (is_array($key)) {
            $repo->set($key);
            return null;
        }
        return $repo->get($key, $default);
    }
}

if (!function_exists('storage_path')) {
    function storage_path(string $path = ''): string
    {
        return '/var/www/storage' . ($path !== '' ? '/' . ltrim($path, '/') : '');
    }
}

if (!function_exists('event')) {
    function event(object $event): array
    {
        return Container::getInstance()->make('events')->dispatch($event);
    }
}

$root = dirname(__DIR__, 2);
$casesDir = $root . '/conformance/cases';
$fixturesDir = $root . '/conformance/fixtures';
$vendorLaravelZipstream = __DIR__ . '/vendor/stechstudio/laravel-zipstream';

if (!is_dir($fixturesDir)) {
    mkdir($fixturesDir, 0o755, true);
}

// Clear ZIPSTREAM_* / AWS_* / APP_NAME env vars so config defaults are pure.
foreach (['ZIPSTREAM_', 'AWS_', 'APP_NAME'] as $prefix) {
    foreach (array_keys($_ENV) as $key) {
        if (str_starts_with((string) $key, $prefix)) {
            unset($_ENV[$key]);
            putenv((string) $key);
        }
    }
    foreach (array_keys($_SERVER) as $key) {
        if (str_starts_with((string) $key, $prefix)) {
            unset($_SERVER[$key]);
        }
    }
}

$tmpDir = sys_get_temp_dir() . '/zipstream-conformance-' . getmypid();
mkdir($tmpDir, 0o700, true);

/**
 * Parse a ZIP archive structurally and verify extraction with ZipArchive.
 *
 * @return array<string, mixed>
 */
function inspectZip(string $bytes, string $tmpDir, bool $includeTimestamps = true): array
{
    $len = strlen($bytes);

    // Find End of Central Directory (signature 0x06054b50) from the tail.
    $eocdPos = false;
    $searchStart = max(0, $len - 65557);
    for ($i = $len - 22; $i >= $searchStart; $i--) {
        if (substr($bytes, $i, 4) === "\x50\x4b\x05\x06") {
            $commentLen = unpack('v', substr($bytes, $i + 20, 2))[1];
            if ($i + 22 + $commentLen === $len) {
                $eocdPos = $i;
                break;
            }
        }
    }
    if ($eocdPos === false) {
        throw new RuntimeException('Could not locate EOCD in generated ZIP');
    }

    $eocdUnpacked = unpack(
        'Vsig/vdisk/vcd_disk/ventries_disk/ventries_total/Vcd_size/Vcd_offset/vcomment_len',
        substr($bytes, $eocdPos, 22)
    );
    $archiveComment = substr($bytes, $eocdPos + 22, $eocdUnpacked['comment_len']);

    $hasZip64Locator = $eocdPos >= 20 && substr($bytes, $eocdPos - 20, 4) === "\x50\x4b\x06\x07";
    $hasZip64Eocd = false;
    if ($hasZip64Locator) {
        $loc = unpack('Vsig/Vdisk/Poffset/Vtotal_disks', substr($bytes, $eocdPos - 20, 20));
        $z64Offset = $loc['offset'];
        if ($z64Offset >= 0 && $z64Offset + 4 <= $len && substr($bytes, $z64Offset, 4) === "\x50\x4b\x06\x06") {
            $hasZip64Eocd = true;
        }
    }

    // Parse Central Directory entries.
    $cdOffset = $eocdUnpacked['cd_offset'];
    $cdEnd = $cdOffset + $eocdUnpacked['cd_size'];
    $pos = $cdOffset;
    $entries = [];

    // Verify extraction using ZipArchive.
    $zipFile = $tmpDir . '/verify-' . md5($bytes) . '.zip';
    file_put_contents($zipFile, $bytes);
    $za = new ZipArchive();
    $opened = $za->open($zipFile);
    if ($opened !== true) {
        throw new RuntimeException("ZipArchive failed to open generated ZIP (code $opened)");
    }

    $idx = 0;
    while ($pos < $cdEnd) {
        if (substr($bytes, $pos, 4) !== "\x50\x4b\x01\x02") {
            throw new RuntimeException("Expected Central Directory header at offset $pos");
        }
        $cd = unpack(
            'Vsig/vversion_made_by/vversion_needed/vflags/vmethod/vdos_time/vdos_date/Vcrc/Vcomp_size/Vuncomp_size/vname_len/vextra_len/vcomment_len/vdisk_start/vinternal_attr/Vexternal_attr/Vlocal_offset',
            substr($bytes, $pos, 46)
        );
        $name = substr($bytes, $pos + 46, $cd['name_len']);
        $cdExtra = substr($bytes, $pos + 46 + $cd['name_len'], $cd['extra_len']);
        $comment = substr($bytes, $pos + 46 + $cd['name_len'] + $cd['extra_len'], $cd['comment_len']);
        $pos += 46 + $cd['name_len'] + $cd['extra_len'] + $cd['comment_len'];

        // Parse matching Local File Header.
        $lfhOffset = $cd['local_offset'];
        if (substr($bytes, $lfhOffset, 4) !== "\x50\x4b\x03\x04") {
            throw new RuntimeException("Expected Local File Header at offset $lfhOffset");
        }
        $lfh = unpack(
            'Vsig/vversion_needed/vflags/vmethod/vdos_time/vdos_date/Vcrc/Vcomp_size/Vuncomp_size/vname_len/vextra_len',
            substr($bytes, $lfhOffset, 30)
        );
        $lfhName = substr($bytes, $lfhOffset + 30, $lfh['name_len']);
        $lfhExtra = substr($bytes, $lfhOffset + 30 + $lfh['name_len'], $lfh['extra_len']);
        $dataStart = $lfhOffset + 30 + $lfh['name_len'] + $lfh['extra_len'];

        $lfhExtraTags = parseExtraTags($lfhExtra);
        $cdExtraTags = parseExtraTags($cdExtra);

        $hasZeroHeader = ($lfh['flags'] & 0x0008) !== 0;
        $hasEfs = ($lfh['flags'] & 0x0800) !== 0;

        // Check data descriptor immediately after compressed data when bit 3 is set.
        $ddInfo = null;
        if ($hasZeroHeader) {
            $ddOffset = $dataStart + $cd['comp_size'];
            if (substr($bytes, $ddOffset, 4) !== "\x50\x4b\x07\x08") {
                throw new RuntimeException("Expected Data Descriptor signature at offset $ddOffset");
            }
            $isZip64Dd = $lfh['version_needed'] >= 45;
            if ($isZip64Dd) {
                $dd = unpack('Vsig/Vcrc/Pcomp_size/Puncomp_size', substr($bytes, $ddOffset, 24));
            } else {
                $dd = unpack('Vsig/Vcrc/Vcomp_size/Vuncomp_size', substr($bytes, $ddOffset, 16));
            }
            $ddInfo = [
                'zip64' => $isZip64Dd,
                'crc32' => sprintf('%08x', $dd['crc']),
                'compressed_size' => $dd['comp_size'],
                'uncompressed_size' => $dd['uncomp_size'],
            ];
        }

        // Verify extraction via ZipArchive.
        $extracted = $za->getFromIndex($idx);
        if ($extracted === false) {
            throw new RuntimeException("ZipArchive failed to extract index $idx ($name)");
        }
        $isDir = str_ends_with($name, '/');

        $entryRecord = [
            'name' => $name,
            'lfh_name' => $lfhName,
            'comment' => $comment,
            'is_directory' => $isDir,
            'version_made_by' => $cd['version_made_by'],
            'version_needed' => $cd['version_needed'],
            'lfh_version_needed' => $lfh['version_needed'],
            'flags' => $cd['flags'],
            'has_zero_header' => $hasZeroHeader,
            'has_efs' => $hasEfs,
            'compression_method' => $cd['method'],
            'crc32' => sprintf('%08x', $cd['crc']),
            'uncompressed_size' => $cd['uncomp_size'],
            'lfh_crc32' => sprintf('%08x', $lfh['crc']),
            'lfh_compressed_size' => $lfh['comp_size'],
            'lfh_uncompressed_size' => $lfh['uncomp_size'],
            'external_attributes' => $cd['external_attr'],
            'lfh_extra_tags' => $lfhExtraTags,
            'cd_extra_tags' => $cdExtraTags,
            'data_descriptor' => $ddInfo,
            'extracted_size' => strlen($extracted),
            'extracted_sha256' => hash('sha256', $extracted),
        ];

        // For STORE entries, compressed size and exact archive offsets are compressor-independent.
        if ($cd['method'] === 0) {
            $entryRecord['compressed_size'] = $cd['comp_size'];
        }

        if ($includeTimestamps) {
            $entryRecord['dos_time'] = $cd['dos_time'];
            $entryRecord['dos_date'] = $cd['dos_date'];
        }

        $entries[] = $entryRecord;
        $idx++;
    }

    $za->close();
    @unlink($zipFile);

    $allStore = true;
    foreach ($entries as $e) {
        if ($e['compression_method'] !== 0) {
            $allStore = false;
            break;
        }
    }

    $result = [
        'entry_count' => $eocdUnpacked['entries_total'],
        'archive_comment' => $archiveComment,
        'has_zip64_eocd' => $hasZip64Eocd,
        'has_zip64_locator' => $hasZip64Locator,
        'entries' => $entries,
    ];
    if ($allStore) {
        $result['total_bytes'] = $len;
    }

    return $result;
}

/**
 * @return list<int>
 */
function parseExtraTags(string $extra): array
{
    $tags = [];
    $pos = 0;
    $len = strlen($extra);
    while ($pos + 4 <= $len) {
        $hdr = unpack('vtag/vsize', substr($extra, $pos, 4));
        $tags[] = $hdr['tag'];
        $pos += 4 + $hdr['size'];
    }
    return $tags;
}

function parseCompressionMethod(string $name): CompressionMethod
{
    return match (strtolower($name)) {
        'store' => CompressionMethod::STORE,
        'deflate' => CompressionMethod::DEFLATE,
        default => throw new InvalidArgumentException("Unknown compression method: $name"),
    };
}

function writeJson(string $path, array $data): void
{
    file_put_contents(
        $path,
        json_encode($data, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE) . "\n"
    );
}

try {
    // -----------------------------------------------------------------------
    // 1. config-defaults.json
    // -----------------------------------------------------------------------
    $defaultConfig = require $vendorLaravelZipstream . '/config/zipstream.php';
    $configCasesInput = json_decode(
        (string) file_get_contents($casesDir . '/config-defaults.json'),
        true,
        512,
        JSON_THROW_ON_ERROR
    );

    $configFixtures = [];
    foreach ($configCasesInput['cases'] as $case) {
        $key = $case['key'];
        $val = $defaultConfig;
        foreach (explode('.', $key) as $segment) {
            $val = $val[$segment];
        }
        $configFixtures[] = [
            'id' => $case['id'],
            'key' => $key,
            'default' => $val,
        ];
    }

    // -----------------------------------------------------------------------
    // 2. zipstream-core.json (maennchen/zipstream-php 3.2.2)
    // -----------------------------------------------------------------------
    $coreCasesInput = json_decode(
        (string) file_get_contents($casesDir . '/zipstream-core.json'),
        true,
        512,
        JSON_THROW_ON_ERROR
    );

    $coreFixtures = [];
    foreach ($coreCasesInput['cases'] as $case) {
        $id = $case['id'];
        $kind = $case['kind'];

        if ($kind === 'archive') {
            $opts = $case['options'];
            $mem = fopen('php://memory', 'rw+');
            $zip = new ZipStream(
                operationMode: OperationMode::NORMAL,
                comment: $opts['comment'],
                outputStream: $mem,
                defaultCompressionMethod: parseCompressionMethod($opts['default_compression_method']),
                defaultDeflateLevel: (int) $opts['default_deflate_level'],
                enableZip64: (bool) $opts['enable_zip64'],
                defaultEnableZeroHeader: (bool) $opts['default_enable_zero_header'],
                sendHttpHeaders: false,
            );

            foreach ($case['entries'] as $entry) {
                $ts = new DateTimeImmutable($entry['timestamp']);
                if ($entry['type'] === 'directory') {
                    $zip->addDirectory(
                        fileName: $entry['name'],
                        comment: $entry['comment'] ?? '',
                        lastModificationDateTime: $ts,
                    );
                } else {
                    $zip->addFile(
                        fileName: $entry['name'],
                        data: $entry['data'],
                        comment: $entry['comment'] ?? '',
                        compressionMethod: isset($entry['compression_method'])
                            ? parseCompressionMethod($entry['compression_method'])
                            : null,
                        deflateLevel: $entry['deflate_level'] ?? null,
                        lastModificationDateTime: $ts,
                        maxSize: $entry['max_size'] ?? null,
                        exactSize: $entry['exact_size'] ?? null,
                        enableZeroHeader: $entry['enable_zero_header'] ?? null,
                    );
                }
            }

            $zip->finish();
            rewind($mem);
            $bytes = stream_get_contents($mem);
            fclose($mem);

            $coreFixtures[] = [
                'id' => $id,
                'kind' => $kind,
                'archive' => inspectZip($bytes, $tmpDir, includeTimestamps: true),
            ];
        } elseif ($kind === 'simulate') {
            $opts = $case['options'];
            $mode = $case['mode'] === 'strict' ? OperationMode::SIMULATE_STRICT : OperationMode::SIMULATE_LAX;
            $mem = fopen('php://memory', 'rw+');
            $zip = new ZipStream(
                operationMode: $mode,
                comment: $opts['comment'],
                outputStream: $mem,
                defaultCompressionMethod: parseCompressionMethod($opts['default_compression_method']),
                defaultDeflateLevel: (int) $opts['default_deflate_level'],
                enableZip64: (bool) $opts['enable_zip64'],
                defaultEnableZeroHeader: (bool) $opts['default_enable_zero_header'],
                sendHttpHeaders: false,
            );

            foreach ($case['entries'] as $entry) {
                $ts = new DateTimeImmutable($entry['timestamp']);
                if ($entry['type'] === 'directory') {
                    $zip->addDirectory(
                        fileName: $entry['name'],
                        comment: $entry['comment'] ?? '',
                        lastModificationDateTime: $ts,
                    );
                } else {
                    $zip->addFile(
                        fileName: $entry['name'],
                        data: $entry['data'],
                        comment: $entry['comment'] ?? '',
                        compressionMethod: isset($entry['compression_method'])
                            ? parseCompressionMethod($entry['compression_method'])
                            : null,
                        deflateLevel: $entry['deflate_level'] ?? null,
                        lastModificationDateTime: $ts,
                        maxSize: $entry['max_size'] ?? null,
                        exactSize: $entry['exact_size'] ?? null,
                        enableZeroHeader: $entry['enable_zero_header'] ?? null,
                    );
                }
            }

            $predictedSize = $zip->finish();
            $bytesAfterSimulate = ftell($mem);
            $zip->executeSimulation();
            rewind($mem);
            $bytes = stream_get_contents($mem);
            fclose($mem);

            $rec = [
                'id' => $id,
                'kind' => $kind,
                'mode' => $case['mode'],
                'bytes_written_during_simulate' => $bytesAfterSimulate,
                'predicted_matches_actual' => $predictedSize === strlen($bytes),
                'archive' => inspectZip($bytes, $tmpDir, includeTimestamps: true),
            ];
            if ($opts['default_compression_method'] === 'store') {
                $rec['predicted_size'] = $predictedSize;
            }
            $coreFixtures[] = $rec;
        } elseif ($kind === 'http_headers') {
            $headers = [];
            $mem = fopen('php://memory', 'rw+');
            $zip = new ZipStream(
                outputStream: $mem,
                sendHttpHeaders: true,
                httpHeaderCallback: static function (string $h) use (&$headers): void {
                    $headers[] = $h;
                },
                outputName: $case['output_name'],
                contentDisposition: $case['content_disposition'],
                contentType: $case['content_type'],
            );
            $zip->addFile(
                fileName: 'a.txt',
                data: 'x',
                lastModificationDateTime: new DateTimeImmutable('2026-01-15T12:30:44Z'),
            );
            $zip->finish();
            fclose($mem);

            $coreFixtures[] = [
                'id' => $id,
                'kind' => $kind,
                'headers' => $headers,
            ];
        } elseif ($kind === 'from_path') {
            $diskPath = $tmpDir . '/disk-input.txt';
            file_put_contents($diskPath, $case['data']);
            $mem = fopen('php://memory', 'rw+');
            $zip = new ZipStream(
                outputStream: $mem,
                defaultCompressionMethod: CompressionMethod::STORE,
                sendHttpHeaders: false,
            );
            $zip->addFileFromPath(
                fileName: $case['name'],
                path: $diskPath,
                lastModificationDateTime: new DateTimeImmutable($case['timestamp']),
            );
            $zip->finish();
            rewind($mem);
            $bytes = stream_get_contents($mem);
            fclose($mem);
            @unlink($diskPath);

            $coreFixtures[] = [
                'id' => $id,
                'kind' => $kind,
                'archive' => inspectZip($bytes, $tmpDir, includeTimestamps: true),
            ];
        } elseif ($kind === 'from_stream') {
            $in = fopen('php://memory', 'rw+');
            fwrite($in, $case['data']);
            rewind($in);

            $mem = fopen('php://memory', 'rw+');
            $zip = new ZipStream(
                outputStream: $mem,
                defaultCompressionMethod: CompressionMethod::STORE,
                sendHttpHeaders: false,
            );
            $zip->addFileFromStream(
                fileName: $case['name'],
                stream: $in,
                lastModificationDateTime: new DateTimeImmutable($case['timestamp']),
            );
            $zip->finish();
            rewind($mem);
            $bytes = stream_get_contents($mem);
            fclose($mem);
            fclose($in);

            $coreFixtures[] = [
                'id' => $id,
                'kind' => $kind,
                'archive' => inspectZip($bytes, $tmpDir, includeTimestamps: true),
            ];
        } elseif ($kind === 'error') {
            $scenario = $case['scenario'];
            $exceptionClass = null;
            try {
                $mem = fopen('php://memory', 'rw+');
                if ($scenario === 'dos_time_overflow') {
                    $zip = new ZipStream(outputStream: $mem, sendHttpHeaders: false);
                    $zip->addFile(
                        fileName: 'old.txt',
                        data: 'old',
                        lastModificationDateTime: new DateTimeImmutable($case['timestamp']),
                    );
                } elseif ($scenario === 'exact_size_mismatch') {
                    $zip = new ZipStream(outputStream: $mem, sendHttpHeaders: false);
                    $zip->addFile(
                        fileName: 'short.txt',
                        data: $case['data'],
                        exactSize: (int) $case['exact_size'],
                        lastModificationDateTime: new DateTimeImmutable('2026-01-15T12:30:44Z'),
                    );
                } elseif ($scenario === 'simulate_strict_unknown') {
                    $zip = new ZipStream(
                        operationMode: OperationMode::SIMULATE_STRICT,
                        outputStream: $mem,
                        defaultCompressionMethod: CompressionMethod::DEFLATE,
                        sendHttpHeaders: false,
                    );
                    $zip->addFile(
                        fileName: 'deflated.txt',
                        data: 'hello',
                        lastModificationDateTime: new DateTimeImmutable('2026-01-15T12:30:44Z'),
                    );
                } elseif ($scenario === 'file_not_found') {
                    $zip = new ZipStream(outputStream: $mem, sendHttpHeaders: false);
                    $zip->addFileFromPath('missing.txt', $tmpDir . '/definitely-does-not-exist.txt');
                } elseif ($scenario === 'finish_twice') {
                    $zip = new ZipStream(outputStream: $mem, sendHttpHeaders: false);
                    $zip->finish();
                    $zip->finish();
                } else {
                    throw new InvalidArgumentException("Unknown error scenario: $scenario");
                }
                fclose($mem);
            } catch (Throwable $e) {
                $exceptionClass = $e::class;
            }

            if ($exceptionClass === null) {
                throw new RuntimeException("Expected exception for scenario $scenario");
            }
            $coreFixtures[] = [
                'id' => $id,
                'kind' => $kind,
                'scenario' => $scenario,
                'exception' => $exceptionClass,
            ];
        }
    }

    // -----------------------------------------------------------------------
    // 3. laravel-builder.json (stechstudio/laravel-zipstream 5.15.0)
    // -----------------------------------------------------------------------
    $container = new Container();
    Container::setInstance($container);
    $events = new Dispatcher($container);
    $container->instance('events', $events);
    $container->singleton(Factory::class, static fn () => new Factory());

    $builderCasesInput = json_decode(
        (string) file_get_contents($casesDir . '/laravel-builder.json'),
        true,
        512,
        JSON_THROW_ON_ERROR
    );

    $setConfig = static function (array $overrides) use ($container, $defaultConfig): void {
        $cfg = array_replace_recursive($defaultConfig, $overrides);
        $container->instance('config', new ConfigRepository(['zipstream' => $cfg]));
    };

    $builderFixtures = [];
    foreach ($builderCasesInput['cases'] as $case) {
        $id = $case['id'];
        $kind = $case['kind'];
        $setConfig($case['config'] ?? []);

        if ($kind === 'name') {
            $builder = new Builder();
            if ($case['input'] !== null) {
                $builder->setName($case['input']);
            }
            $builderFixtures[] = [
                'id' => $id,
                'kind' => $kind,
                'output_name' => $builder->getOutputName(),
            ];
        } elseif ($kind === 'error') {
            $exceptionClass = null;
            try {
                if ($case['scenario'] === 'raw_missing_filename') {
                    new TempFile('raw content without zip path');
                }
            } catch (Throwable $e) {
                $exceptionClass = $e::class;
            }
            $builderFixtures[] = [
                'id' => $id,
                'kind' => $kind,
                'scenario' => $case['scenario'],
                'exception' => $exceptionClass,
            ];
        } elseif ($kind === 'build' || $kind === 'predict') {
            $builder = (new Builder())->setName($case['output_name']);
            if (!empty($case['comment'])) {
                $builder->setComment($case['comment']);
            }
            foreach ($case['directories'] ?? [] as $dir) {
                $builder->addDirectory($dir);
            }

            $createdLocal = [];
            foreach ($case['items'] as $item) {
                if ($item['kind'] === 'raw') {
                    $file = new TempFile($item['data'], $item['zip_path']);
                    if (!empty($item['comment'])) {
                        $file->setComment($item['comment']);
                    }
                    $builder->add($file);
                } elseif ($item['kind'] === 'local') {
                    $path = $tmpDir . '/' . $item['filename'];
                    file_put_contents($path, $item['data']);
                    $createdLocal[] = $path;
                    $builder->add($path, $item['zip_path']);
                }
            }

            $canPredict = $builder->canPredictZipSize();
            $outDir = $tmpDir . '/out-' . $id;
            mkdir($outDir, 0o700, true);
            $size = $builder->saveTo($outDir);
            $outFile = $outDir . '/' . $builder->getOutputName();
            $bytes = (string) file_get_contents($outFile);
            @unlink($outFile);
            @rmdir($outDir);
            foreach ($createdLocal as $p) {
                @unlink($p);
            }

            $rec = [
                'id' => $id,
                'kind' => $kind,
                'output_name' => $builder->getOutputName(),
                'can_predict_zip_size' => $canPredict,
                'reported_size_matches_bytes' => $size === strlen($bytes),
                'final_size_matches_bytes' => $builder->getFinalSize() === strlen($bytes),
                'zip_paths' => $builder->getFiles()->map->getZipPath()->values()->all(),
                'archive' => inspectZip($bytes, $tmpDir, includeTimestamps: false),
            ];
            if (($case['config']['compression_method'] ?? 'store') === 'store') {
                $rec['exact_size'] = $size;
            }
            $builderFixtures[] = $rec;
        } elseif ($kind === 'save_and_cache') {
            $builder = (new Builder())->setName($case['output_name']);
            foreach ($case['items'] as $item) {
                $builder->addRaw($item['data'], $item['zip_path']);
            }
            $cacheFile = $tmpDir . '/cache-' . $id . '.zip';
            $saveDir = $tmpDir . '/save-' . $id;
            mkdir($saveDir, 0o700, true);

            $streamingFired = 0;
            $streamedFired = 0;
            $thenSize = null;
            $events->listen(ZipStreaming::class, static function () use (&$streamingFired): void {
                $streamingFired++;
            });
            $events->listen(ZipStreamed::class, static function () use (&$streamedFired): void {
                $streamedFired++;
            });

            $builder->cache($cacheFile)->then(static function ($b, $z, int $s) use (&$thenSize): void {
                $thenSize = $s;
            });
            $size = $builder->saveTo($saveDir);
            $savedPath = $saveDir . '/' . $builder->getOutputName();
            $savedBytes = (string) file_get_contents($savedPath);
            $cachedBytes = (string) file_get_contents($cacheFile);

            @unlink($savedPath);
            @rmdir($saveDir);
            @unlink($cacheFile);

            $builderFixtures[] = [
                'id' => $id,
                'kind' => $kind,
                'saved_equals_cached' => $savedBytes === $cachedBytes,
                'exact_size' => $size,
                'then_size_matches' => $thenSize === $size,
                'streaming_event_count' => $streamingFired,
                'streamed_event_count' => $streamedFired,
                'archive' => inspectZip($savedBytes, $tmpDir, includeTimestamps: false),
            ];
        } elseif ($kind === 'fingerprint') {
            $b1 = (new Builder())
                ->setName($case['output_name'])
                ->setComment($case['comment'])
                ->setMeta($case['meta']);
            foreach ($case['items'] as $item) {
                $b1->addRaw($item['data'], $item['zip_path']);
            }

            // Reversed item order & meta key order must yield the exact same fingerprint.
            $b2 = (new Builder())
                ->setName($case['output_name'])
                ->setComment($case['comment'])
                ->setMeta(array_reverse($case['meta'], true));
            foreach (array_reverse($case['items']) as $item) {
                $b2->addRaw($item['data'], $item['zip_path']);
            }

            $builderFixtures[] = [
                'id' => $id,
                'kind' => $kind,
                'fingerprint' => $b1->getFingerprint(),
                'order_independent' => $b1->getFingerprint() === $b2->getFingerprint(),
            ];
        }
    }

    writeJson($fixturesDir . '/config-defaults.json', [
        'schema' => 1,
        'cases' => $configFixtures,
    ]);
    writeJson($fixturesDir . '/zipstream-core.json', [
        'schema' => 1,
        'cases' => $coreFixtures,
    ]);
    writeJson($fixturesDir . '/laravel-builder.json', [
        'schema' => 1,
        'cases' => $builderFixtures,
    ]);

    $packages = [];
    foreach ([
        'maennchen/zipstream-php',
        'stechstudio/laravel-zipstream',
        'illuminate/config',
        'illuminate/container',
        'illuminate/events',
        'illuminate/filesystem',
        'illuminate/support',
        'symfony/http-foundation',
    ] as $pkg) {
        if (InstalledVersions::isInstalled($pkg)) {
            $packages[$pkg] = InstalledVersions::getPrettyVersion($pkg);
        }
    }
    ksort($packages);

    writeJson($fixturesDir . '/manifest.json', [
        'format_version' => 1,
        'generator' => 'conformance/php/generate.php',
        'php' => PHP_VERSION,
        'packages' => $packages,
        'files' => [
            'config-defaults.json' => count($configFixtures),
            'zipstream-core.json' => count($coreFixtures),
            'laravel-builder.json' => count($builderFixtures),
        ],
        'total_cases' => count($configFixtures) + count($coreFixtures) + count($builderFixtures),
    ]);
} finally {
    $it = new RecursiveIteratorIterator(
        new RecursiveDirectoryIterator($tmpDir, FilesystemIterator::SKIP_DOTS),
        RecursiveIteratorIterator::CHILD_FIRST
    );
    foreach ($it as $file) {
        if ($file->isDir()) {
            @rmdir($file->getPathname());
        } else {
            @unlink($file->getPathname());
        }
    }
    @rmdir($tmpDir);
}
