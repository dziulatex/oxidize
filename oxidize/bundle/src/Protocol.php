<?php

declare(strict_types=1);

namespace Oxidize\Bundle;

use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Response;

/**
 * The version of the protocol between this bundle and the Rust side
 * (`oxidize::PROTOCOL_VERSION`): the mode B server's internal requests
 * (request scope frames, the authorization replay, the service endpoint, the
 * access map) and the mode A extension's `Oxidize\Kernel` API.
 *
 * The server names its version in every internal request (the
 * `x-oxidize-protocol` header; the `protocol` field of a scope's meta frame)
 * and the bundle answers with its own (the `X-Oxidize-Protocol` header; the
 * `protocol` field of the `opened` frame). A request of another version (or
 * none: a server from before the handshake) is refused with 409 naming both
 * versions; the server refuses replies of another version. The bundle and
 * the Rust binary must be deployed together; bump both constants with every
 * incompatible change.
 */
final class Protocol
{
    public const VERSION = 1;
    public const HEADER = 'x-oxidize-protocol';

    /** Why a server speaking `$given` cannot be served, or null when it can. */
    public static function mismatch(mixed $given, string $peer = 'oxidize-server', string $deploy = 'server'): ?string
    {
        if (\is_string($given) && '' !== trim($given) && ctype_digit(trim($given))) {
            $given = (int) trim($given);
        }
        if (self::VERSION === $given) {
            return null;
        }
        $theirs = null === $given || '' === $given
            ? 'no protocol version (older than the version handshake)'
            : 'protocol '.(\is_scalar($given) ? (string) $given : get_debug_type($given));

        return \sprintf('Oxidize protocol mismatch: the Symfony bundle speaks protocol %d, %s %s; deploy the bundle and the %s together', self::VERSION, $peer, $theirs, $deploy);
    }

    /** The version named by an internal request's header (null: none). */
    public static function ofRequest(Request $request): ?string
    {
        return $request->headers->get(self::HEADER);
    }

    /**
     * 409 for a request of another protocol version (logged), or null when
     * the request's version is this bundle's.
     */
    public static function refuse(Request $request): ?JsonResponse
    {
        $error = self::mismatch(self::ofRequest($request));
        if (null === $error) {
            return null;
        }
        error_log($error);

        return self::stamp(new JsonResponse(['ok' => false, 'error' => $error, 'protocol' => self::VERSION], 409));
    }

    /** Names this bundle's version on a response to the server. */
    public static function stamp(Response $response): Response
    {
        $response->headers->set(self::HEADER, (string) self::VERSION);

        return $response;
    }

    /**
     * Mode A: the loaded extension must speak this bundle's protocol. Throws
     * in debug (dev), logs once per process otherwise (prod keeps serving).
     * Nothing to check without the extension (mode B over php-fpm without it,
     * unit tests).
     *
     * @param (\Closure(): mixed)|null $version reads the extension's version (tests)
     */
    public static function checkExtension(bool $debug, ?\Closure $version = null): ?string
    {
        static $logged = false;
        if (null === $version) {
            if (!class_exists(\Oxidize\Kernel::class, false)) {
                return null;
            }
            $version = static fn () => method_exists(\Oxidize\Kernel::class, 'protocolVersion') ? \Oxidize\Kernel::protocolVersion() : null;
        }
        $error = self::mismatch($version(), 'the Oxidize PHP extension', 'extension');
        if (null === $error) {
            return null;
        }
        if ($debug) {
            throw new \LogicException($error);
        }
        if (!$logged) {
            $logged = true;
            error_log($error);
        }

        return $error;
    }
}
