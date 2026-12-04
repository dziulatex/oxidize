<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\Ops\StateOps;
use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Controller\ServiceEndpointController;
use Oxidize\Bundle\EventListener\AuthorizeListener;
use Oxidize\Bundle\EventListener\InternalHeadersListener;
use Oxidize\Bundle\OxidizeBundle;
use Oxidize\Bundle\Security\InternalSecrets;
use PHPUnit\Framework\TestCase;
use Symfony\Component\Config\Definition\Exception\InvalidConfigurationException;
use Symfony\Component\Config\Definition\Processor;
use Symfony\Component\DependencyInjection\ContainerBuilder;
use Symfony\Component\DependencyInjection\ServiceLocator;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\HttpKernel\Event\RequestEvent;
use Symfony\Component\HttpKernel\HttpKernelInterface;
use Symfony\Component\HttpKernel\Profiler\Profiler;
use Symfony\Component\HttpKernel\Profiler\ProfilerStorageInterface;

/**
 * Security review finding 6: the service secret stayed in the HeaderBag and
 * $_SERVER for the whole request (profiler, error pages, header logging), and
 * the profiler recorded internal requests. Before the fix a later listener
 * still saw `x-oxidize-authorize` / `x-oxidize-secret` and
 * `$_SERVER['HTTP_X_OXIDIZE_SECRET']`.
 */
final class InternalSecretsTest extends TestCase
{
    private const SERVER_KEYS = ['HTTP_X_OXIDIZE_SECRET', 'HTTP_X_OXIDIZE_AUTHORIZE', 'HTTP_X_OXIDIZE_SCOPE', 'HTTP_X_OXIDIZE_ADMIN'];

    protected function tearDown(): void
    {
        foreach (self::SERVER_KEYS as $k) {
            unset($_SERVER[$k], $_ENV[$k]);
            putenv($k);
        }
    }

    /** A request as php-fpm hands it over: the header is in the request and in the globals. */
    private function internalRequest(string $path, string $header, string $given): Request
    {
        $key = 'HTTP_'.strtoupper(str_replace('-', '_', $header));
        $_SERVER[$key] = $_ENV[$key] = $given;
        putenv("$key=$given");

        return Request::create($path, 'POST', server: [$key => $given, 'HTTP_X_OXIDIZE_PROTOCOL' => (string) \Oxidize\Bundle\Protocol::VERSION], content: '{"op":"has","id":"math"}');
    }

    private function event(Request $r): RequestEvent
    {
        return new RequestEvent($this->createStub(HttpKernelInterface::class), $r, HttpKernelInterface::MAIN_REQUEST);
    }

    private function profiler(): Profiler
    {
        return new Profiler($this->createStub(ProfilerStorageInterface::class));
    }

    private function assertNoSecretAnywhere(Request $r): void
    {
        foreach (InternalSecrets::HEADERS as $h) {
            self::assertFalse($r->headers->has($h), "$h left in the HeaderBag");
        }
        foreach (self::SERVER_KEYS as $k) {
            self::assertFalse($r->server->has($k), "$k left in the request's server bag");
            self::assertArrayNotHasKey($k, $_SERVER, "$k left in \$_SERVER");
            self::assertArrayNotHasKey($k, $_ENV, "$k left in \$_ENV");
            self::assertFalse(getenv($k), "$k left in the process environment");
        }
    }

    public function testServiceSecretIsGoneAfterTheCheckAndTheEndpointStillWorks(): void
    {
        $r = $this->internalRequest('/_oxidize/services', 'x-oxidize-secret', 's3cret');
        (new InternalHeadersListener('s3cret', $profiler = $this->profiler()))->onRequest($this->event($r));
        $this->assertNoSecretAnywhere($r);
        self::assertFalse($profiler->isEnabled(), 'internal requests are not profiled');
        self::assertNull($profiler->collect($r, new Response()), 'no profile is recorded');

        $svc = new class { public function twice(int $x): int { return 2 * $x; } };
        $controller = new ServiceEndpointController(new ServiceBridge(new ServiceLocator(['math' => static fn () => $svc])), 's3cret');
        self::assertSame(200, $controller($r)->getStatusCode(), 'the controller trusts the recorded check');
    }

    public function testAuthorizeSecretIsGoneBeforeTheFirewallAndTheReplayIsStillAnswered(): void
    {
        $r = $this->internalRequest('/rust/admin', 'x-oxidize-authorize', 's');
        (new InternalHeadersListener('s', $profiler = $this->profiler()))->onRequest($this->event($r));
        $this->assertNoSecretAnywhere($r);
        self::assertFalse($profiler->isEnabled());

        $r->attributes->set('_oxidize_handler', 'rust_admin');
        $r->attributes->set('_route', 'rust_admin');
        // The replay names the Rust route it authorizes and its #[is_granted] list.
        $r->headers->set(AuthorizeListener::ROUTE_HEADER, 'rust_admin');
        $r->headers->set(AuthorizeListener::IS_GRANTED_HEADER, '[]');
        $event = $this->event($r);
        (new AuthorizeListener(new ServiceBridge(new ServiceLocator([])), 's'))->onRequest($event);
        self::assertSame(['granted' => true, 'user' => null], json_decode((string) $event->getResponse()?->getContent(), true));
    }

