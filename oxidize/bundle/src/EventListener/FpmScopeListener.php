<?php

declare(strict_types=1);

namespace Oxidize\Bundle\EventListener;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Scope\ScopeChannel;
use Oxidize\Bundle\Scope\ScopeRequest;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\HttpKernel\Event\RequestEvent;
use Symfony\Component\HttpKernel\Event\ResponseEvent;
use Symfony\Component\HttpKernel\Event\TerminateEvent;
use Symfony\Component\Security\Core\Exception\AccessDeniedException;

/**
 * Mode B over php-fpm: request scopes. The Rust server holds one FastCGI
 * request open for a whole native request (see `fpm_scope.rs`), and this
 * listener makes it one real Symfony request:
 *
 * 1. kernel.request, before everything (4096): `PUT /_oxidize/scope` with the
 *    service secret becomes the real request (method, path, body, see
 *    ScopeRequest); `_controller` is preset, so the router does not match,
 *    but the session, the firewall and `access_control` run for the real path.
 * 2. The controller checks the route's `#[is_granted]` attributes once, then
 *    serves Rust's operations (services, session, user, DBAL) on this
 *    container and request until Rust ends the scope.
 * 3. kernel.response, after the session listener (-2048): the final status and
 *    headers (`Set-Cookie`) go to Rust as the last frame. A response produced
 *    without opening the scope (401, 403, redirect) is marked with
 *    `X-Oxidize-Scope: answer` and relayed to the client as is.
 * 4. kernel.terminate runs as usual, after php-fpm finished the request.
 *
 * Output started before the scope opened would block the session (headers
 * sent): the scope then refuses to open and Rust falls back to per-call
 * requests. Inside the scope the response headers are already sent, so the
 * native session runs with `session.use_cookies=0` (Symfony's session
 * listener puts the cookie on the Response, which reaches Rust in the final
 * frame); a session id cannot be regenerated mid-scope.
 */
final class FpmScopeListener
{
    public const PATH = '/_oxidize/scope';
    public const HEADER = 'x-oxidize-scope';

    private ?ScopeChannel $channel = null;
    /** @var list<string> */
    private array $uploads = [];

    /** @param (\Closure(): ScopeChannel)|null $channels */
    public function __construct(
        private readonly ServiceBridge $bridge,
        private readonly string $secret,
        private readonly ?\Closure $channels = null,
    ) {
    }

    public function onRequest(RequestEvent $event): void
    {
        $request = $event->getRequest();
        if (!$event->isMainRequest() || self::PATH !== $request->getPathInfo()
            || ScopeChannel::CONTENT_TYPE !== $request->server->get('CONTENT_TYPE')) {
            return;
        }
        $given = $request->headers->get(self::HEADER);
        if (null === $given || '' === $this->secret || !hash_equals($this->secret, $given)) {
            return;
        }
        $channel = null !== $this->channels ? ($this->channels)() : new ScopeChannel();
        $meta = $channel->read();
        $body = $channel->read();
        if (null === $meta || null === $body) {
            throw new \RuntimeException('the request scope ended before its request arrived');
        }
        $meta = json_decode($meta, true, 16, \JSON_THROW_ON_ERROR);
        if (!\is_array($meta)) {
            throw new \InvalidArgumentException('invalid request scope meta frame');
        }
        $this->uploads = ScopeRequest::rebuild($request, $meta, $body);
        $this->channel = $channel;
        $request->attributes->add([
            '_controller' => $this->controller(...),
            '_route' => \is_string($meta['route'] ?? null) ? $meta['route'] : 'oxidize_scope',
            '_oxidize_scope' => true,
            '_oxidize_scope_is_granted' => array_values(array_filter((array) ($meta['is_granted'] ?? []), 'is_string')),
        ]);
    }

