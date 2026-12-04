<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\EventListener\FpmScopeListener;
use Oxidize\Bundle\Scope\ScopeChannel;
use Oxidize\Bundle\Scope\ScopeInputStream;
use Oxidize\Bundle\Scope\ScopeRequest;
use PHPUnit\Framework\Attributes\RunInSeparateProcess;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ServiceLocator;
use Symfony\Component\HttpFoundation\Cookie;
use Symfony\Component\HttpFoundation\File\UploadedFile;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\RequestStack;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\HttpFoundation\Session\Session;
use Symfony\Component\HttpFoundation\Session\Storage\MockArraySessionStorage;
use Symfony\Component\HttpFoundation\Session\Storage\NativeSessionStorage;
use Symfony\Component\HttpKernel\Event\RequestEvent;
use Symfony\Component\HttpKernel\Event\ResponseEvent;
use Symfony\Component\HttpKernel\Event\TerminateEvent;
use Symfony\Component\HttpKernel\HttpKernelInterface;
use Symfony\Component\Security\Core\Authorization\AuthorizationCheckerInterface;
use Symfony\Component\Security\Core\Exception\AccessDeniedException;

/** php-fpm request scopes: the channel, the request rebuild and the listener. */
final class FpmScopeTest extends TestCase
{
    private const NONCE = '0123456789abcdef0123456789abcdef';

    protected function tearDown(): void
    {
        ScopeInputStream::uninstall();
    }

    /** @return resource */
    private static function input(string ...$frames)
    {
        $in = fopen('php://memory', 'w+b');
        foreach ($frames as $f) {
            fwrite($in, \sprintf('%08x', \strlen($f)).$f);
        }
        rewind($in);

        return $in;
    }

    /** @return list<array<string, mixed>> */
    private static function frames(string $out): array
    {
        $frames = [];
        foreach (explode("\n", $out) as $line) {
            if (str_starts_with($line, ScopeChannel::MARK)) {
                $frames[] = json_decode(substr($line, 1), true, 512, \JSON_THROW_ON_ERROR);
            }
        }

        return $frames;
    }

    public function testChannelReadsLengthPrefixedFramesUntilTheEndOfInput(): void
    {
        $c = new ScopeChannel(self::input('{"op":"call"}', '', str_repeat('x', 70000)), static function () {});
        self::assertSame('{"op":"call"}', $c->read());
        self::assertSame('', $c->read(), 'an empty frame (an empty body)');
        self::assertSame(70000, \strlen((string) $c->read()));
        self::assertNull($c->read(), 'Rust closed its end');
        $truncated = fopen('php://memory', 'w+b');
        fwrite($truncated, '00000010abc');
        rewind($truncated);
        self::assertNull((new ScopeChannel($truncated))->read(), 'a frame cut short ends the scope');
    }

    public function testChannelRefusesAMalformedFrame(): void
    {
        $in = fopen('php://memory', 'w+b');
        fwrite($in, 'GET / HTTP/1.1');
        rewind($in);
        $this->expectException(\UnexpectedValueException::class);
        (new ScopeChannel($in))->read();
    }

    public function testChannelWritesOneLinePerFrameAndDropsStrayOutput(): void
    {
        $out = '';
        $base = ob_get_level();
        $c = new ScopeChannel(self::input(), static function (string $line) use (&$out) { $out .= $line; }, $base);
        try {
            $c->bind(self::NONCE);
            $c->start();
            $c->write(['t' => 'opened', 'user' => null]);
            echo "Warning: something\n";
            $c->write(['t' => 'reply', 'seq' => 1, 'r' => ['ok' => true, 'value' => "a\nb\x1ec", 'f' => 1.0]]);
        } finally {
            while (ob_get_level() > $base) {
                ob_end_clean();
            }
        }
        self::assertSame(2, substr_count($out, "\n"), 'newlines inside values are escaped');
        self::assertSame(1, substr_count($out, "\x1e") - 1, 'a 0x1E inside a value is escaped');
        self::assertSame([
            ['n' => self::NONCE, 't' => 'opened', 'user' => null],
            ['n' => self::NONCE, 't' => 'reply', 'seq' => 1, 'r' => ['ok' => true, 'value' => "a\nb\x1ec", 'f' => 1.0]],
        ], self::frames($out));
        self::assertStringContainsString('"f":1.0', $out, 'floats keep their type');
        self::assertSame(\strlen("Warning: something\n"), $c->dropped());
    }

