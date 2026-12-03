<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Twig;

use Oxidize\Bundle\Kernel\RustKernel;
use Oxidize\Bundle\Service\RustFunctions;
use Twig\Extension\AbstractExtension;
use Twig\TwigFilter;
use Twig\TwigFunction;

/**
 * Exposes `#[rust_fn(twig = "filter" | "function")]` to templates:
 * `{{ title|slugify }}`, `{{ money(1999, 'EUR') }}`.
 */
final class RustTwigExtension extends AbstractExtension
{
    public function __construct(private readonly RustKernel $kernel, private readonly RustFunctions $functions)
    {
    }

    public function getFilters(): array
    {
        return array_map(fn (string $n) => new TwigFilter($n, fn (mixed ...$a) => $this->functions->call($n, $a)), $this->names('filter'));
    }

    public function getFunctions(): array
    {
        return array_map(fn (string $n) => new TwigFunction($n, fn (mixed ...$a) => $this->functions->call($n, $a)), $this->names('function'));
    }

    /** @return list<string> */
    private function names(string $kind): array
    {
        if (!$this->kernel->isLoaded()) {
            return [];
        }

        return array_values(array_map(static fn (array $f) => $f['name'], array_filter($this->kernel->functions(), static fn (array $f) => $kind === $f['twig'])));
    }
}
