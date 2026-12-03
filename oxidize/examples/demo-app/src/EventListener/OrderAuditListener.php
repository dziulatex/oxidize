<?php

declare(strict_types=1);

namespace App\EventListener;

use App\Event\OrderPlaced;
use Symfony\Component\EventDispatcher\Attribute\AsEventListener;

/** A PHP listener; runs after the Rust one (priority 10). */
#[AsEventListener]
final class OrderAuditListener
{
    public function __invoke(OrderPlaced $event): void
    {
        $event->notes[] = 'audited by PHP (status '.$event->status.')';
    }
}
