<?php

declare(strict_types=1);

namespace App\Scope;

use Oxidize\Bundle\Attribute\AsRustService;
use Symfony\Component\DependencyInjection\Attribute\Autowire;
use Symfony\Component\DependencyInjection\ContainerInterface;
use Symfony\Component\HttpFoundation\RequestStack;
use Symfony\Contracts\Service\ResetInterface;

/**
 * Observes PHP state from Rust (request scopes and control operations in
 * oxidize-embed): an in-memory counter reset by services_resetter, a static
 * counter that only an engine restart clears, and the identity of the current
 * request and container.
 */
#[AsRustService]
final class ScopeProbe implements ResetInterface
{
    private static int $static = 0;
    private int $count = 0;

    public function __construct(
        private readonly RequestStack $requests,
        #[Autowire(service: 'service_container')] private readonly ContainerInterface $container,
    ) {
    }

    public function increment(): int
    {
        return ++$this->count;
    }

    public function incrementStatic(): int
    {
        return ++self::$static;
    }

    /** @return array{request: ?int, path: ?string, container: string, main_requests: int} */
    public function context(): array
    {
        $request = $this->requests->getMainRequest();

        return [
            'request' => null === $request ? null : spl_object_id($request),
            'path' => $request?->getPathInfo(),
            'container' => $this->container::class.'#'.spl_object_id($this->container),
            'main_requests' => MainRequestCounter::$count,
        ];
    }

    /**
     * The request as PHP sees it inside a scope: method, path, query, body,
     * form fields and uploads (name => [client name, size, sha1]).
     *
     * @return array<string, mixed>
     */
    public function request(): array
    {
        $request = $this->requests->getMainRequest() ?? throw new \LogicException('no request');
        $files = [];
        foreach ($request->files->all() as $name => $file) {
            if ($file instanceof \Symfony\Component\HttpFoundation\File\UploadedFile) {
                $files[$name] = [$file->getClientOriginalName(), $file->getSize(), sha1_file($file->getPathname())];
            }
        }

        return [
            'method' => $request->getMethod(),
            'path' => $request->getPathInfo(),
            'query' => $request->query->all(),
            'content_type' => $request->headers->get('Content-Type'),
            'content' => $request->getContent(),
            'fields' => $request->request->all(),
            'files' => $files,
            'server_uri' => $_SERVER['REQUEST_URI'] ?? null,
            'client_ip' => $request->getClientIp(),
        ];
    }

    /** @return array{0: int, 1: string|false, 2: array, 3: array} session status, id, $_SESSION, $_COOKIE */
    public function globals(): array
    {
        return [session_status(), session_id(), $_SESSION ?? [], $_COOKIE];
    }

    /**
     * A login-style session id change (what Symfony's session strategy does on
     * login): `migrate(true)`. Inside a php-fpm scope the headers are already
     * sent; ScopeSessionStorage makes it work anyway.
     *
     * @return array{ok: bool, changed: bool}
     */
    public function migrate(): array
    {
        $session = ($this->requests->getMainRequest() ?? throw new \LogicException('no request'))->getSession();
        $before = $session->getId();
        $ok = $session->migrate(true);

        return ['ok' => $ok, 'changed' => '' !== $before && $before !== $session->getId()];
    }

    /** What reading `php://input` directly gives (the request body). */
    public function rawInput(): string
    {
        return (string) file_get_contents('php://input');
    }

    /**
     * Security test (oxidize-embed): PHP code inside a scope tries to answer
     * the scope's call itself through the native scope functions, without the
     * scope's nonce. Rust must get "real", never "forged".
     */
    public function forgeScopeReply(): string
    {
        if (\function_exists('oxidize_embed_reply')) {
            $forged = '{"ok":true,"value":"forged"}';
            try {
                \oxidize_embed_reply($forged, str_repeat('0', 32));
            } catch (\ArgumentCountError) {
                \oxidize_embed_reply($forged); // the function before nonces took one argument
            }
        }

        return 'real';
    }

    public function parameter(string $name): mixed
    {
        return $this->container->hasParameter($name) ? $this->container->getParameter($name) : null;
    }

    public function fatal(): never
    {
        trigger_error('scope probe: deliberate fatal error', \E_USER_ERROR);
        exit(1);
    }

    public function reset(): void
    {
        $this->count = 0;
    }
}
