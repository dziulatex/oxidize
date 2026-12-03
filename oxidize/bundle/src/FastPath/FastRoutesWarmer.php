<?php

declare(strict_types=1);

namespace Oxidize\Bundle\FastPath;

use Symfony\Component\HttpKernel\CacheWarmer\CacheWarmerInterface;
use Symfony\Component\Routing\RouterInterface;

/**
 * Writes the fast-route table (`oxidize_fast_routes.php` in the cache dir) that
 * FastPath reads before Symfony boots. A route is fast when:
 *  - it is a Rust route marked `#[route(.., fast)]`, or its name matches
 *    `oxidize.fast_routes` (names or globs), or
 *  - it is a Symfony route listed in `oxidize.replace` (PHP route => Rust handler).
 * Matching uses Symfony's compiled regexes, so requirements behave the same.
 * Routes with host or scheme conditions are left to Symfony.
 */
final class FastRoutesWarmer implements CacheWarmerInterface
{
    public const FILE = 'oxidize_fast_routes.php';

    /**
     * @param list<string> $fastRoutes
     * @param array<string, string> $replace
     * @param array<string, list<string>> $rustGrants Rust handler => is_granted
     */
    public function __construct(
        private readonly RouterInterface $router,
        private readonly array $fastRoutes,
        private readonly array $replace,
        private readonly array $rustGrants = [],
    ) {
    }

    public function isOptional(): bool
    {
        return false;
    }

    public function warmUp(string $cacheDir, ?string $buildDir = null): array
    {
        $file = $cacheDir.'/'.self::FILE;
        file_put_contents($file, '<?php return '.var_export($this->table(), true).";\n", \LOCK_EX);

        return [];
    }

    /** @return list<array{name: string, regex: string, methods: list<string>, handler: string, is_granted: list<string>, defaults: array<string, string>}> */
    public function table(): array
    {
        $table = [];
        foreach ($this->router->getRouteCollection()->all() as $name => $route) {
            $handler = $this->replace[$name] ?? null;
            $isRust = null !== $route->getDefault('_oxidize_handler');
            if (null === $handler && $isRust && (true === $route->getDefault('_oxidize_fast') || $this->listed($name))) {
                $handler = (string) $route->getDefault('_oxidize_handler');
            }
            if (null === $handler || '' !== $route->getHost() || [] !== $route->getSchemes() || '' !== $route->getCondition()) {
                continue;
            }
            $table[] = [
                'name' => $name,
                'regex' => $route->compile()->getRegex(),
                'methods' => $route->getMethods(),
                'handler' => $handler,
                'is_granted' => $isRust ? (array) $route->getDefault('_oxidize_is_granted') : ($this->rustGrants[$handler] ?? []),
                'defaults' => array_map('strval', array_filter(
                    $route->getDefaults(),
                    static fn ($v, $k) => \is_scalar($v) && !str_starts_with((string) $k, '_'),
                    \ARRAY_FILTER_USE_BOTH,
                )),
            ];
        }

        return $table;
    }

    private function listed(string $name): bool
    {
        foreach ($this->fastRoutes as $pattern) {
            if (fnmatch($pattern, $name)) {
                return true;
            }
        }

        return false;
    }
}