    public function testChannelMustBeStartedBeforeWriting(): void
    {
        $this->expectException(\LogicException::class);
        $c = new ScopeChannel(self::input(), static function () {});
        $c->bind(self::NONCE);
        $c->write(['t' => 'reply']);
    }

    // Security review HIGH 1: frames must carry the nonce of Rust's meta frame.
    public function testChannelNeverWritesWithoutAValidNonce(): void
    {
        foreach ([null, '', 'ABCDEF0123456789abcdef0123456789', self::NONCE."\n", 'x'.self::NONCE] as $bad) {
            try {
                (new ScopeChannel(self::input(), static function () {}))->bind($bad);
                self::fail('accepted nonce '.var_export($bad, true));
            } catch (\InvalidArgumentException) {
            }
        }
        $c = new ScopeChannel(self::input(), static function () {}, ob_get_level());
        $c->start();
        $this->expectException(\LogicException::class);
        $c->write(['t' => 'opened']);
    }

    public function testAScopeWithoutANonceNeverOpens(): void
    {
        $server = $_SERVER;
        try {
            $this->expectException(\InvalidArgumentException::class);
            $this->scope([json_encode(['method' => 'GET', 'uri' => '/rust/x', 'route' => 'rust_x', 'is_granted' => [], 'protocol' => \Oxidize\Bundle\Protocol::VERSION]), '']);
        } finally {
            $_SERVER = $server;
        }
    }

    public function testRebuildRestoresTheRealRequest(): void
    {
        $server = $_SERVER;
        try {
            $r = Request::create('/_oxidize/scope', 'PUT', [], ['sid' => 'abc'], [], [
                'CONTENT_TYPE' => ScopeChannel::CONTENT_TYPE, 'HTTP_X_OXIDIZE_SCOPE' => 's', 'HTTP_AUTHORIZATION' => 'Basic dXNlcjp1c2Vy',
            ]);
            self::assertSame([], ScopeRequest::rebuild($r, ['method' => 'post', 'uri' => '/rust/x?q=1&l[]=a', 'content_type' => 'application/x-www-form-urlencoded'], 'a=1&b[]=2'));
            self::assertSame(['POST', '/rust/x', ['q' => '1', 'l' => ['a']], ['a' => '1', 'b' => ['2']]], [$r->getMethod(), $r->getPathInfo(), $r->query->all(), $r->request->all()]);
            self::assertSame(['a=1&b[]=2', 'application/x-www-form-urlencoded', '9'], [$r->getContent(), $r->headers->get('Content-Type'), $r->headers->get('Content-Length')]);
            self::assertNull($r->headers->get('x-oxidize-scope'), 'the secret is gone');
            self::assertSame(['abc', 'user'], [$r->cookies->get('sid'), $r->getUser()], 'cookies and credentials kept');
            self::assertSame('/rust/x?q=1&l[]=a', $_SERVER['REQUEST_URI'], 'superglobals follow');

            $json = Request::create('/_oxidize/scope', 'PUT', server: ['CONTENT_TYPE' => ScopeChannel::CONTENT_TYPE]);
            ScopeRequest::rebuild($json, ['method' => 'PATCH', 'uri' => '/x', 'content_type' => 'application/json'], '{"a":1}');
            self::assertSame(['PATCH', '{"a":1}', []], [$json->getMethod(), $json->getContent(), $json->request->all()]);

            $get = Request::create('/_oxidize/scope', 'PUT', server: ['CONTENT_TYPE' => ScopeChannel::CONTENT_TYPE]);
            ScopeRequest::rebuild($get, ['method' => 'GET', 'uri' => '/x', 'content_type' => null], '');
            self::assertNull($get->headers->get('Content-Type'));
        } finally {
            $_SERVER = $server;
        }
    }

