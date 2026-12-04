<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Routing;

use Oxidize\Bundle\Controller\RustController;
use Oxidize\Bundle\Controller\ServiceEndpointController;
use Oxidize\Bundle\Kernel\RustKernel;
use Oxidize\Bundle\Resource\RustRegistryResource;
use Symfony\Component\Config\Loader\Loader;
use Symfony\Component\Routing\Route;
use Symfony\Component\Routing\RouteCollection;

/**
 * Route loader `type: oxidize`: turns `#[route]` handlers of the extension into Symfony routes.
 */
final class RustRouteLoader extends Loader
{
    public function __construct(
        private readonly RustKernel $kernel,
        ?string $env = null,
        private readonly bool $serviceEndpoint = false,
        private readonly ?bool $cli = null,
    ) {
        parent::__construct($env);
    }

    public function load(mixed $resource, ?string $type = null): RouteCollection
    {
        $collection = new RouteCollection();
        $collection->addResource(new RustRegistryResource($this->kernel));
        if (!$this->kernel->isLoaded() && ($this->cli ?? \PHP_SAPI === 'cli')) {
            // Console tools without the extension (composer scripts, PHP-only CI images)
            // still work; Rust routes are absent. The registry resource marks the cache
            // stale in debug mode once the extension is loaded. Web SAPIs fail loudly below.
            fwrite(\STDERR, "[oxidize] The Rust extension is not loaded: building routes without Rust routes.\n");

            return $collection;
        }
        foreach ($this->kernel->routes() as $r) {
            $route = new Route($r['path'], [
                '_controller' => RustController::class,
                '_oxidize_handler' => $r['name'],
                '_oxidize_is_granted' => $r['is_granted'],
                '_oxidize_fast' => (bool) ($r['fast'] ?? false),
                // RequestPacker passes `_`-prefixed placeholders ({_locale}) to Rust, as mode B does.
                '_oxidize_path' => $r['path'],
            ]);
            $route->setMethods($r['methods']);
            $collection->add($r['name'], $route);
        }

        if ($this->serviceEndpoint) {
            $collection->add('oxidize_service_endpoint', (new Route(ServiceEndpointController::PATH, ['_controller' => ServiceEndpointController::class]))->setMethods(['POST']));
        }

        return $collection;
    }

    public function supports(mixed $resource, ?string $type = null): bool
    {
        return 'oxidize' === $type;
    }
}
