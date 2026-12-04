<?php

declare(strict_types=1);

namespace App\Tests;

use Oxidize\Bundle\DataCollector\OxidizeDataCollector;
use Symfony\Bundle\FrameworkBundle\KernelBrowser;
use Symfony\Bundle\FrameworkBundle\Test\WebTestCase;
use Symfony\Component\HttpKernel\DataCollector\TimeDataCollector;

/**
 * The profiler's "Rust" panel (OxidizeDataCollector) on real requests through
 * the extension. Requires the extension (`php -d extension=...`).
 */
final class ProfilerTest extends WebTestCase
{
    protected function setUp(): void
    {
        if (!class_exists(\Oxidize\Kernel::class, false)) {
            self::markTestSkipped('Oxidize demo extension is not loaded.');
        }
    }

    private function collector(KernelBrowser $client): OxidizeDataCollector
    {
        $profile = $client->getProfile();
        self::assertNotFalse($profile, 'the request was profiled');
        $collector = $profile->getCollector('oxidize');
        self::assertInstanceOf(OxidizeDataCollector::class, $collector);

        return $collector;
    }

    /**
     * @return list<array<string, mixed>>
     */
    private static function find(OxidizeDataCollector $c, string $kind, ?string $name = null): array
    {
        return array_values(array_filter($c->getEvents(), static fn (array $e) => $e['kind'] === $kind && (null === $name || $e['name'] === $name)));
    }

    public function testRustRouteCallingAPhpServiceIsRecordedWithNesting(): void
    {
        $client = self::createClient();
        $client->enableProfiler();
        $client->request('GET', '/rust/greet/Ann');
        self::assertResponseIsSuccessful();

        $c = $this->collector($client);
        self::assertTrue($c->isAvailable());
        self::assertSame(['symfony_route' => 'rust_greet', 'handler' => 'rust_greet', 'is_granted' => [], 'fast' => false], $c->getRoute());

        [$route] = self::find($c, 'route', 'rust_greet');
        self::assertSame('ok', $route['status']);
        self::assertSame(200, $route['http_status']);
        self::assertGreaterThan(0, $route['arg_bytes']);
        self::assertGreaterThan(0, $route['result_bytes']);

        [$call] = self::find($c, 'php.service', 'App\Service\Greeter::greet');
        self::assertSame($route['id'], $call['parent'], 'the PHP call is nested in the route');
        self::assertSame($route['depth'] + 1, $call['depth']);
        self::assertSame(7, $call['arg_bytes'], '["Ann"]');
        self::assertSame(\strlen('"Hello, Ann! (greeted by PHP)"'), $call['result_bytes']);
        self::assertNull($call['args'], 'no contents unless oxidize.profiler.contents');

        $s = $c->getSummary();
        self::assertGreaterThanOrEqual(1, $s['php_to_rust']);
        self::assertGreaterThanOrEqual(1, $s['rust_to_php']);
        self::assertGreaterThan(0, $s['rust_us']);
        self::assertGreaterThan(0, $s['php_us']);
        self::assertFalse($c->hasProblems());

        // Stopwatch: both directions show in the Performance panel.
        $time = $client->getProfile()->getCollector('time');
        self::assertInstanceOf(TimeDataCollector::class, $time);
        self::assertArrayHasKey('rust: route rust_greet', $time->getEvents());
        self::assertArrayHasKey('php: App\Service\Greeter::greet', $time->getEvents());
        self::assertSame('oxidize', $time->getEvents()['rust: route rust_greet']->getCategory());
    }

    public function testIsGrantedListAndStateOperations(): void
    {
        $client = self::createClient();
        $client->enableProfiler();
        $client->request('GET', '/rust/whoami', server: ['PHP_AUTH_USER' => 'user', 'PHP_AUTH_PW' => 'user']);
        self::assertResponseIsSuccessful();

        $c = $this->collector($client);
        self::assertSame(['ROLE_USER'], $c->getRoute()['is_granted'] ?? null);
        [$route] = self::find($c, 'route', 'rust_whoami');
        foreach (['user', 'is_granted'] as $op) {
            [$state] = self::find($c, 'php.state', $op);
            self::assertSame($route['id'], $state['parent'], $op);
        }
    }

    public function testPanicIsMarkedWithItsMessage(): void
    {
        $client = self::createClient();
        $client->enableProfiler();
        $client->request('GET', '/rust/panic');
        self::assertResponseStatusCodeSame(500);

        $c = $this->collector($client);
        [$route] = self::find($c, 'route');
        self::assertSame('panic', $route['status']);
        self::assertStringContainsString('deliberate panic from the demo', (string) $route['error']);
        self::assertSame(1, $c->getSummary()['panics']);
        self::assertTrue($c->hasProblems());
    }

    public function testFailedPhpCallIsAnError(): void
    {
        $client = self::createClient();
        $client->enableProfiler();
        $client->request('GET', '/rust/greet/error');
        self::assertResponseStatusCodeSame(500);

        [$call] = self::find($this->collector($client), 'php.service', 'App\Service\Greeter::greet');
        self::assertSame('error', $call['status']);
        self::assertStringContainsString('Name must not be empty', (string) $call['error']);
    }

    public function testNothingIsRecordedWhenTheRequestIsNotProfiled(): void
    {
        $client = self::createClient();
        $client->request('GET', '/rust/greet/Ann');
        self::assertResponseIsSuccessful();

        self::assertEmpty($client->getProfile());
        // Same PHP thread: the extension's trace was never started.
        self::assertSame(['events' => [], 'dropped' => 0], \Oxidize\Kernel::traceDrain());
    }
}