    public function testRebuildParsesMultipartUploads(): void
    {
        $server = $_SERVER;
        $body = "--B\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nhi\r\n"
            ."--B\r\nContent-Disposition: form-data; name=\"doc[]\"; filename=\"a.txt\"\r\nContent-Type: text/plain\r\n\r\nhello\r\n--B--\r\n";
        try {
            $r = Request::create('/_oxidize/scope', 'PUT', server: ['CONTENT_TYPE' => ScopeChannel::CONTENT_TYPE]);
            $uploads = ScopeRequest::rebuild($r, ['method' => 'POST', 'uri' => '/up', 'content_type' => 'multipart/form-data; boundary=B'], $body);
            self::assertCount(1, $uploads);
            self::assertSame(['title' => 'hi'], $r->request->all());
            self::assertSame('', $r->getContent(), 'like PHP: no raw body for multipart');
            $file = $r->files->get('doc')[0];
            self::assertInstanceOf(UploadedFile::class, $file);
            self::assertSame(['a.txt', 'text/plain', 'hello', true], [$file->getClientOriginalName(), $file->getClientMimeType(), file_get_contents($file->getPathname()), $file->isValid()]);
            unlink($uploads[0]);
        } finally {
            $_SERVER = $server;
        }
    }

    // Security review MEDIUM 7: every file part became a temp file, before the
    // firewall, whatever max_file_uploads / upload_max_filesize said.
    public function testMultipartHonoursPhpsUploadLimits(): void
    {
        $part = static fn (int $i, string $content) => "--B\r\nContent-Disposition: form-data; name=\"f$i\"; filename=\"$i.txt\"\r\n\r\n$content\r\n";
        $body = implode('', array_map(static fn ($i) => $part($i, 'x'), range(0, 20)))."--B--\r\n";
        [, $files, $paths] = ScopeRequest::multipart('multipart/form-data; boundary=B', $body);
        self::assertSame((int) \ini_get('max_file_uploads'), \count($files), 'default: ini max_file_uploads (20)');
        self::assertSame(20, \count($paths), 'no temp file for the 21st');
        array_map('unlink', $paths);
        [, $files, $paths] = ScopeRequest::multipart('multipart/form-data; boundary=B', $body, 2);
        self::assertSame(['f0', 'f1'], array_keys($files));
        array_map('unlink', $paths);
        $big = $part(0, str_repeat('y', 11)).$part(1, 'small')."--B--\r\n";
        [, $files, $paths] = ScopeRequest::multipart('multipart/form-data; boundary=B', $big, 20, 10);
        self::assertSame([\UPLOAD_ERR_INI_SIZE, \UPLOAD_ERR_OK], [$files['f0']->getError(), $files['f1']->getError()]);
        self::assertCount(1, $paths, 'no temp file for the oversized one');
        array_map('unlink', $paths);
        self::assertSame([2097152, 524288, 1073741824, 100, 0], array_map(ScopeRequest::iniBytes(...), ['2M', '512k', '1G', '100', '']));
    }

    public function testRebuildRefusesAnInvalidMetaFrame(): void
    {
        $this->expectException(\InvalidArgumentException::class);
        ScopeRequest::rebuild(Request::create('/_oxidize/scope'), ['method' => 'GET', 'uri' => 'http://evil/'], '');
    }

