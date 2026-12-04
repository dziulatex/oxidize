<?php

declare(strict_types=1);

namespace Oxidize\Bundle\EventListener;

use Oxidize\Bundle\Security\InternalSecrets;
use Symfony\Component\HttpKernel\Event\RequestEvent;
use Symfony\Component\HttpKernel\Profiler\Profiler;

/**
 * kernel.request, right after the request scope listener (4096) read its
 * header: checks the internal secret headers once (InternalSecrets), removes
 * them from the request and the globals for the rest of the request, and
 * disables the profiler for authenticated internal requests (service
 * endpoint calls, authorization replays, request scopes), so neither the
 * secret nor the internal traffic ends up in profiles.
 */
final class InternalHeadersListener
{
    public const PRIORITY = 4095;

    public function __construct(private readonly string $secret, private readonly ?Profiler $profiler = null)
    {
    }

    public function onRequest(RequestEvent $event): void
    {
        if (!$event->isMainRequest()) {
            return;
        }
        $request = $event->getRequest();
        $captured = InternalSecrets::capture($request, $this->secret);
        if ($captured->any() || true === $request->attributes->get('_oxidize_scope')) {
            $this->profiler?->disable();
        }
    }
}
