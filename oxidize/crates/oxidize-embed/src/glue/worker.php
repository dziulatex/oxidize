<?php
// The PHP side of oxidize-embed: the worker object Rust calls into, one per
// PHP thread. Evaluated (with the traits from request.php, scope.php and
// control.php, in namespace Oxidize\Embed) at engine start and after every
// fatal error. Every public method catches \Throwable and answers with plain
// strings, so no PHP exception is ever left pending while Rust code runs.

final class Worker
{
    use RequestGlue;
    use ScopeGlue;
    use ControlGlue;

    private ?object $kernel = null;
    private ?object $bridge = null;
    private ?object $request = null;
    private ?object $response = null;
    private array $config = [];

    /** Boots the app once; returns '' on success, an error message otherwise. */
    public function boot(string $configJson): string
    {
        try {
            $c = $this->config = json_decode($configJson, true, 16, \JSON_THROW_ON_ERROR);
            ini_set('display_errors', '0');
            ini_set('log_errors', '1');
            foreach ($c['ini'] as [$key, $value]) {
                if (false === ini_set($key, $value)) {
                    return "cannot set ini option $key";
                }
            }
            $vars = ['APP_ENV' => $c['app_env'], 'APP_DEBUG' => $c['debug'] ? '1' : '0'];
            foreach ($c['env'] as [$key, $value]) {
                $vars[$key] = $value;
            }
            foreach ($vars as $key => $value) {
                putenv("$key=$value");
                $_SERVER[$key] = $_ENV[$key] = $value;
            }
            $dir = $c['project_dir'];
            chdir($dir);
            require_once $dir.'/vendor/autoload.php';
            if (class_exists(\Symfony\Component\Dotenv\Dotenv::class) && is_file($dir.'/.env')) {
                (new \Symfony\Component\Dotenv\Dotenv())->bootEnv($dir.'/.env');
            }
            $this->kernel = $this->newKernel();
            $this->kernel->boot();
            $this->bridge = $this->findBridge();

            return '';
        } catch (\Throwable $e) {
            return get_debug_type($e).': '.$e->getMessage();
        }
    }

    private function newKernel(): object
    {
        $class = $this->config['kernel_class'];

        return new $class($this->config['app_env'], (bool) $this->config['debug']);
    }

    /** The bundle's ServiceBridge, through its public alias. */
    private function findBridge(): ?object
    {
        $container = $this->kernel->getContainer();

        return $container->has('oxidize.service_bridge') ? $container->get('oxidize.service_bridge') : null;
    }

    /**
     * Handles one HTTP request. Returns a JSON head (status, headers), "\n",
     * then the raw body. `terminate()` must follow.
     */
    public function http(string $metaJson, string $body): string
    {
        $level = ob_get_level();
        $this->resetRequestState();
        ob_start();
        try {
            $m = json_decode($metaJson, true, 16, \JSON_THROW_ON_ERROR);
            $this->request = $this->buildRequest($m, $body);
            $this->response = $this->kernel->handle($this->request);
            $this->response->sendContent();
            while (ob_get_level() > $level + 1) {
                ob_end_flush();
            }

            return $this->reply($this->response, (string) ob_get_clean());
        } catch (\Throwable $e) {
            while (ob_get_level() > $level) {
                ob_end_clean();
            }
            error_log('oxidize-embed: '.get_debug_type($e).': '.$e->getMessage());

            return $this->head(500, [['Content-Type', 'text/plain; charset=UTF-8']])."\nInternal Server Error";
        }
    }

    /** Runs kernel.terminate for the last request, after its reply was sent. */
    public function terminate(): string
    {
        try {
            if (null !== $this->request && null !== $this->response) {
                ob_start();
                try {
                    $this->kernel->terminate($this->request, $this->response);
                } finally {
                    ob_end_clean();
                }
            }

            return '';
        } catch (\Throwable $e) {
            return get_debug_type($e).': '.$e->getMessage();
        } finally {
            $this->request = $this->response = null;
            try {
                $this->rollbackOpenTransactions();
            } catch (\Throwable $e) {
                error_log('oxidize-embed: rolling back open transactions failed: '.$e->getMessage());
            }
            try {
                $this->resetRequestState();
            } catch (\Throwable $e) {
                error_log('oxidize-embed: resetting the request state failed: '.$e->getMessage());
            }
        }
    }