    private function bridge(RequestStack $stack, array $granted): ServiceBridge
    {
        $checker = new class($granted) implements AuthorizationCheckerInterface {
            public function __construct(private array $granted)
            {
            }

            public function isGranted(mixed $attribute, mixed $subject = null, ?\Symfony\Component\Security\Core\Authorization\AccessDecision $accessDecision = null): bool
            {
                return \in_array($attribute, $this->granted, true);
            }
        };
        $counter = new class { public int $n = 0; public function inc(): int { return ++$this->n; } };

        return new ServiceBridge(new ServiceLocator(['counter' => static fn () => $counter]), null, $stack, null, $checker);
    }

    /** @return array{0: FpmScopeListener, 1: Request, 2: \Closure(): string, 3: HttpKernelInterface, 4: RequestEvent} */
    private function scope(array $frames, array $granted = ['ROLE_USER'], string $given = 's3cret', array $server = []): array
    {
        $out = '';
        $base = ob_get_level();
        $stack = new RequestStack();
        // Not an arrow function: it would capture $out by value.
        $listener = new FpmScopeListener($this->bridge($stack, $granted), 's3cret', static function () use (&$out, $frames, $base) {
            return new ScopeChannel(self::input(...$frames), static function (string $line) use (&$out) { $out .= $line; }, $base);
        });
        $r = Request::create('/_oxidize/scope', 'PUT', server: ['CONTENT_TYPE' => ScopeChannel::CONTENT_TYPE, 'HTTP_X_OXIDIZE_SCOPE' => $given] + $server);
        $stack->push($r);
        $kernel = $this->createMock(HttpKernelInterface::class);
        $listener->onRequest($event = new RequestEvent($kernel, $r, HttpKernelInterface::MAIN_REQUEST));

        return [$listener, $r, static function () use (&$out) { return $out; }, $kernel, $event];
    }

    private static function meta(array $isGranted = []): string
    {
        return json_encode(['method' => 'GET', 'uri' => '/rust/x', 'content_type' => null, 'route' => 'rust_x', 'is_granted' => $isGranted, 'nonce' => self::NONCE, 'protocol' => \Oxidize\Bundle\Protocol::VERSION]);
    }

    // Symfony Demo case study: the scope presets _controller, so the router
    // never ran: no _route_params, no _locale (the LocaleListener did nothing).
    public function testTheRoutesParamsAreSetAsTheRouterWould(): void
    {
        $server = $_SERVER;
        try {
            $meta = json_decode(self::meta(), true);
            $meta['params'] = ['_locale' => 'pl', 'id' => '7', 'bad' => ['x']];
            [, $r] = $this->scope([json_encode($meta), '']);
            self::assertSame(['_locale' => 'pl', 'id' => '7'], $r->attributes->get('_route_params'));
            self::assertSame(['pl', '7'], [$r->attributes->get('_locale'), $r->attributes->get('id')]);
            self::assertFalse($r->attributes->has('bad'));
        } finally {
            $_SERVER = $server;
        }
    }

    public function testOnlyTheSecretScopeRequestIsTouched(): void
    {
        $server = $_SERVER;
        try {
            [, $r] = $this->scope([self::meta(), ''], given: 'wrong');
            self::assertSame(['/_oxidize/scope', false], [$r->getPathInfo(), $r->attributes->has('_controller')]);
            $listener = new FpmScopeListener($this->bridge(new RequestStack(), []), '');
            $other = Request::create('/rust/x', 'PUT', server: ['CONTENT_TYPE' => ScopeChannel::CONTENT_TYPE, 'HTTP_X_OXIDIZE_SCOPE' => '']);
            $listener->onRequest(new RequestEvent($this->createMock(HttpKernelInterface::class), $other, HttpKernelInterface::MAIN_REQUEST));
            self::assertFalse($other->attributes->has('_controller'), 'no secret configured: never');
            [, $r] = $this->scope([self::meta(['ROLE_ADMIN']), '']);
            self::assertSame(['/rust/x', 'rust_x', true, ['ROLE_ADMIN']], [$r->getPathInfo(), $r->attributes->get('_route'), $r->attributes->get('_oxidize_scope'), $r->attributes->get('_oxidize_scope_is_granted')]);
            self::assertIsCallable($r->attributes->get('_controller'), 'the router will not match: Rust routed already');
        } finally {
            $_SERVER = $server;
        }
    }

