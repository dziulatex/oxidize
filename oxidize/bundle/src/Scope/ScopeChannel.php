<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Scope;

/**
 * The PHP end of a php-fpm request scope (see `fpm_scope.rs` in oxidize-server):
 * one FastCGI request used as a duplex channel.
 *
 * - Rust -> PHP: `php://input`, read unbuffered, in frames of 8 hex digits
 *   (the length) followed by the payload. php-fpm hands each frame over as
 *   soon as Rust wrote it.
 * - PHP -> Rust: the response body, one line per frame: 0x1E, JSON, "\n",
 *   flushed right away. Output produced between frames (an `echo`, a
 *   warning) is captured and dropped, so it never corrupts a frame. Every
 *   frame carries the scope's nonce (`n`, from Rust's meta frame, see
 *   bind()): output that escapes the buffers anyway can never pass for one.
 */
final class ScopeChannel
{
    public const MARK = "\x1e";
    public const CONTENT_TYPE = 'application/x-oxidize-scope';

    private const JSON = \JSON_THROW_ON_ERROR | \JSON_PRESERVE_ZERO_FRACTION | \JSON_UNESCAPED_SLASHES
        | \JSON_UNESCAPED_UNICODE | \JSON_INVALID_UTF8_SUBSTITUTE;

    /** @var resource */
    private $in;
    private ?int $level = null;
    private int $dropped = 0;
    private ?string $nonce = null;

    /**
     * @param resource|null              $in   the frames from Rust (default: php://input)
     * @param (\Closure(string): void)|null $out  writes and flushes (default: echo + flush())
     * @param int                        $base output buffer level to keep (tests run inside one)
     */
    public function __construct($in = null, private readonly ?\Closure $out = null, private readonly int $base = 0)
    {
        $this->in = $in ?? fopen('php://input', 'rb');
        // Unbuffered: a buffered read would wait for 8 KB that Rust may never send.
        stream_set_read_buffer($this->in, 0);
    }

    /** The next frame, or null once Rust closed its end. */
    public function read(): ?string
    {
        $head = $this->readExactly(8);
        if (null === $head) {
            return null;
        }
        if (!ctype_xdigit($head)) {
            throw new \UnexpectedValueException('malformed request scope frame');
        }

        return $this->readExactly((int) hexdec($head));
    }

    private function readExactly(int $length): ?string
    {
        $buffer = '';
        while (\strlen($buffer) < $length) {
            $chunk = fread($this->in, $length - \strlen($buffer));
            if (false === $chunk || '' === $chunk) {
                return null;
            }
            $buffer .= $chunk;
        }

        return $buffer;
    }

    /** The scope's nonce (32 hex digits, from Rust's meta frame), echoed in every frame. */
    public function bind(mixed $nonce): void
    {
        if (!\is_string($nonce) || 1 !== preg_match('/^[0-9a-f]{32}$/D', $nonce)) {
            throw new \InvalidArgumentException('the request scope meta frame has no valid nonce');
        }
        $this->nonce = $nonce;
    }

    /** Ends the output buffers and marks the response as a scope stream. */
    public function start(): void
    {
        while (ob_get_level() > $this->base) {
            if (!@ob_end_clean()) {
                break;
            }
        }
        if (null === $this->out) {
            header('Content-Type: '.self::CONTENT_TYPE);
        }
        $this->level = ob_get_level();
    }

    public function started(): bool
    {
        return null !== $this->level;
    }

    /** Bytes of stray output dropped so far. */
    public function dropped(): int
    {
        return $this->dropped;
    }

    /** Sends one frame now. */
    public function write(array $frame): void
    {
        if (null === $this->level) {
            throw new \LogicException('the request scope channel is not started');
        }
        if (null === $this->nonce) {
            throw new \LogicException('the request scope channel has no nonce');
        }
        while (ob_get_level() > $this->level) {
            $stray = ob_get_clean();
            if (false === $stray) {
                break;
            }
            $this->dropped += \strlen($stray);
        }
        $frame = ['n' => $this->nonce] + $frame;
        try {
            $line = self::MARK.json_encode($frame, self::JSON)."\n";
        } catch (\JsonException $e) {
            $error = ['ok' => false, 'error' => 'JSON encoding failed: '.$e->getMessage()];
            $line = self::MARK.json_encode(['n' => $this->nonce, 't' => $frame['t'] ?? 'reply', 'seq' => $frame['seq'] ?? null, 'r' => $error], self::JSON)."\n";
        }
        if (null !== $this->out) {
            ($this->out)($line);
        } else {
            echo $line;
            flush();
        }
        ob_start();
    }
}