    /**
     * Rolls back every DBAL transaction the request left open (a handler that
     * panicked, hit OXIDIZE_SCOPE_MAX_MS or returned without commit). The
     * kernel stays booted and DoctrineBundle's reset only clears the entity
     * managers, so the connection, with its transaction, would otherwise
     * serve the next request on this thread: another user would see these
     * uncommitted rows and nest its own transaction inside (php-fpm ends the
     * process request, which closes the connection, so it never needed this).
     */
    private function rollbackOpenTransactions(): void
    {
        $container = $this->kernel?->getContainer();
        if (null === $container || !$container->has('doctrine')) {
            return;
        }
        foreach ($container->get('doctrine')->getConnectionNames() as $name => $id) {
            if (!$container->initialized($id)) {
                continue; // never used by this request
            }
            $connection = $container->get($id);
            $levels = 0;
            try {
                while ($connection->isTransactionActive()) {
                    $connection->rollBack();
                    ++$levels;
                }
            } catch (\Throwable $e) {
                // The connection is unusable: drop it, the next request reconnects.
                $connection->close();
                error_log(\sprintf('oxidize-embed: rolling back the open transaction of DBAL connection "%s" failed (%s); connection closed', $name, $e->getMessage()));

                continue;
            }
            if ($levels > 0) {
                error_log(\sprintf('oxidize-embed: the request left %d transaction level(s) open on DBAL connection "%s": rolled back', $levels, $name));
            }
        }
    }

    /**
     * `{"op": "has"|"call", "id", "method", "args"}` or `{"op": "state", "state", "args"}`
     * -> envelope JSON, like ServiceEndpointController.
     */
    public function service(string $json): string
    {
        try {
            return $this->json($this->operation(json_decode($json, true, 512, \JSON_THROW_ON_ERROR)));
        } catch (\Throwable $e) {
            return $this->json(['ok' => false, 'error' => get_debug_type($e).': '.$e->getMessage()]);
        }
    }

    /** @return array{ok: bool, value?: mixed, error?: string} */
    private function operation(array $p): array
    {
        if ('reset_services' === $p['op']) {
            return $this->resetServices();
        }
        if ('access_map' === $p['op']) {
            // The access_control rules for the mode B server (bundle's AccessMapExporter).
            $container = $this->kernel?->getContainer();

            return null !== $container && $container->has('oxidize.access_map')
                ? ['ok' => true, 'value' => $container->get('oxidize.access_map')->export()]
                : ['ok' => false, 'error' => 'no public "oxidize.access_map" service (is OxidizeBundle up to date?)'];
        }
        if (null === $this->bridge) {
            return ['ok' => false, 'error' => 'Oxidize ServiceBridge not found: the container has no public "oxidize.service_bridge" (is OxidizeBundle enabled and up to date?)'];
        }

        return match ($p['op']) {
            'has' => ['ok' => true, 'value' => $this->bridge->has($p['id'])],
            'call' => $this->bridge->call($p['id'], $p['method'], array_values($p['args'])),
            'state' => $this->bridge->state($p['state'], array_values($p['args'])),
            default => ['ok' => false, 'error' => 'unknown op'],
        };
    }

    /** Evaluates PHP code (diagnostics and tests); returns `{"ok", "value"|"error"}`. */
    public function evaluate(string $code): string
    {
        try {
            return $this->json(['ok' => true, 'value' => eval($code)]);
        } catch (\Throwable $e) {
            return $this->json(['ok' => false, 'error' => get_debug_type($e).': '.$e->getMessage()]);
        }
    }
}