    // Security review 2 HIGH 1: access_control {^/rust/admin, methods: [POST],
    // ROLE_ADMIN}; anonymous `POST /rust/admin/delete` with
    // `X-HTTP-Method-Override: PATCH` (or `_method=PATCH` with
    // framework.http_method_override): Rust guarded the POST, Symfony saw
    // PATCH, no rule matched, the scope opened and the POST handler ran
    // anonymously. Now the scope is refused (400) before the firewall runs.
    public function testAnOverriddenMethodNeverOpensTheScope(): void
    {
        $server = $_SERVER;
        $meta = static function (string $method, string $uri = '/rust/admin/delete', ?string $type = null): string {
            return json_encode(['method' => $method, 'uri' => $uri, 'content_type' => $type, 'route' => 'rust_x', 'is_granted' => [], 'nonce' => self::NONCE, 'protocol' => \Oxidize\Bundle\Protocol::VERSION]);
        };
        try {
            // The header works whatever framework.http_method_override says.
            $this->assertRefused($this->scope([$meta('POST'), ''], server: ['HTTP_X_HTTP_METHOD_OVERRIDE' => 'PATCH']));
            // An invalid override (Symfony throws on it) is refused too.
            $this->assertRefused($this->scope([$meta('POST'), ''], server: ['HTTP_X_HTTP_METHOD_OVERRIDE' => 'PA TCH']));
            Request::enableHttpMethodParameterOverride();
            $this->assertRefused($this->scope([$meta('POST', '/rust/admin/delete', 'application/x-www-form-urlencoded'), '_method=PATCH']));
            $this->assertRefused($this->scope([$meta('POST', '/rust/admin/delete?_method=DELETE'), '']));
            // No override: the scope opens as usual (also for a PATCH itself).
            foreach (['POST', 'PATCH'] as $method) {
                [, $r, , , $event] = $this->scope([$meta($method, '/rust/admin/delete', 'application/x-www-form-urlencoded'), 'a=1']);
                self::assertTrue($r->attributes->has('_controller'), $method);
                self::assertFalse($event->hasResponse());
                self::assertSame($method, $r->getMethod());
            }
        } finally {
            (fn () => self::$httpMethodParameterOverride = false)->bindTo(null, Request::class)();
            $_SERVER = $server;
        }
    }

    /** @param array{0: FpmScopeListener, 1: Request, 2: \Closure(): string, 3: HttpKernelInterface, 4: RequestEvent} $scope */
    private function assertRefused(array $scope): void
    {
        [$listener, $r, , $kernel, $event] = $scope;
        self::assertFalse($r->attributes->has('_controller'), 'the scope controller never runs');
        $response = $event->getResponse();
        self::assertSame(400, $response?->getStatusCode());
        // The refusal reaches Rust as Symfony's own answer.
        $listener->onResponse(new ResponseEvent($kernel, $r, HttpKernelInterface::MAIN_REQUEST, $response));
        self::assertSame('answer', $response->headers->get('x-oxidize-scope'));
    }

    public function testARefusalIsMarkedAsSymfonysAnswer(): void
    {
        $server = $_SERVER;
        try {
            [$listener, $r, , $kernel] = $this->scope([self::meta(['ROLE_ADMIN']), '']);
            try {
                $r->attributes->get('_controller')($r);
                self::fail('expected AccessDeniedException');
            } catch (AccessDeniedException $e) {
                self::assertSame(['ROLE_ADMIN'], $e->getAttributes());
            }
            $response = new Response('denied', 403);
            $listener->onResponse(new ResponseEvent($kernel, $r, HttpKernelInterface::MAIN_REQUEST, $response));
            self::assertSame(['answer', 'denied'], [$response->headers->get('x-oxidize-scope'), $response->getContent()]);
        } finally {
            $_SERVER = $server;
        }
    }

