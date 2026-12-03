<?php

declare(strict_types=1);

namespace App\Command;

use Psr\Container\ContainerInterface;
use Symfony\Component\Console\Attribute\AsCommand;
use Symfony\Component\Console\Attribute\Option;
use Symfony\Component\Console\Style\SymfonyStyle;
use Symfony\Component\DependencyInjection\Attribute\Autowire;
use Symfony\Component\Messenger\Stamp\ErrorDetailsStamp;
use Symfony\Component\Messenger\Stamp\RedeliveryStamp;
use Symfony\Component\Messenger\Stamp\SentToFailureTransportStamp;

/**
 * Prints and removes messages of a failure transport, on any transport (Redis is not
 * listable, so `messenger:failed:show` cannot read it). weld-messenger E2E: proves PHP
 * decodes the failure envelopes the Rust worker writes.
 */
#[AsCommand('app:interop:failed-peek', 'Print and remove messages of a failure transport')]
final class InteropFailedPeekCommand
{
    public function __construct(
        #[Autowire(service: 'messenger.receiver_locator')] private readonly ContainerInterface $receivers,
    ) {
    }

    public function __invoke(
        SymfonyStyle $io,
        #[Option('Failure transport')] string $transport = 'failed',
        #[Option('Maximum number of messages')] int $limit = 10,
    ): int {
        $receiver = $this->receivers->get($transport);
        $count = 0;
        while ($count < $limit && $envelopes = $receiver->get()) {
            foreach ($envelopes as $envelope) {
                $error = $envelope->last(ErrorDetailsStamp::class);
                $io->writeln(\sprintf(
                    'failed message class=%s from=%s retries=%d error_class=%s error="%s"',
                    $envelope->getMessage()::class,
                    $envelope->last(SentToFailureTransportStamp::class)?->getOriginalReceiverName() ?? '-',
                    \count($envelope->all(RedeliveryStamp::class)),
                    $error?->getExceptionClass() ?? '-',
                    $error?->getExceptionMessage() ?? '-',
                ));
                $receiver->reject($envelope);
                ++$count;
            }
        }
        $io->writeln(\sprintf('failed-peek listed %d', $count));

        return 0;
    }
}
