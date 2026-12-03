<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\EventListener\FpmScopeListener;
use Oxidize\Bundle\Scope\ScopeChannel;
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
use Symfony\Component\HttpKernel\Event\RequestEvent;
use Symfony\Component\HttpKernel\Event\ResponseEvent;
use Symfony\Component\HttpKernel\Event\TerminateEvent;
use Symfony\Component\HttpKernel\HttpKernelInterface;
use Symfony\Component\Security\Core\Authorization\AuthorizationCheckerInterface;
use Symfony\Component\Security\Core\Exception\AccessDeniedException;

/** php-fpm request scopes: the channel, the request rebuild and the listener. */
final class FpmScopeTest extends TestCase
{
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
            $c->start();
            $c->write(['t' => 'opened', 'user' => null]);
            echo "Warning: something\n";
            $c->write(['t' => 'reply', 'r' => ['ok' => true, 'value' => "a\nb\x1ec", 'f' => 1.0]]);
        } finally {
            while (ob_get_level() > $base) {
                ob_end_clean();
            }
        }
        self::assertSame(2, substr_count($out, "\n"), 'newlines inside values are escaped');
        self::assertSame(1, substr_count($out, "\x1e") - 1, 'a 0x1E inside a value is escaped');
        self::assertSame([['t' => 'opened', 'user' => null], ['t' => 'reply', 'r' => ['ok' => true, 'value' => "a\nb\x1ec", 'f' => 1.0]]], self::frames($out));
        self::assertStringContainsString('"f":1.0', $out, 'floats keep their type');
        self::assertSame(\strlen("Warning: something\n"), $c->dropped());
    }

    public function testChannelMustBeStartedBeforeWriting(): void
    {
        $this->expectException(\LogicException::class);
        (new ScopeChannel(self::input(), static function () {}))->write(['t' => 'reply']);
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

    /** @return array{0: FpmScopeListener, 1: Request, 2: \Closure(): string, 3: HttpKernelInterface} */
    private function scope(array $frames, array $granted = ['ROLE_USER'], string $given = 's3cret'): array
    {
        $out = '';
        $base = ob_get_level();
        $stack = new RequestStack();
        // Not an arrow function: it would capture $out by value.
        $listener = new FpmScopeListener($this->bridge($stack, $granted), 's3cret', static function () use (&$out, $frames, $base) {
            return new ScopeChannel(self::input(...$frames), static function (string $line) use (&$out) { $out .= $line; }, $base);
        });
        $r = Request::create('/_oxidize/scope', 'PUT', server: ['CONTENT_TYPE' => ScopeChannel::CONTENT_TYPE, 'HTTP_X_OXIDIZE_SCOPE' => $given]);
        $stack->push($r);
        $kernel = $this->createMock(HttpKernelInterface::class);
        $listener->onRequest(new RequestEvent($kernel, $r, HttpKernelInterface::MAIN_REQUEST));

        return [$listener, $r, static function () use (&$out) { return $out; }, $kernel];
    }

    private static function meta(array $isGranted = []): string
    {
        return json_encode(['method' => 'GET', 'uri' => '/rust/x', 'content_type' => null, 'route' => 'rust_x', 'is_granted' => $isGranted]);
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
            '{"op":"call","id":"counter","method":"inc","args":[]}',
            '{"op":"call","id":"counter","method":"inc","args":[]}',
            '{"op":"has","id":"counter"}',
            '{"op":"state","state":"is_granted","args":["ROLE_ADMIN"]}',
            'not json',
            '{"op":"nope"}',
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
            $listener->onResponse(new ResponseEvent($kernel, $r, HttpKernelInterface::MAIN_REQUEST, $response));
        } finally {
            while (ob_get_level() > $base) {
                ob_end_clean();
            }
        }
        $frames = self::frames($out());
        self::assertSame(['t' => 'opened', 'user' => null], $frames[0]);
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

    public function testTerminateRemovesUploadTempFiles(): void
    {
        $server = $_SERVER;
        try {
            $body = "--B\r\nContent-Disposition: form-data; name=\"f\"; filename=\"a\"\r\n\r\nx\r\n--B--\r\n";
            $meta = json_encode(['method' => 'POST', 'uri' => '/up', 'content_type' => 'multipart/form-data; boundary=B', 'route' => 'r', 'is_granted' => []]);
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
