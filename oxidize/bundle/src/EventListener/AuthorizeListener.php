<?php

declare(strict_types=1);

namespace Oxidize\Bundle\EventListener;

use Oxidize\Bundle\Bridge\ServiceBridge;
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
        $given = $request->headers->get(self::HEADER);
        $remote = null !== $given && '' !== $this->secret && hash_equals($this->secret, $given);
        if (!$internal && !$remote) {
            return;
        }
        if (null === $request->attributes->get('_oxidize_handler')) {
            $event->setResponse(new JsonResponse(['granted' => false, 'error' => 'not a Rust route'], 404));

            return;
        }
        foreach ((array) $request->attributes->get('_oxidize_is_granted', []) as $attribute) {
            if (true !== ($this->bridge->state('is_granted', [$attribute])['value'] ?? false)) {
                $e = new AccessDeniedException();
                $e->setAttributes([$attribute]);
                throw $e;
            }
        }
        $event->setResponse(new JsonResponse(['granted' => true, 'user' => $this->bridge->user()]));
    }
}
