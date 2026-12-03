<?php

declare(strict_types=1);

namespace App\Command;

use App\Pricing\PriceCalculatorInterface;
use Oxidize\Bundle\Service\RustFunctions;
use Symfony\Component\Console\Attribute\AsCommand;
use Symfony\Component\Console\Attribute\Argument;
use Symfony\Component\Console\Output\OutputInterface;

/**
 * A cron-style console command calling Rust: a #[rust_fn] and a #[rust_service]
 * (tests/scheduler_e2e.sh runs it from a loop, like cron would).
 */
#[AsCommand('app:rust-cron', 'Calls Rust from a console command and prints JSON')]
final class RustCronCommand
{
    public function __construct(private readonly RustFunctions $rust, private readonly PriceCalculatorInterface $calculator)
    {
    }

    public function __invoke(OutputInterface $output, #[Argument] int $run = 0): int
    {
        $quote = $this->calculator->quote([['price' => 10.0, 'qty' => $run + 1]], 'PL');
        $output->writeln(json_encode([
            'run' => $run,
            'pid' => getmypid(),
            'digest' => $this->rust->call('job_digest', ['payload-'.$run]),
            'slug' => $this->rust->slugify('Cron Run '.$run),
            'gross' => $quote->gross,
            'engine' => $quote->engine,
            // The named shared segment outlives each cron process: runs count up.
            'shared' => \Oxidize\Shared::increment('demo:cron-runs'),
        ], \JSON_THROW_ON_ERROR));

        return 0;
    }
}
