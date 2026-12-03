<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Bridge\Ops;

/**
 * A group of operations Rust can run through ServiceBridge::state() (`ctx.render()`,
 * `ctx.validate()`, ...). Services tagged `oxidize.state_ops`; they work in mode A
 * (extension) and mode B (the internal service endpoint) alike.
 */
interface StateOps
{
    public function supports(string $op): bool;

    /** @param list<mixed> $args */
    public function run(string $op, array $args): mixed;
}
