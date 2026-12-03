<?php

declare(strict_types=1);

namespace App\EventListener;

use Symfony\Component\EventDispatcher\Attribute\AsEventListener;
use Symfony\Component\HttpKernel\Event\RequestEvent;
use Symfony\Component\HttpKernel\KernelEvents;

/**
 * runtime/swoole 1.0 builds the Symfony request with the raw Swoole headers, so
 * PHP_AUTH_USER/PHP_AUTH_PW (derived by ServerBag from HTTP_AUTHORIZATION) are
 * missing and http_basic never authenticates. Fills them in from the
 * Authorization header when absent; a no-op under php-fpm, FrankenPHP and RoadRunner.
 */
#[AsEventListener(event: KernelEvents::REQUEST, priority: 512)]
final class BasicAuthHeaderListener
{
    public function __invoke(RequestEvent $event): void
    {
        $headers = $event->getRequest()->headers;
        $auth = (string) $headers->get('authorization', '');
        if ($headers->has('PHP_AUTH_USER') || 0 !== stripos($auth, 'basic ')) {
            return;
        }
        $decoded = base64_decode(substr($auth, 6), true);
        if (false === $decoded || !str_contains($decoded, ':')) {
            return;
        }
        [$user, $password] = explode(':', $decoded, 2);
        $headers->set('PHP_AUTH_USER', $user);
        $headers->set('PHP_AUTH_PW', $password);
    }
}
