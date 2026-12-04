<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Controller;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Protocol;
use Oxidize\Bundle\Security\InternalSecrets;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Bundle\FrameworkBundle\Console\Application;
use Symfony\Component\Console\Input\ArrayInput;
use Symfony\Component\Console\Output\BufferedOutput;
use Symfony\Component\HttpKernel\KernelInterface;
use Symfony\Contracts\Service\ResetInterface;

/**
 * Internal endpoint for mode B: the Rust server calls PHP services through it.
 * Enabled only when `oxidize.service_endpoint_secret` is set; the Rust server
 * refuses to forward `/_oxidize/*` from outside, and the secret is checked here.
 */
final class ServiceEndpointController
{
    public const PATH = '/_oxidize/services';
    public const SECRET_HEADER = 'x-oxidize-secret';

    public function __construct(
        private readonly ServiceBridge $bridge,
        private readonly string $secret,
        private readonly ?KernelInterface $kernel = null,
        private readonly ?ResetInterface $resetter = null,
    ) {
    }

    public function __invoke(Request $request): JsonResponse
    {
        // Checked and removed from the request early (InternalHeadersListener).
        if (!InternalSecrets::verify($request, self::SECRET_HEADER, $this->secret)) {
            return new JsonResponse(['ok' => false, 'error' => 'forbidden'], 403);
        }
        $response = Protocol::refuse($request) ?? $this->serve($request);
        Protocol::stamp($response);

        return $response;
    }

    private function serve(Request $request): JsonResponse
    {
        try {
            $payload = json_decode($request->getContent(), true, 64, \JSON_THROW_ON_ERROR);
        } catch (\JsonException $e) {
            return new JsonResponse(['ok' => false, 'error' => 'invalid JSON: '.$e->getMessage()], 400);
        }
        if (\is_array($payload) && 'control' === ($payload['op'] ?? null)) {
            return new JsonResponse($this->control((string) ($payload['name'] ?? '')));
        }
        if (\is_array($payload) && 'state' === ($payload['op'] ?? null)) {
            return new JsonResponse($this->bridge->state((string) ($payload['state'] ?? ''), array_values(\is_array($payload['args'] ?? null) ? $payload['args'] : [])));
        }
        if (!\is_array($payload) || !\is_string($payload['id'] ?? null)) {
            return new JsonResponse(['ok' => false, 'error' => 'missing "id"'], 400);
        }

        return match ($payload['op'] ?? null) {
            'has' => new JsonResponse(['ok' => true, 'value' => $this->bridge->has($payload['id'])]),
            'call' => new JsonResponse($this->bridge->call(
                $payload['id'],
                (string) ($payload['method'] ?? ''),
                array_values(\is_array($payload['args'] ?? null) ? $payload['args'] : []),
            )),
            default => new JsonResponse(['ok' => false, 'error' => 'unknown op'], 400),
        };
    }

    /**
     * PHP control operations for the mode B server in front of php-fpm
     * (`POST /admin/php/{op}` on its admin listener). They run in the php-fpm worker that
     * got this request: OPcache is shared by the pool, a services reset only
     * concerns this worker, and a cache clear rewrites the shared cache dir.
     *
     * @return array{ok: bool, value?: mixed, error?: string}
     */
    private function control(string $name): array
    {
        try {
            return match ($name) {
                'reset_services' => $this->resetServices(),
                'opcache_reset' => \function_exists('opcache_reset')
                    ? ['ok' => true, 'value' => opcache_reset() ? 'OPcache reset scheduled for the php-fpm pool' : 'OPcache is disabled']
                    : ['ok' => false, 'error' => 'OPcache is not loaded'],
                'clear_cache' => $this->clearCache(),
                default => ['ok' => false, 'error' => \sprintf('unknown control operation "%s"', $name)],
            };
        } catch (\Throwable $e) {
            return ['ok' => false, 'error' => get_debug_type($e).': '.$e->getMessage()];
        }
    }

    /** @return array{ok: bool, value?: mixed, error?: string} */
    private function resetServices(): array
    {
        if (null === $this->resetter) {
            return ['ok' => false, 'error' => 'no services_resetter'];
        }
        $this->resetter->reset();

        return ['ok' => true, 'value' => 'services of one php-fpm worker reset (every php-fpm request starts fresh anyway)'];
    }

    /** @return array{ok: bool, value?: mixed, error?: string} */
    private function clearCache(): array
    {
        if (null === $this->kernel) {
            return ['ok' => false, 'error' => 'no kernel'];
        }
        $class = $this->kernel::class;
        $app = new Application(new $class($this->kernel->getEnvironment(), $this->kernel->isDebug()));
        $app->setAutoExit(false);
        $output = new BufferedOutput();
        $code = $app->run(new ArrayInput(['command' => 'cache:clear', '--no-interaction' => true]), $output);

        return 0 === $code
            ? ['ok' => true, 'value' => 'cache cleared; php-fpm workers load the new container on their next request']
            : ['ok' => false, 'error' => "cache:clear exited with $code: ".trim($output->fetch())];
    }
}
