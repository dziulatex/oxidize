<?php
// Request scopes: one Symfony request that stays open for a whole Rust
// request, so that every PHP call of that Rust request sees the same
// container instances, RequestStack, user, session and open transactions.
// Part of the worker glue (see worker.php).

trait ScopeGlue
{
    private bool $scopeOpened = false;
    /** The scope's nonce (from Rust's meta): the native scope functions need it. */
    private string $scopeNonce = '';

    /**
     * Runs the scope request through the kernel: firewall and authorization
     * run once, then the controller below serves Rust's calls until Rust ends
     * the scope. Returns the head (status, headers, "opened") and the body;
     * `terminate()` must follow. Not opened = Symfony answered by itself
     * (401, 403, redirect, error), and that answer goes to the client.
     */
    public function scope(string $metaJson, string $body): string
    {
        $level = ob_get_level();
        $this->resetRequestState();
        $this->scopeOpened = false;
        ob_start();
        try {
            $m = json_decode($metaJson, true, 16, \JSON_THROW_ON_ERROR);
            $this->scopeNonce = (string) ($m['nonce'] ?? '');
            $this->request = $this->buildRequest($m, $body);
            if ($this->methodOverridden($this->request)) {
                // Rust routed and evaluated access_control with the real
                // method; the firewall would judge the overridden one
                // (X-HTTP-Method-Override, _method): refused, never opened.
                $refusal = new \Symfony\Component\HttpFoundation\Response(
                    'HTTP method override (X-HTTP-Method-Override, _method) is not supported on native Rust routes',
                    400,
                    ['Content-Type' => 'text/plain; charset=utf-8'],
                );
                $this->request = null; // nothing for kernel.terminate: the kernel never ran
                while (ob_get_level() > $level) {
                    ob_end_clean();
                }

                return $this->reply($refusal, (string) $refusal->getContent(), ['opened' => false]);
            }
            $attributes = $this->request->attributes;
            // A preset _controller makes the router skip matching: Rust has routed already.
            $attributes->set('_controller', $this->scopeController(...));
            $attributes->set('_route', $m['route'] ?? 'oxidize_scope');
            // What the router would set: the path parameters as attributes and
            // `_route_params` (`_locale` reaches Symfony's LocaleListener).
            $params = array_filter((array) ($m['params'] ?? []), 'is_string');
            unset($params['_controller'], $params['_route']);
            $attributes->add($params);
            $attributes->set('_route_params', $params);
            $attributes->set('_oxidize_scope', true);
            $attributes->set('_oxidize_scope_is_granted', $m['is_granted'] ?? []);
            $this->response = $this->kernel->handle($this->request);
            $this->response->sendContent();
            while (ob_get_level() > $level + 1) {
                ob_end_flush();
            }

            return $this->reply($this->response, (string) ob_get_clean(), ['opened' => $this->scopeOpened]);
        } catch (\Throwable $e) {
            while (ob_get_level() > $level) {
                ob_end_clean();
            }
            error_log('oxidize-embed: scope: '.get_debug_type($e).': '.$e->getMessage());

            return $this->head(500, [['Content-Type', 'text/plain; charset=UTF-8']], ['opened' => $this->scopeOpened])
                ."\nInternal Server Error";
        }
    }

    /** Whether Symfony sees another method than the real one (an invalid override counts). */
    private function methodOverridden(object $request): bool
    {
        try {
            return $request->getMethod() !== $request->getRealMethod();
        } catch (\Throwable) {
            return true;
        }
    }

    /** The scope request's controller: authorize once, then serve Rust's calls. */
    public function scopeController(\Symfony\Component\HttpFoundation\Request $request): object
    {
        $required = (array) $request->attributes->get('_oxidize_scope_is_granted', []);
        foreach ($required as $attribute) {
            $granted = $this->bridge?->state('is_granted', [$attribute])
                ?? ['ok' => false, 'error' => 'Oxidize ServiceBridge not found'];
            if (!$granted['ok']) {
                throw new \LogicException('#[is_granted] check failed: '.$granted['error']);
            }
            if (true !== $granted['value']) {
                // Symfony's security exception listener turns this into 401 or 403.
                throw new \Symfony\Component\Security\Core\Exception\AccessDeniedException();
            }
        }
        $this->scopeOpened = true;
        \oxidize_embed_opened($this->json(['user' => $this->bridge?->user()]), $this->scopeNonce);
        $ended = false;
        while (null !== ($call = \oxidize_embed_next($this->scopeNonce))) {
            try {
                $p = json_decode($call, true, 512, \JSON_THROW_ON_ERROR);
                if ('end' === ($p['op'] ?? null)) {
                    $ended = true;
                    break;
                }
                $out = $this->operation($p);
            } catch (\Throwable $e) {
                $out = ['ok' => false, 'error' => get_debug_type($e).': '.$e->getMessage()];
            }
            \oxidize_embed_reply($this->json($out), $this->scopeNonce);
        }
        if (!$ended) {
            // Rust ended the scope without `end` (OXIDIZE_SCOPE_MAX_MS, the
            // graceful shutdown): this response never reaches the client, so
            // the half-modified session is not saved (security review 2 LOW 7).
            $request->attributes->set('_oxidize_scope_aborted', true);
            if (\PHP_SESSION_ACTIVE === session_status()) {
                session_abort();
            }
        }

        return new \Symfony\Component\HttpFoundation\Response('', 204);
    }
}
