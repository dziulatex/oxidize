<?php

declare(strict_types=1);

namespace Oxidize\Bundle\EventListener;

use Oxidize\Bundle\Protocol;
use Oxidize\Bundle\Security\AccessMapExporter;
use Oxidize\Bundle\Security\InternalSecrets;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpKernel\Event\RequestEvent;

/**
 * Mode B over php-fpm: `GET /_oxidize/access-map` with the service secret
 * answers the `access_control` rules (AccessMapExporter) before the router
 * and the firewall run. The Rust server refuses `/_oxidize/*` from outside;
 * without the secret this listener does nothing (Symfony's 404).
 */
final class AccessMapListener
{
    public const PATH = '/_oxidize/access-map';
    public const SECRET_HEADER = 'x-oxidize-secret';

    public function __construct(private readonly AccessMapExporter $exporter, private readonly string $secret)
    {
    }

    public function onRequest(RequestEvent $event): void
    {
        $request = $event->getRequest();
        if (!$event->isMainRequest() || self::PATH !== $request->getPathInfo() || 'GET' !== $request->getMethod()) {
            return;
        }
        // InternalHeadersListener (same priority, registered first) has already
        // checked and removed the header: ask for its recorded outcome.
        if (!InternalSecrets::verify($request, self::SECRET_HEADER, $this->secret)) {
            return;
        }
        // The server's first request at startup: the protocol handshake.
        $event->setResponse(Protocol::refuse($request) ?? Protocol::stamp(new JsonResponse($this->exporter->export())));
    }
}
