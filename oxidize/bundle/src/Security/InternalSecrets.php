<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Security;

use Symfony\Component\HttpFoundation\Request;

/**
 * The internal headers that carry the service secret (mode B): checked once,
 * then removed from the request, `$_SERVER`, `$_ENV` and the process
 * environment, so the rest of the request (the profiler, error pages, error
 * trackers, header logging) never sees the secret.
 *
 * The outcome of the check is kept as a request attribute holding an instance
 * of this class, which client input or route defaults cannot produce.
 */
final class InternalSecrets
{
    /** Request headers that may carry a secret; the Rust server strips them from client requests. */
    public const HEADERS = ['x-oxidize-secret', 'x-oxidize-authorize', 'x-oxidize-scope', 'x-oxidize-admin'];

    public const ATTRIBUTE = '_oxidize_internal_secrets';

    /** @param array<string, bool> $verified header => matched the secret */
    private function __construct(private readonly array $verified)
    {
    }

    /**
     * Checks every internal header against `$secret`, records the outcome on
     * the request and removes the headers. Idempotent: a second call keeps the
     * first outcome.
     */
    public static function capture(Request $request, string $secret): self
    {
        $existing = $request->attributes->get(self::ATTRIBUTE);
        if ($existing instanceof self) {
            return $existing;
        }
        $verified = [];
        foreach (self::HEADERS as $header) {
            $given = $request->headers->get($header);
            $verified[$header] = null !== $given && '' !== $secret && hash_equals($secret, $given);
        }
        self::strip($request);
        $request->attributes->set(self::ATTRIBUTE, $captured = new self($verified));

        return $captured;
    }

    /** Whether `$header` carried the right secret (headers are checked and removed on first use). */
    public static function verify(Request $request, string $header, string $secret): bool
    {
        return self::capture($request, $secret)->verified[strtolower($header)] ?? false;
    }

    /** Whether any internal header carried the right secret. */
    public function any(): bool
    {
        return \in_array(true, $this->verified, true);
    }

    /** Removes every internal header from the request and the globals. */
    public static function strip(Request $request): void
    {
        foreach (self::HEADERS as $header) {
            $request->headers->remove($header);
            $name = 'HTTP_'.strtoupper(str_replace('-', '_', $header));
            $request->server->remove($name);
            unset($_SERVER[$name], $_ENV[$name]);
            if (false !== getenv($name)) {
                // Best effort: under php-fpm getenv() may still read the FastCGI param.
                putenv($name);
            }
        }
    }
}
