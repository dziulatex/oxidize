<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Bridge;

use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\Security\Core\Authentication\Token\Storage\TokenStorageInterface;

/**
 * Converts HttpFoundation objects to the plain arrays the Rust side decodes.
 */
final class RequestPacker
{
    /** Headers PHP manages itself; Rust neither sees nor sets them. */
    private const OPAQUE_RESPONSE_HEADERS = ['set-cookie'];

    public function __construct(private readonly ?TokenStorageInterface $tokens = null)
    {
    }

    /** @return array<string, mixed> */
    public function request(Request $request): array
    {
        $params = [];
        // `_`-prefixed route params are Symfony's and Oxidize's defaults, except
        // the Rust route's own placeholders ({_locale}): those reach the handler,
        // as in mode B, where the server passes every path placeholder.
        $path = (string) $request->attributes->get('_oxidize_path', '');
        foreach ($request->attributes->get('_route_params', []) as $k => $v) {
            $k = (string) $k;
            $placeholder = str_starts_with($k, '_') && '' !== $path
                && 1 === preg_match('/\{!?'.preg_quote($k, '/').'[<?}]/', $path);
            if ((!str_starts_with($k, '_') || $placeholder) && \is_scalar($v)) {
                $params[$k] = (string) $v;
            }
        }
        $headers = [];
        foreach ($request->headers->all() as $name => $values) {
            $headers[strtolower((string) $name)] = implode(', ', $values);
        }
        $query = [];
        foreach ($request->query->all() as $k => $v) {
            if (\is_scalar($v)) {
                $query[(string) $k] = (string) $v;
            }
        }
        $user = $this->tokens?->getToken()?->getUser();

        return [
            'method' => $request->getMethod(),
            'path' => $request->getPathInfo(),
            'query' => $query,
            'headers' => $headers,
            'body' => $request->getContent(),
            'params' => $params,
            'user' => null === $user ? null : [
                'identifier' => $user->getUserIdentifier(),
                'roles' => array_values($user->getRoles()),
            ],
        ];
    }

    /** @return array{status: int, headers: array<string, string>, body: string}|null null when the body is not a string (streamed/binary) */
    public function response(Response $response): ?array
    {
        $body = $response->getContent();
        if (false === $body) {
            return null;
        }
        $headers = [];
        foreach ($response->headers->allPreserveCaseWithoutCookies() as $name => $values) {
            $lower = strtolower($name);
            if (!\in_array($lower, self::OPAQUE_RESPONSE_HEADERS, true)) {
                $headers[$lower] = implode(', ', $values);
            }
        }

        return ['status' => $response->getStatusCode(), 'headers' => $headers, 'body' => $body];
    }

    /**
     * Applies a response array from Rust to an existing Response, header by
     * header, so cookies and anything Rust did not touch survive.
     *
     * @param array{status: int, headers: array<string, string>, body: string} $packed
     * @param array{status: int, headers: array<string, string>, body: string} $before
     */
    public function apply(array $packed, array $before, Response $response): void
    {
        if ($packed['status'] !== $before['status']) {
            $response->setStatusCode($packed['status']);
        }
        if ($packed['body'] !== $before['body']) {
            $response->setContent($packed['body']);
        }
        foreach ($packed['headers'] as $name => $value) {
            if (($before['headers'][$name] ?? null) !== $value) {
                $response->headers->set($name, $value);
            }
        }
        foreach (array_diff_key($before['headers'], $packed['headers']) as $name => $_) {
            $response->headers->remove($name);
        }
    }
}
