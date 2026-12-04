<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Controller\ServiceEndpointController;
use Oxidize\Bundle\EventListener\AccessMapListener;
use Oxidize\Bundle\EventListener\AuthorizeListener;
use Oxidize\Bundle\EventListener\FpmScopeListener;
use Oxidize\Bundle\Protocol;
use Oxidize\Bundle\Scope\ScopeChannel;
use Oxidize\Bundle\Security\AccessMapExporter;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ServiceLocator;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpKernel\Event\RequestEvent;
use Symfony\Component\HttpKernel\HttpKernelInterface;

/**
 * The version handshake with the Rust side: every internal request of another
 * protocol version (or of none: a server from before the handshake) is refused
 * with 409 naming both versions; every answer names the bundle's version; a
 * mode A extension of another version fails the kernel boot in debug.
 */
final class ProtocolTest extends TestCase
{
    private string $errorLog = '';

    protected function setUp(): void
    {
        $this->errorLog = (string) ini_set('error_log', '/dev/null');
    }

    protected function tearDown(): void
    {
        ini_set('error_log', $this->errorLog);
    }

    private function event(Request $r): RequestEvent
    {
        return new RequestEvent($this->createMock(HttpKernelInterface::class), $r, HttpKernelInterface::MAIN_REQUEST);
    }

    /** @param array<string, string> $headers */
    private static function request(string $path, string $method, array $headers, string $content = ''): Request
    {
        $server = [];
        foreach ($headers as $name => $value) {
            $server['HTTP_'.strtoupper(str_replace('-', '_', $name))] = $value;
        }

        return Request::create($path, $method, server: $server, content: $content);
    }

    public function testMismatchMessagesNameBothVersions(): void
    {
        self::assertNull(Protocol::mismatch(Protocol::VERSION));
        self::assertNull(Protocol::mismatch((string) Protocol::VERSION));
        self::assertNull(Protocol::mismatch(' '.Protocol::VERSION.' '));
        $other = Protocol::mismatch('99');
        self::assertStringContainsString('the Symfony bundle speaks protocol '.Protocol::VERSION, (string) $other);
        self::assertStringContainsString('oxidize-server protocol 99', (string) $other);
        self::assertStringContainsString('deploy the bundle and the server together', (string) $other);
        self::assertStringContainsString('older than the version handshake', (string) Protocol::mismatch(null));
        self::assertStringContainsString('older than the version handshake', (string) Protocol::mismatch(''));
        self::assertNotNull(Protocol::mismatch('1.0'));
    }

    public function testTheServiceEndpointRefusesOtherVersionsAndNamesItsOwn(): void
    {
        $controller = new ServiceEndpointController(new ServiceBridge(new ServiceLocator([])), 's3cret');
        $payload = json_encode(['op' => 'has', 'id' => 'x']);
        foreach ([[], ['x-oxidize-protocol' => '99']] as $version) {
            $res = $controller(self::request('/_oxidize/services', 'POST', ['x-oxidize-secret' => 's3cret'] + $version, $payload));
            self::assertSame(409, $res->getStatusCode());
            self::assertSame((string) Protocol::VERSION, $res->headers->get('x-oxidize-protocol'));
            $body = json_decode((string) $res->getContent(), true);
            self::assertSame([false, Protocol::VERSION], [$body['ok'], $body['protocol']]);
            self::assertStringContainsString('deploy the bundle and the server together', $body['error']);
        }
        $res = $controller(self::request('/_oxidize/services', 'POST', ['x-oxidize-secret' => 's3cret', 'x-oxidize-protocol' => (string) Protocol::VERSION], $payload));
        self::assertSame([200, (string) Protocol::VERSION], [$res->getStatusCode(), $res->headers->get('x-oxidize-protocol')]);
        $res = $controller(self::request('/_oxidize/services', 'POST', ['x-oxidize-secret' => 'wrong'], $payload));
        self::assertSame([403, null], [$res->getStatusCode(), $res->headers->get('x-oxidize-protocol')], 'nothing for strangers');
    }

