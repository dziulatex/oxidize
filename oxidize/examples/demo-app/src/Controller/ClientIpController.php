<?php

declare(strict_types=1);

namespace App\Controller;

use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\Routing\Attribute\Route;

/** The client's address as Symfony sees it (mode B security E2E: REMOTE_ADDR is the real peer). */
final class ClientIpController
{
    #[Route('/php/client-ip', name: 'php_client_ip', methods: ['GET'])]
    public function __invoke(Request $request): JsonResponse
    {
        return new JsonResponse(['ip' => $request->getClientIp(), 'remote_port' => $request->server->get('REMOTE_PORT')]);
    }
}