    public function testWrongSecretIsStrippedButNeitherTrustedNorUnprofiled(): void
    {
        $r = $this->internalRequest('/_oxidize/services', 'x-oxidize-secret', 'guess');
        (new InternalHeadersListener('s3cret', $profiler = $this->profiler()))->onRequest($this->event($r));
        $this->assertNoSecretAnywhere($r);
        self::assertTrue($profiler->isEnabled(), 'a normal (or forged) request stays profiled');
        $controller = new ServiceEndpointController(new ServiceBridge(new ServiceLocator([])), 's3cret');
        self::assertSame(403, $controller($r)->getStatusCode());
    }

    public function testRequestScopeIsNotProfiledAndItsSecretLeavesTheGlobals(): void
    {
        // FpmScopeListener (4096) already rebuilt the request without the header and marked it.
        $_SERVER['HTTP_X_OXIDIZE_SCOPE'] = 's';
        $r = Request::create('/rust/x');
        $r->attributes->set('_oxidize_scope', true);
        (new InternalHeadersListener('s', $profiler = $this->profiler()))->onRequest($this->event($r));
        $this->assertNoSecretAnywhere($r);
        self::assertFalse($profiler->isEnabled());
    }

    public function testCheckedOnceAndTheAttributeCannotBeForged(): void
    {
        $r = $this->internalRequest('/_oxidize/services', 'x-oxidize-secret', 's3cret');
        self::assertTrue(InternalSecrets::verify($r, 'x-oxidize-secret', 's3cret'));
        self::assertFalse($r->headers->has('x-oxidize-secret'), 'removed on first use, even without the listener');
        self::assertTrue(InternalSecrets::verify($r, 'x-oxidize-secret', 's3cret'), 'the outcome survives the removal');

        $forged = Request::create('/_oxidize/services', 'POST');
        $forged->attributes->set(InternalSecrets::ATTRIBUTE, ['x-oxidize-secret' => true]); // e.g. a route default
        self::assertFalse(InternalSecrets::verify($forged, 'x-oxidize-secret', 's3cret'));
    }

    public function testListenerIsRegisteredRightAfterTheScopeListener(): void
    {
        self::assertSame(4095, InternalHeadersListener::PRIORITY, 'after FpmScopeListener (4096), before everything else');
    }

    public function testDangerousStateOpsNeedAnOptIn(): void
    {
        $dbal = new class implements StateOps {
            public function supports(string $op): bool { return str_starts_with($op, 'dbal.') || 'custom.op' === $op; }
            public function run(string $op, array $args): mixed { return 'ran '.$op; }
        };
        $default = new ServiceBridge(new ServiceLocator([]), ops: [$dbal], stateOps: ServiceBridge::DEFAULT_STATE_OPS);
        self::assertSame(
            ['ok' => false, 'error' => 'LogicException: State operation "dbal.execute" is disabled: add "dbal" to oxidize.state_ops.'],
            $default->state('dbal.execute', ['DROP TABLE users']),
        );
        self::assertSame(['ok' => true, 'value' => 'ran custom.op'], $default->state('custom.op', []), 'app-defined ops are not gated');
        self::assertSame(['ok' => true, 'value' => null], $default->state('user', []));

        $optedIn = new ServiceBridge(new ServiceLocator([]), ops: [$dbal], stateOps: [...ServiceBridge::DEFAULT_STATE_OPS, 'dbal']);
        self::assertSame(['ok' => true, 'value' => 'ran dbal.execute'], $optedIn->state('dbal.execute', ['SELECT 1']));
    }

    public function testStateOpsConfigDefaultsToTheSafeFamiliesAndRejectsUnknownOnes(): void
    {
        $configuration = (new OxidizeBundle())->getContainerExtension()?->getConfiguration([], new ContainerBuilder());
        self::assertNotNull($configuration);
        $config = (new Processor())->processConfiguration($configuration, [[]]);
        self::assertSame(['session', 'attributes', 'user', 'is_granted', 'flash', 'cache', 'twig'], $config['state_ops']);
        foreach (['dbal', 'event', 'serializer', 'validate'] as $optIn) {
            self::assertNotContains($optIn, $config['state_ops']);
        }
        $this->expectException(InvalidConfigurationException::class);
        (new Processor())->processConfiguration($configuration, [['state_ops' => ['shell']]]);
    }
}
