<?php

declare(strict_types=1);

namespace Oxidize\Bundle\EventListener;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Protocol;
use Oxidize\Bundle\Scope\ScopeRequest;
use Oxidize\Bundle\Security\InternalSecrets;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpKernel\Event\RequestEvent;
use Symfony\Component\Security\Core\Exception\AccessDeniedException;

/**
 * Mode B: authorizes a Rust route that the Rust server wants to serve natively.
 *
 * The server replays the request (same path, method, cookies and credentials,
 * no body) with the `X-Oxidize-Authorize` secret. By now the router (32) and the
 * firewall (8) have run for the real path, so Symfony authenticated the user
 * exactly as for a normal request. This listener (7) checks the route's
 * `#[is_granted]` attributes and answers with the user instead of running the
 * controller. Denials throw, so Symfony produces its usual 401/403/redirect,
 * which the Rust server relays as is.
 */
final class AuthorizeListener
{
    public const HEADER = 'x-oxidize-authorize';
    /** The Rust route the replay is for, and its #[is_granted] attributes (JSON list). */
    public const ROUTE_HEADER = 'x-oxidize-route';
    public const IS_GRANTED_HEADER = 'x-oxidize-is-granted';
    /** The replay's nonce, and the grant marker on the answer (see marker()). */
    public const NONCE_HEADER = 'x-oxidize-authorize-nonce';
    public const GRANTED_HEADER = 'x-oxidize-granted';

    public function __construct(private readonly ServiceBridge $bridge, private readonly string $secret)
    {
    }

    public function onRequest(RequestEvent $event): void
    {
        $request = $event->getRequest();
        if (!$event->isMainRequest()) {
            return;
        }
        // In-process (fast path): a server-side request attribute, never client input.
        $internal = true === $request->attributes->get('_oxidize_authorize');
        // Checked and removed from the request early (InternalHeadersListener).
        $remote = InternalSecrets::verify($request, self::HEADER, $this->secret);
        if (!$internal && !$remote) {
            return;
        }
        // A replay from a server of another protocol version is never answered.
        if (!$internal && null !== ($refusal = Protocol::refuse($request))) {
            $event->setResponse($refusal);

            return;
        }
        // Rust evaluated access_control with the real method: a replay that
        // Symfony sees with an overridden one is never granted (review 2 H1).
        if (!$internal && ScopeRequest::methodOverridden($request)) {
            $event->setResponse(ScopeRequest::methodOverrideRefusal());

            return;
        }
        if (null === $request->attributes->get('_oxidize_handler')) {
            $event->setResponse(new JsonResponse(['granted' => false, 'error' => 'not a Rust route'], 404));

            return;
        }
        // The route Rust will run, and its #[is_granted] attributes: Symfony may
        // match another route for the same URL (declaration order, decoded path),
        // whose attributes say nothing about the handler that runs.
        [$expected, $grants] = $internal
            ? [$request->attributes->get('_oxidize_expected_route'), $request->attributes->get('_oxidize_expected_is_granted')]
            : [$request->headers->get(self::ROUTE_HEADER), json_decode((string) $request->headers->get(self::IS_GRANTED_HEADER, ''), true)];
        if (!\is_string($expected) || '' === $expected || !\is_array($grants)) {
            $event->setResponse(new JsonResponse(['granted' => false, 'error' => 'the Rust route to authorize is missing'], 400));

            return;
        }
        if ($expected !== $request->attributes->get('_route')) {
            // Symfony routes this URL to another route: never authorize by it.
            $e = new AccessDeniedException(\sprintf('Symfony matched route "%s", Rust serves "%s".', (string) $request->attributes->get('_route'), $expected));
            $e->setAttributes(['_oxidize_route']);
            throw $e;
        }
        $attributes = array_merge((array) $request->attributes->get('_oxidize_is_granted', []), array_filter($grants, 'is_string'));
        foreach (array_values(array_unique($attributes)) as $attribute) {
            if (true !== ($this->bridge->state('is_granted', [$attribute])['value'] ?? false)) {
                $e = new AccessDeniedException();
                $e->setAttributes([$attribute]);
                throw $e;
            }
        }
        $response = new JsonResponse(['granted' => true, 'user' => $this->bridge->user()]);
        if ($internal) {
            // In-process: only this listener sets it, so no other page passes for a grant.
            $request->attributes->set('_oxidize_granted', true);
        } else {
            // The Rust server counts a grant only with this marker (HMAC over its nonce and the route).
            $response->headers->set(self::GRANTED_HEADER, self::marker($this->secret, (string) $request->headers->get(self::NONCE_HEADER, ''), $expected));
            Protocol::stamp($response);
        }
        $event->setResponse($response);
    }

    /** The grant marker the Rust server verifies (`services::granted_marker` in oxidize-server). */
    public static function marker(string $secret, string $nonce, string $route): string
    {
        return hash_hmac('sha256', "oxidize-granted\n".$nonce."\n".$route, $secret);
    }
}
