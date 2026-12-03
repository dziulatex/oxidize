<?php

declare(strict_types=1);

namespace App\Scope;

use Symfony\Component\EventDispatcher\Attribute\AsEventListener;
use Symfony\Component\HttpKernel\Event\RequestEvent;

/** Counts main requests per PHP thread: one per firewall run. */
#[AsEventListener(event: 'kernel.request', priority: 9)]
final class MainRequestCounter
{
    public static int $count = 0;

    public function __invoke(RequestEvent $event): void
    {
        if ($event->isMainRequest()) {
            ++self::$count;
        }
    }
}
