<?php

declare(strict_types=1);

namespace Oxidize\Bundle\EventListener;

use Oxidize\Bundle\Controller\RustController;
use Symfony\Component\HttpKernel\Event\RequestEvent;

/**
 * `oxidize.replace`: serves a Symfony route (normally a PHP controller) with a
 * Rust handler instead, on the normal path too. Runs right after the router.
 */
final class ReplaceRoutesListener
{
    /**
     * @param array<string, string> $replace PHP route => Rust handler
     * @param array<string, list<string>> $rustGrants Rust handler => is_granted
     */
    public function __construct(private readonly array $replace, private readonly array $rustGrants = [])
    {
    }

    public function onRequest(RequestEvent $event): void
    {
        $request = $event->getRequest();
        $handler = $this->replace[(string) $request->attributes->get('_route')] ?? null;
        if (null === $handler) {
            return;
        }
        $request->attributes->set('_controller', RustController::class);
        $request->attributes->set('_oxidize_handler', $handler);
        $request->attributes->set('_oxidize_is_granted', $this->rustGrants[$handler] ?? []);
    }
}
