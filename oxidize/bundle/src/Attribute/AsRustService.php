<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Attribute;

/**
 * Exposes a service to Rust handlers (`ctx.service("<id>")`). Only services
 * marked this way, or listed under `oxidize.services`, are reachable.
 */
#[\Attribute(\Attribute::TARGET_CLASS)]
final class AsRustService
{
    public function __construct(public readonly ?string $id = null)
    {
    }
}
