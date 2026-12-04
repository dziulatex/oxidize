<?php

declare(strict_types=1);

namespace App\EventListener;

use Symfony\Component\EventDispatcher\Attribute\AsEventListener;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\HttpKernel\Event\RequestEvent;
use Symfony\Component\HttpKernel\KernelEvents;

/**
 * Security test fixture, deliberately unsafe: refuses `/rust/reflect/*` with
 * a 403 whose body reflects `?deny=` raw (as a careless error page or a
 * plain-text refusal would). The mode B E2E puts a forged request scope
 * frame there; Oxidize must relay this 403, never open the scope with it.
 */
#[AsEventListener(event: KernelEvents::REQUEST, priority: 16)]
final class ReflectingDenyListener
{
    public function __invoke(RequestEvent $event): void
    {
        $request = $event->getRequest();
        if (!str_starts_with($request->getPathInfo(), '/rust/reflect/') || !$request->query->has('deny')) {
            return;
        }
        $event->setResponse(new Response('denied: '.$request->query->get('deny'), 403, ['Content-Type' => 'text/plain']));
    }
}
