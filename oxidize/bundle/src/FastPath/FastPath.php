<?php

declare(strict_types=1);

namespace Oxidize\Bundle\FastPath;

/**
 * Mode A fast path: serves `#[route(.., fast)]` Rust routes before Symfony
 * boots. Call it inside the Symfony Runtime closure of public/index.php:
 *
 *     return static function (array $context) {
 *         $kernel = static fn () => new Kernel($context['APP_ENV'], (bool) $context['APP_DEBUG']);
 *         if (FastPath::handle($kernel)) {
 *             return static fn (): int => 0; // already answered
 *         }
 *         return $kernel();
 *     };
 *
 * Symfony boots lazily, only when the Rust handler calls PHP (services,
 * session, user) or the route has #[is_granted] (Symfony's firewall decides).
 * Symfony's own request/response listeners do not run for fast routes; Rust
 * listeners do.
 */
final class FastPath
{
    /** @param \Closure(): \Symfony\Component\HttpKernel\KernelInterface $kernelFactory */
    public static function handle(\Closure $kernelFactory): bool
    {
        if (!class_exists(\Oxidize\Kernel::class, false)) {
            return false;
        }
        $method = (string) ($_SERVER['REQUEST_METHOD'] ?? 'GET');
        $path = (string) (parse_url((string) ($_SERVER['REQUEST_URI'] ?? '/'), \PHP_URL_PATH) ?: '/');
        $kernel = $kernelFactory(); // constructed, not booted: only its cache dir is needed here
        // Rust fast routes may use the shared store before the kernel boots.
        \Oxidize\Bundle\OxidizeBundle::useProjectForSharedStore($kernel->getProjectDir());
        $match = self::match(FastRoutes::load($kernel->getCacheDir()), $method, $path);
        if (null === $match) {
            return false;
        }

        $context = new FastContext($kernel, $match['name'], $match['is_granted']);
        try {
            if ([] !== $match['is_granted']) {
                $denied = $context->authorize();
                if (null !== $denied) {
                    $denied->send();

                    return true;
                }
            }
            $result = \Oxidize\Kernel::fastHandle($match['handler'], self::pack($method, $path, $match['params'], $context->knownUser()), $context->bridge());
            self::send($result);
        } finally {
            $context->finish();
        }

        return true;
    }

    /**
     * Same semantics as Symfony's UrlMatcher for these routes: decoded path,
     * compiled regex, HEAD allowed on GET routes, defaults for missing params.
     *
     * @param list<array{name: string, regex: string, methods: list<string>, handler: string, is_granted: list<string>, defaults: array<string, string>}> $table
     * @return array{name: string, handler: string, is_granted: list<string>, params: array<string, string>}|null
     */
    public static function match(array $table, string $method, string $path): ?array
    {
        $decoded = rawurldecode($path);
        foreach ($table as $route) {
            if ([] !== $route['methods'] && !\in_array($method, $route['methods'], true)
                && !('HEAD' === $method && \in_array('GET', $route['methods'], true))) {
                continue;
            }
            if (1 !== preg_match($route['regex'], $decoded, $m)) {
                continue;
            }
            $params = $route['defaults'];
            foreach ($m as $k => $v) {
                if (\is_string($k) && '' !== $v) {
                    $params[$k] = $v;
                }
            }

            return ['name' => $route['name'], 'handler' => $route['handler'], 'is_granted' => $route['is_granted'], 'params' => $params];
        }

        return null;
    }

    /**
     * @param array<string, string> $params
     * @param array{identifier: string, roles: list<string>}|null $user
     * @return array<string, mixed>
     */
    private static function pack(string $method, string $path, array $params, ?array $user): array
    {
        $headers = [];
        foreach ($_SERVER as $k => $v) {
            if (\is_string($v) && str_starts_with((string) $k, 'HTTP_')) {
                $headers[strtolower(str_replace('_', '-', substr((string) $k, 5)))] = $v;
            }
        }
        foreach (['CONTENT_TYPE' => 'content-type', 'CONTENT_LENGTH' => 'content-length'] as $k => $name) {
            if (isset($_SERVER[$k]) && '' !== $_SERVER[$k]) {
                $headers[$name] = (string) $_SERVER[$k];
            }
        }
        $query = [];
        foreach ($_GET as $k => $v) {
            if (\is_scalar($v)) {
                $query[(string) $k] = (string) $v;
            }
        }

        return [
            'method' => $method,
            'path' => $path,
            'query' => $query,
            'headers' => $headers,
            'body' => (string) file_get_contents('php://input'),
            'params' => $params,
            'user' => $user,
        ];
    }

    /** @param array{status: int, headers: array<string, string>, body: string} $result */
    private static function send(array $result): void
    {
        if (!headers_sent()) {
            http_response_code($result['status']);
            foreach ($result['headers'] as $name => $value) {
                header($name.': '.$value, true);
            }
            header('x-oxidize-fast: 1');
        }
        echo $result['body'];
    }
}