    /** The scope request's controller: authorize once, then serve Rust's operations. */
    public function controller(Request $request): Response
    {
        $channel = $this->channel ?? throw new \LogicException('no request scope');
        foreach ((array) $request->attributes->get('_oxidize_scope_is_granted', []) as $attribute) {
            $granted = $this->bridge->state('is_granted', [$attribute]);
            if (!$granted['ok']) {
                throw new \LogicException('#[is_granted] check failed: '.($granted['error'] ?? ''));
            }
            if (true !== $granted['value']) {
                // Symfony's security exception listener turns this into 401 or 403.
                $e = new AccessDeniedException();
                $e->setAttributes([$attribute]);
                throw $e;
            }
        }
        if (headers_sent($file, $line)) {
            // Not marked as an answer: Rust falls back to per-call requests.
            throw new \LogicException(\sprintf('cannot open a request scope: output started at %s:%d', $file, $line));
        }
        $this->prepareSession($request);
        $channel->start();
        $channel->write(['t' => 'opened', 'user' => $this->bridge->user()]);
        while (null !== ($frame = $channel->read())) {
            try {
                $op = json_decode($frame, true, 512, \JSON_THROW_ON_ERROR);
                if (!\is_array($op)) {
                    throw new \InvalidArgumentException('an operation must be a JSON object');
                }
                if ('end' === ($op['op'] ?? null)) {
                    break;
                }
                $out = $this->operation($op);
            } catch (\Throwable $e) {
                $out = ['ok' => false, 'error' => get_debug_type($e).': '.$e->getMessage()];
            }
            $channel->write(['t' => 'reply', 'r' => $out]);
        }

        return new Response('', 204);
    }

    /**
     * The headers go out with the first frame, before the handler may touch
     * the session: create the storage (it applies its options while it still
     * can) and stop PHP from sending the session cookie and cache headers
     * itself; Symfony's session listener sets the cookie on the Response.
     */
    private function prepareSession(Request $request): void
    {
        if (!$request->hasSession()) {
            return;
        }
        $session = $request->getSession();
        if ($session->isStarted()) {
            // ini settings are frozen while a session is active; it restarts on demand.
            $session->save();
        }
        ini_set('session.use_cookies', '0');
        ini_set('session.cache_limiter', '');
    }

    /** @return array{ok: bool, value?: mixed, error?: string} */
    private function operation(array $op): array
    {
        $args = array_values(\is_array($op['args'] ?? null) ? $op['args'] : []);

        return match ($op['op'] ?? null) {
            'has' => ['ok' => true, 'value' => $this->bridge->has((string) ($op['id'] ?? ''))],
            'call' => $this->bridge->call((string) ($op['id'] ?? ''), (string) ($op['method'] ?? ''), $args),
            'state' => $this->bridge->state((string) ($op['state'] ?? ''), $args),
            default => ['ok' => false, 'error' => 'unknown op'],
        };
    }

    public function onResponse(ResponseEvent $event): void
    {
        if (!$event->isMainRequest() || null === $this->channel) {
            return;
        }
        $response = $event->getResponse();
        if (!$this->channel->started()) {
            $response->headers->set(self::HEADER, 'answer');

            return;
        }
        $this->channel->write(['t' => 'finished', 'status' => $response->getStatusCode(), 'headers' => self::headersOf($response)]);
        $response->setContent('');
    }

    public function onTerminate(TerminateEvent $event): void
    {
        $this->channel = null;
        foreach ($this->uploads as $path) {
            if (is_file($path)) {
                @unlink($path);
            }
        }
        $this->uploads = [];
    }

    /** @return list<array{0: string, 1: string}> every cookie is its own `Set-Cookie` entry */
    public static function headersOf(Response $response): array
    {
        $headers = [];
        foreach ($response->headers->allPreserveCaseWithoutCookies() as $name => $values) {
            foreach ($values as $value) {
                $headers[] = [(string) $name, (string) $value];
            }
        }
        foreach ($response->headers->getCookies() as $cookie) {
            $headers[] = ['Set-Cookie', (string) $cookie];
        }

        return $headers;
    }
}
