<?php

declare(strict_types=1);

namespace App\Service;

use Oxidize\Bundle\Attribute\AsRustService;
use Oxidize\Bundle\Service\RustFunctions;

/**
 * Dies on request: called from Rust (`/rust/fatal/{how}`, `app:rust-fatal`)
 * and from PHP (`/php/fatal/{how}`) to compare PHP's answer to a fatal error
 * with and without Rust frames on the stack.
 */
#[AsRustService]
final class FatalProbe
{
    public function __construct(private readonly RustFunctions $rust)
    {
    }

    public function die(string $how): string
    {
        switch ($how) {
            case 'error':
                // E_COMPILE_ERROR: a real fatal error (bailout), not an \Error exception.
                eval('function oxidize_demo_twice() {} function oxidize_demo_twice() {}');
                break;
            case 'memory':
                ini_set('memory_limit', (string) (memory_get_usage(true) + (16 << 20)));
                $hog = [];
                while (true) {
                    $hog[] = str_repeat('x', 1 << 20);
                }
                // no break
            case 'timeout':
                set_time_limit(1);
                while (true) {
                }
                // no break
            case 'exit':
                echo "exit() from FatalProbe\n";
                exit(3);
            case 'nested':
                return 'nested: '.$this->rust->call('fatal_probe_inner', ['error']);
        }

        return "survived: $how";
    }
}
