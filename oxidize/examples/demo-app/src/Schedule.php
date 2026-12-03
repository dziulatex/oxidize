<?php

declare(strict_types=1);

namespace App;

use App\Message\RuntimeTick;
use Symfony\Component\Scheduler\Attribute\AsSchedule;
use Symfony\Component\Scheduler\RecurringMessage;
use Symfony\Component\Scheduler\Schedule as SymfonySchedule;
use Symfony\Component\Scheduler\ScheduleProviderInterface;

/**
 * The default schedule: one RuntimeTick per second, handled in Rust.
 * Nothing runs unless `messenger:consume scheduler_default` does (tests/scheduler_e2e.sh).
 */
#[AsSchedule]
final class Schedule implements ScheduleProviderInterface
{
    public function getSchedule(): SymfonySchedule
    {
        return (new SymfonySchedule())->add(RecurringMessage::every('1 second', new RuntimeTick()));
    }
}
