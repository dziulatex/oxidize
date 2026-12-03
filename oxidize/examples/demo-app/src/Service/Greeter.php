<?php

declare(strict_types=1);

namespace App\Service;

use Oxidize\Bundle\Attribute\AsRustService;

/** A plain PHP service called from a Rust handler. */
#[AsRustService]
final class Greeter
{
    public function greet(string $name): string
    {
        if ('' === trim($name) || 'error' === $name) {
            throw new \InvalidArgumentException('Name must not be empty');
        }

        return \sprintf('Hello, %s! (greeted by PHP)', $name);
    }
}
