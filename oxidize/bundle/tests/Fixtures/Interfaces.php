<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests\Fixtures;

final class Money
{
    public function __construct(public float $amount = 0.0, public string $currency = 'PLN')
    {
    }
}

enum Mode: string
{
    case Fast = 'fast';
}

interface PricingInterface
{
    public const DEFAULT_VAT = 0.23;

    /** @param list<array{price: float}> $lines */
    public function total(array $lines, float $vat = self::DEFAULT_VAT, ?string $coupon = null): array;

    public function money(int|float $amount, Mode $mode = Mode::Fast): Money;

    public function nothing(string ...$tags): void;

    public function maybe(): ?Money;
}

interface StaticInterface
{
    public static function create(): self;
}

interface ByRefInterface
{
    public function fill(array &$out): void;
}