    #[RunInSeparateProcess]
    public function testTheControllerServesOperationsUntilTheEndAndReportsTheFinalHeaders(): void
    {
        [$listener, $r, $out, $kernel] = $this->scope([
            self::meta(['ROLE_USER']), '',
            '{"op":"call","id":"counter","method":"inc","args":[],"seq":1}',
            '{"op":"call","id":"counter","method":"inc","args":[],"seq":2}',
            '{"op":"has","id":"counter","seq":3}',
            '{"op":"state","state":"is_granted","args":["ROLE_ADMIN"],"seq":4}',
            'not json',
            '{"op":"nope","seq":6}',
            '{"op":"end"}',
            '{"op":"call","id":"counter","method":"inc","args":[]}',
        ]);
        $r->setSession($session = new Session(new MockArraySessionStorage()));
        $session->start();
        $base = ob_get_level();
        try {
            $response = $r->attributes->get('_controller')($r);
            self::assertSame(204, $response->getStatusCode());
            self::assertFalse($session->isStarted(), 'saved before the headers went out; it restarts on demand');
            self::assertSame(['0', ''], [\ini_get('session.use_cookies'), \ini_get('session.cache_limiter')]);
            $response->headers->setCookie(Cookie::create('MOCKSESSID', 'abc'));
            $listener->onResponse($finished = new ResponseEvent($kernel, $r, HttpKernelInterface::MAIN_REQUEST, $response));
            // Symfony Demo case study: Response::send() re-sent the headers (deprecation on 7.4, warning on 8).
            self::assertInstanceOf(\Oxidize\Bundle\Scope\ScopeStreamResponse::class, $finished->getResponse());
            self::assertSame($finished->getResponse(), $finished->getResponse()->sendHeaders());
            self::assertSame('', (string) $finished->getResponse()->getContent());
        } finally {
            while (ob_get_level() > $base) {
                ob_end_clean();
            }
        }
        $frames = self::frames($out());
        self::assertSame(['n' => self::NONCE, 't' => 'opened', 'protocol' => \Oxidize\Bundle\Protocol::VERSION, 'user' => null], $frames[0]);
        self::assertSame([1, 2, 3, 4, null, 6], array_map(static fn ($f) => $f['seq'], \array_slice($frames, 1, 6)), 'every reply names its operation');
        self::assertSame([self::NONCE], array_values(array_unique(array_column($frames, 'n'))), 'every frame carries the nonce');
        self::assertSame([1, 2, true, false], array_map(static fn ($f) => $f['r']['value'] ?? null, \array_slice($frames, 1, 4)), 'one container: the counter keeps counting');
        self::assertStringContainsString('JsonException', $frames[5]['r']['error']);
        self::assertSame(['ok' => false, 'error' => 'unknown op'], $frames[6]['r']);
        self::assertSame('finished', $frames[7]['t'], 'nothing after "end" is served');
        self::assertCount(8, $frames);
        self::assertSame(204, $frames[7]['status']);
        self::assertContains(['Set-Cookie', 'MOCKSESSID=abc; path=/; httponly; samesite=lax'], $frames[7]['headers']);
        self::assertNull($response->headers->get('x-oxidize-scope'));
        $listener->onTerminate(new TerminateEvent($kernel, $r, $response));
    }

