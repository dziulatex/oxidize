<?php
// Control operations Rust can run on a PHP thread between requests (or, for
// reset_services, inside a scope). Part of the worker glue (see worker.php).

trait ControlGlue
{
    /** `reset_services` | `reboot_kernel` | `clear_cache` | `opcache_reset` -> envelope JSON. */
    public function control(string $op): string
    {
        try {
            return $this->json(match ($op) {
                'reset_services' => $this->resetServices(),
                'reboot_kernel' => $this->rebootKernel(),
                'clear_cache' => $this->clearCache(),
                'opcache_reset' => $this->opcacheReset(),
                default => ['ok' => false, 'error' => "unknown control operation \"$op\""],
            });
        } catch (\Throwable $e) {
            return $this->json(['ok' => false, 'error' => get_debug_type($e).': '.$e->getMessage()]);
        }
    }

    /** Symfony's services_resetter: every `kernel.reset` service (ResetInterface). */
    private function resetServices(): array
    {
        $container = $this->kernel->getContainer();
        if (!$container->has('services_resetter')) {
            return ['ok' => false, 'error' => 'the container has no services_resetter'];
        }
        $container->get('services_resetter')->reset();

        return ['ok' => true, 'value' => 'services reset'];
    }

    /** A new container: every service instance is created again. */
    private function rebootKernel(): array
    {
        $this->kernel->shutdown();
        $this->kernel->boot();
        $this->bridge = $this->findBridge();

        return ['ok' => true, 'value' => get_class($this->kernel->getContainer())];
    }

    /** `cache:clear` (with warm-up) on a throwaway kernel, then a reboot onto the new cache. */
    private function clearCache(): array
    {
        $kernel = $this->newKernel();
        $app = new \Symfony\Bundle\FrameworkBundle\Console\Application($kernel);
        $app->setAutoExit(false);
        $output = new \Symfony\Component\Console\Output\BufferedOutput();
        // cache:clear only warms up optional caches when the container file is
        // newer than REQUEST_TIME; a worker's engine request started before the
        // container was built, so it would always count as fresh.
        $requestTime = $_SERVER['REQUEST_TIME'] ?? null;
        $_SERVER['REQUEST_TIME'] = \PHP_INT_MAX;
        $_SERVER['PHP_SELF'] ??= 'bin/console';
        try {
            $code = $app->run(new \Symfony\Component\Console\Input\ArrayInput(['command' => 'cache:clear', '--no-interaction' => true]), $output);
        } finally {
            $_SERVER['REQUEST_TIME'] = $requestTime;
            $kernel->shutdown();
        }
        if (0 !== $code) {
            return ['ok' => false, 'error' => "cache:clear exited with $code: ".trim($output->fetch())];
        }
        // cache:clear warms up in a temporary directory and renames it: OPcache
        // still holds the old files under the final paths until they are invalidated.
        $this->invalidateOpcache($this->kernel->getCacheDir());

        return $this->rebootKernel();
    }

    private function invalidateOpcache(string $dir): void
    {
        if (!\function_exists('opcache_invalidate') || !is_dir($dir)) {
            return;
        }
        $files = new \RecursiveIteratorIterator(new \RecursiveDirectoryIterator($dir, \FilesystemIterator::SKIP_DOTS));
        foreach ($files as $file) {
            if ('php' === $file->getExtension()) {
                @opcache_invalidate($file->getPathname(), true);
            }
        }
    }

    private function opcacheReset(): array
    {
        if (!\function_exists('opcache_reset')) {
            return ['ok' => false, 'error' => 'OPcache is not loaded'];
        }

        return ['ok' => true, 'value' => opcache_reset()];
    }
}
