<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Scope;

/**
 * `php://` while a php-fpm request scope runs. The scope's FastCGI input is
 * the duplex channel from Rust, so PHP's own `php://input` would hand a
 * reader the channel's frames and then block until Rust ends the scope. This
 * wrapper replaces PHP's `php://` stream wrapper for the request: `php://input`
 * reads the original request body (as PHP would: empty for multipart), every
 * other `php://` stream (memory, temp, output, stdout, stderr, filter, fd) is
 * opened by PHP's own wrapper and passed through. ScopeChannel opened its
 * handle before the wrapper was installed, so it keeps reading the channel.
 *
 * A `php://filter/.../resource=php://input` reads the channel, not the body;
 * use `php://input` or `$request->getContent()`.
 */
final class ScopeInputStream
{
    /** @var resource|null set by PHP for fopen() calls with a context */
    public $context;

    /** @var resource|null PHP's own stream this one passes through to */
    private $handle;

    private static ?string $body = null;

    /** Replaces `php://` until uninstall() (or the end of the PHP request). */
    public static function install(string $body): void
    {
        if (!self::installed()) {
            stream_wrapper_unregister('php');
            stream_wrapper_register('php', self::class);
        }
        self::$body = $body;
    }

    public static function uninstall(): void
    {
        if (self::installed()) {
            stream_wrapper_restore('php');
        }
        self::$body = null;
    }

    public static function installed(): bool
    {
        return null !== self::$body;
    }

    /**
     * Runs $open with PHP's own `php://` wrapper registered.
     *
     * @template T
     *
     * @param \Closure(): T $open
     *
     * @return T
     */
    private static function native(\Closure $open): mixed
    {
        stream_wrapper_restore('php');
        try {
            return $open();
        } finally {
            stream_wrapper_unregister('php');
            stream_wrapper_register('php', self::class);
        }
    }

    public function stream_open(string $path, string $mode, int $options, ?string &$openedPath): bool
    {
        $input = 0 === strcasecmp(rtrim($path, '/'), 'php://input');
        $body = self::$body ?? '';
        $context = $this->context;
        $handle = self::native(static function () use ($input, $body, $path, $mode, $options, $context) {
            if ($input) {
                $h = fopen('php://temp', 'w+b');
                if (false !== $h) {
                    fwrite($h, $body);
                    rewind($h);
                }

                return $h;
            }
            $quiet = 0 === ($options & \STREAM_REPORT_ERRORS);

            return \is_resource($context)
                ? ($quiet ? @fopen($path, $mode, false, $context) : fopen($path, $mode, false, $context))
                : ($quiet ? @fopen($path, $mode) : fopen($path, $mode));
        });
        if (!\is_resource($handle)) {
            return false;
        }
        $this->handle = $handle;

        return true;
    }

    public function stream_read(int $count): string|false
    {
        return fread($this->handle, $count);
    }

    public function stream_write(string $data): int
    {
        return (int) fwrite($this->handle, $data);
    }

    public function stream_eof(): bool
    {
        return feof($this->handle);
    }

    public function stream_tell(): int
    {
        return (int) ftell($this->handle);
    }

    public function stream_seek(int $offset, int $whence = \SEEK_SET): bool
    {
        return 0 === fseek($this->handle, $offset, $whence);
    }

    public function stream_flush(): bool
    {
        return fflush($this->handle);
    }

    /** @return array<int|string, int>|false */
    public function stream_stat(): array|false
    {
        return fstat($this->handle);
    }

    public function stream_truncate(int $size): bool
    {
        return ftruncate($this->handle, max(0, $size));
    }

    public function stream_lock(int $operation): bool
    {
        return flock($this->handle, $operation);
    }

    public function stream_set_option(int $option, int $arg1, ?int $arg2): bool
    {
        return match ($option) {
            \STREAM_OPTION_BLOCKING => stream_set_blocking($this->handle, (bool) $arg1),
            \STREAM_OPTION_READ_TIMEOUT => stream_set_timeout($this->handle, $arg1, (int) $arg2),
            \STREAM_OPTION_WRITE_BUFFER => 0 === stream_set_write_buffer($this->handle, (int) $arg2),
            default => false,
        };
    }

    /** @return resource|false */
    public function stream_cast(int $castAs)
    {
        return $this->handle ?? false;
    }

    public function stream_close(): void
    {
        if (\is_resource($this->handle)) {
            fclose($this->handle);
        }
        $this->handle = null;
    }

    /** `php://` streams have no stat (file_exists('php://memory') is false natively too). */
    public function url_stat(string $path, int $flags): array|false
    {
        return false;
    }
}