    // Security review 2 LOW 7: when Rust cut a scope (OXIDIZE_SCOPE_MAX_MS,
    // the shutdown) PHP saw the end of its input, returned 204 and
    // kernel.response saved the half-modified session, whose cookie never
    // reached the client. Now a channel that ends without `end` saves nothing.
    #[RunInSeparateProcess]
    public function testACutScopeNeverSavesItsSession(): void
    {
        $dir = sys_get_temp_dir().'/oxidize-sess-'.bin2hex(random_bytes(4));
        mkdir($dir);
        ini_set('session.save_handler', 'files');
        ini_set('session.save_path', $dir);
        ini_set('session.use_cookies', '0');
        $file = static fn (string $id): string => (string) @file_get_contents($dir.'/sess_'.$id);
        try {
            foreach (['cut' => [], 'ended' => ['{"op":"end"}']] as $case => $tail) {
                $session = new Session(new NativeSessionStorage());
                $session->start();
                $session->set('k', 'before');
                $id = $session->getId();
                $session->save();
                [$listener, $r, , $kernel] = $this->scope([self::meta(), '', '{"op":"state","state":"session.set","args":["k","half"],"seq":1}', ...$tail]);
                $r->setSession($session);
                $base = ob_get_level();
                try {
                    $response = $r->attributes->get('_controller')($r);
                    // What Symfony's session listener does in kernel.response.
                    if ($session->isStarted()) {
                        $session->save();
                    }
                    $listener->onResponse(new ResponseEvent($kernel, $r, HttpKernelInterface::MAIN_REQUEST, $response));
                } finally {
                    while (ob_get_level() > $base) {
                        ob_end_clean();
                    }
                }
                if ('cut' === $case) {
                    self::assertStringNotContainsString('half', $file($id), 'nothing of the cut scope saved');
                    self::assertStringContainsString('before', $file($id), 'the session as it was');
                    self::assertTrue($r->attributes->get('_oxidize_scope_aborted'));
                } else {
                    self::assertNull($r->attributes->get('_oxidize_scope_aborted'));
                    self::assertStringContainsString('half', $file($id), 'a scope Rust ended saves as usual');
                }
                $listener->onTerminate(new TerminateEvent($kernel, $r, $response));
                if (\PHP_SESSION_ACTIVE === session_status()) {
                    session_write_close();
                }
            }
        } finally {
            array_map('unlink', glob($dir.'/*') ?: []);
            rmdir($dir);
        }
    }

    public function testPhpInputReadsTheOriginalBodyUntilTerminate(): void
    {
        $server = $_SERVER;
        try {
            $meta = json_encode(['method' => 'POST', 'uri' => '/rust/x', 'content_type' => 'application/json', 'route' => 'r', 'is_granted' => [], 'nonce' => self::NONCE, 'protocol' => \Oxidize\Bundle\Protocol::VERSION]);
            [$listener, $r, , $kernel] = $this->scope([$meta, '{"a":[1,2]}', '{"op":"end"}']);
            self::assertTrue($r->attributes->get('_oxidize_scope_fpm'), 'marks the request for ScopeSessionStorageFactory');
            self::assertSame('{"a":[1,2]}', file_get_contents('php://input'), 'the body, not the channel (which would block)');
            self::assertSame('{"a":[1,2]}', $r->getContent());
            $listener->onTerminate(new TerminateEvent($kernel, $r, new Response()));
            self::assertFalse(ScopeInputStream::installed(), 'PHP\'s own php:// again after the request');
        } finally {
            $_SERVER = $server;
        }
    }

    public function testTerminateRemovesUploadTempFiles(): void
    {
        $server = $_SERVER;
        try {
            $body = "--B\r\nContent-Disposition: form-data; name=\"f\"; filename=\"a\"\r\n\r\nx\r\n--B--\r\n";
            $meta = json_encode(['method' => 'POST', 'uri' => '/up', 'content_type' => 'multipart/form-data; boundary=B', 'route' => 'r', 'is_granted' => [], 'nonce' => self::NONCE, 'protocol' => \Oxidize\Bundle\Protocol::VERSION]);
            [$listener, $r, , $kernel] = $this->scope([$meta, $body]);
            $path = $r->files->get('f')->getPathname();
            self::assertFileExists($path);
            $listener->onTerminate(new TerminateEvent($kernel, $r, new Response()));
            self::assertFileDoesNotExist($path);
        } finally {
            $_SERVER = $server;
        }
    }
}