    public function testTheAccessMapIsTheStartupHandshake(): void
    {
        $listener = new AccessMapListener(new AccessMapExporter(), 's3cret');
        $listener->onRequest($e = $this->event(self::request(AccessMapListener::PATH, 'GET', ['x-oxidize-secret' => 's3cret', 'x-oxidize-protocol' => '2'])));
        self::assertSame([409, (string) Protocol::VERSION], [$e->getResponse()?->getStatusCode(), $e->getResponse()?->headers->get('x-oxidize-protocol')]);
        $listener->onRequest($e = $this->event(self::request(AccessMapListener::PATH, 'GET', ['x-oxidize-secret' => 's3cret', 'x-oxidize-protocol' => (string) Protocol::VERSION])));
        self::assertSame([200, (string) Protocol::VERSION], [$e->getResponse()?->getStatusCode(), $e->getResponse()?->headers->get('x-oxidize-protocol')]);
        self::assertSame(['version' => 1, 'dotall' => true, 'rules' => []], json_decode((string) $e->getResponse()?->getContent(), true));
    }

    public function testAReplayOfAnotherVersionIsRefusedAndAGrantNamesTheVersion(): void
    {
        $listener = new AuthorizeListener(new ServiceBridge(new ServiceLocator([])), 's');
        $replay = static function (?string $version): Request {
            $headers = ['x-oxidize-authorize' => 's', AuthorizeListener::ROUTE_HEADER => 'rust_x', AuthorizeListener::IS_GRANTED_HEADER => '[]', AuthorizeListener::NONCE_HEADER => 'n'];
            $r = self::request('/rust/x', 'GET', $headers + (null === $version ? [] : ['x-oxidize-protocol' => $version]));
            $r->attributes->add(['_oxidize_handler' => 'rust_x', '_route' => 'rust_x']);

            return $r;
        };
        foreach ([null, '0'] as $version) {
            $listener->onRequest($e = $this->event($replay($version)));
            self::assertSame(409, $e->getResponse()?->getStatusCode());
            self::assertNull($e->getResponse()?->headers->get(AuthorizeListener::GRANTED_HEADER), 'never a grant');
        }
        $listener->onRequest($e = $this->event($replay((string) Protocol::VERSION)));
        self::assertSame(200, $e->getResponse()?->getStatusCode());
        self::assertSame((string) Protocol::VERSION, $e->getResponse()?->headers->get('x-oxidize-protocol'));
        self::assertNotNull($e->getResponse()?->headers->get(AuthorizeListener::GRANTED_HEADER));
    }

    public function testAScopeOfAnotherVersionNeverOpens(): void
    {
        $server = $_SERVER;
        try {
            $meta = json_encode(['method' => 'GET', 'uri' => '/rust/x', 'route' => 'rust_x', 'is_granted' => [], 'nonce' => str_repeat('a', 32), 'protocol' => 7]);
            $in = fopen('php://memory', 'w+b');
            foreach ([$meta, ''] as $f) {
                fwrite($in, \sprintf('%08x', \strlen($f)).$f);
            }
            rewind($in);
            $listener = new FpmScopeListener(new ServiceBridge(new ServiceLocator([])), 's3cret', static fn () => new ScopeChannel($in, static function (string $line): void {}));
            $r = Request::create('/_oxidize/scope', 'PUT', server: ['CONTENT_TYPE' => ScopeChannel::CONTENT_TYPE, 'HTTP_X_OXIDIZE_SCOPE' => 's3cret']);
            $listener->onRequest($e = $this->event($r));
            $res = $e->getResponse();
            self::assertSame([409, (string) Protocol::VERSION], [$res?->getStatusCode(), $res?->headers->get('x-oxidize-protocol')]);
            self::assertStringContainsString('oxidize-server protocol 7', (string) $res?->getContent());
            self::assertFalse($r->attributes->has('_controller'), 'the scope did not open');
            self::assertFalse($r->headers->has('x-oxidize-scope'), 'the secret left the request');
        } finally {
            $_SERVER = $server;
        }
    }

    public function testAnExtensionOfAnotherVersionFailsTheBootInDebugAndIsLoggedOtherwise(): void
    {
        self::assertNull(Protocol::checkExtension(true, static fn () => Protocol::VERSION));
        self::assertNull(Protocol::checkExtension(true), 'no extension loaded: nothing to check');
        $error = Protocol::checkExtension(false, static fn () => 42);
        self::assertStringContainsString('the Oxidize PHP extension protocol 42', (string) $error);
        self::assertStringContainsString('deploy the bundle and the extension together', (string) $error);
        $this->expectException(\LogicException::class);
        $this->expectExceptionMessage('older than the version handshake');
        Protocol::checkExtension(true, static fn () => null);
    }
}
