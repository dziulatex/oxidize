<?php

declare(strict_types=1);

namespace App\Tests;

use Symfony\Bundle\FrameworkBundle\Test\WebTestCase;

/**
 * End-to-end: requests go through Symfony routing, the firewall and the
 * Rust extension. Requires the extension (`php -d extension=...`).
 */
final class RustRoutesTest extends WebTestCase
{
    protected function setUp(): void
    {
        if (!class_exists(\Oxidize\Kernel::class, false)) {
            self::markTestSkipped('Oxidize demo extension is not loaded.');
        }
    }

    public function testRustRouteReturnsJson(): void
    {
        $client = self::createClient();
        $client->request('GET', '/rust/hello/Ann');
        self::assertResponseIsSuccessful();
        self::assertResponseHeaderSame('content-type', 'application/json');
        self::assertSame(['from' => 'rust', 'hello' => 'Ann'], json_decode((string) $client->getResponse()->getContent(), true));
    }

    public function testRouteIsVisibleToTheSymfonyRouter(): void
    {
        $client = self::createClient();
        $router = self::getContainer()->get('router');
        self::assertSame('/rust/hello/Bob', $router->generate('rust_hello', ['name' => 'Bob']));
    }

    public function testWrongMethodIs405(): void
    {
        $client = self::createClient();
        $client->request('POST', '/rust/hello/Ann');
        self::assertResponseStatusCodeSame(405);
    }

    public function testIsGrantedWithoutUserIs401(): void
    {
        $client = self::createClient();
        $client->request('GET', '/rust/admin');
        self::assertResponseStatusCodeSame(401);
    }

    public function testIsGrantedWithWrongRoleIs403(): void
    {
        $client = self::createClient();
        $client->request('GET', '/rust/admin', server: ['PHP_AUTH_USER' => 'user', 'PHP_AUTH_PW' => 'user']);
        self::assertResponseStatusCodeSame(403);
    }

    public function testIsGrantedPassesUserToRust(): void
    {
        $client = self::createClient();
        $client->request('GET', '/rust/admin', server: ['PHP_AUTH_USER' => 'admin', 'PHP_AUTH_PW' => 'admin']);
        self::assertResponseIsSuccessful();
        self::assertSame('Welcome, admin', $client->getResponse()->getContent());
    }

    public function testRustCallsPhpService(): void
    {
        $client = self::createClient();
        $client->request('GET', '/rust/greet/Ann');
        self::assertResponseIsSuccessful();
        self::assertSame(['text' => 'Hello, Ann! (greeted by PHP)'], json_decode((string) $client->getResponse()->getContent(), true));
    }

    public function testPhpServiceExceptionBecomesGeneric500(): void
    {
        $client = self::createClient();
        $client->request('GET', '/rust/greet/error');
        self::assertResponseStatusCodeSame(500);
        // The PHP exception message goes to the log; it reaches the client only
        // with OXIDIZE_DEBUG_ERRORS=1.
        self::assertSame('{"error":"Internal Server Error"}', (string) $client->getResponse()->getContent());
    }

    public function testPanicBecomes500AndTheProcessSurvives(): void
    {
        $client = self::createClient();
        $client->catchExceptions(false);
        try {
            $client->request('GET', '/rust/panic');
            self::fail('Expected RustHandlerException');
        } catch (\Oxidize\RustHandlerException $e) {
            self::assertStringContainsString('deliberate panic from the demo', $e->getMessage());
        }
        $client->catchExceptions(true);
        $client->request('GET', '/rust/hello/after');
        self::assertResponseIsSuccessful();
    }

    public function testRustAndPhpStatsAgree(): void
    {
        $client = self::createClient();
        foreach ([0, 1, 7, 10000] as $n) {
            $client->request('GET', "/rust/stats/$n");
            $rust = json_decode((string) $client->getResponse()->getContent(), true);
            $client->request('GET', "/php/stats/$n");
            $php = json_decode((string) $client->getResponse()->getContent(), true);
            self::assertEquals($php, $rust, "n=$n");
        }
    }

    public function testRustResponseListenerAddsHeaderToPhpRoutesToo(): void
    {
        $client = self::createClient();
        $client->request('GET', '/php/hello/Ann');
        self::assertResponseIsSuccessful();
        self::assertResponseHeaderSame('x-powered-by', 'oxidize');
        self::assertSame(['from' => 'php', 'hello' => 'Ann'], json_decode((string) $client->getResponse()->getContent(), true));
    }

    public function testRustRequestListenerShortCircuits(): void
    {
        $client = self::createClient();
        $client->request('GET', '/php/hello/Ann', server: ['HTTP_X_DEMO_MAINTENANCE' => '1']);
        self::assertResponseStatusCodeSame(503);
        self::assertResponseHeaderSame('retry-after', '120');
        self::assertSame('Down for maintenance (answered by Rust)', $client->getResponse()->getContent());
    }

    public function testPhpControllerAutowiringTheInterfaceRunsRust(): void
    {
        $client = self::createClient();
        $client->request('GET', '/php/quote/DE');
        self::assertResponseIsSuccessful();
        self::assertEquals( // JSON turns 35.0 into 35
            ['class' => \App\Pricing\Quote::class, 'quote' => ['net' => 35.0, 'vat' => 6.65, 'gross' => 41.65, 'engine' => 'rust']],
            json_decode((string) $client->getResponse()->getContent(), true),
        );
    }

    public function testRustAndPhpCalculatorsAgree(): void
    {
        self::bootKernel();
        $rust = self::getContainer()->get(\App\Pricing\PriceCalculatorInterface::class);
        $php = new \App\Pricing\PhpPriceCalculator();
        foreach (['PL', 'DE', 'US'] as $country) {
            $lines = [['price' => 19.99, 'qty' => 3], ['price' => 0.01, 'qty' => 7]];
            $r = $rust->quote($lines, $country);
            $p = $php->quote($lines, $country);
            self::assertSame([$p->net, $p->vat, $p->gross], [$r->net, $r->vat, $r->gross], $country);
        }
    }

    public function testRustResultsArriveAsPhpArraysAndGoBackUnchanged(): void
    {
        self::assertSame(
            [['price' => 1.5, 'qty' => 1], ['price' => 2.5, 'qty' => 2], ['price' => 3.5, 'qty' => 3]],
            \Oxidize\Kernel::callFunction('sample_lines', [3], null),
        );
        self::assertSame([], \Oxidize\Kernel::callFunction('sample_lines', [0], null));
        // 1000 rows PHP <- Rust, then PHP -> Rust: the Rust calculator sees the same lines.
        $lines = \Oxidize\Kernel::callFunction('sample_lines', [1000], null);
        self::assertCount(1000, $lines);
        self::assertSame(['price' => 1000.5, 'qty' => 6], $lines[999]);
        self::bootKernel();
        $rust = self::getContainer()->get(\App\Pricing\PriceCalculatorInterface::class)->quote($lines, 'PL');
        $net = array_sum(array_map(fn (array $l) => $l['price'] * $l['qty'], $lines));
        self::assertSame(round($net, 2), $rust->net);
    }

    public function testRustWritesSessionAndPhpReadsIt(): void
    {
        $client = self::createClient();
        $client->request('POST', '/rust/cart/add/apple');
        $client->request('POST', '/rust/cart/add/pear');
        self::assertSame(['apple', 'pear'], json_decode((string) $client->getResponse()->getContent(), true));
        $client->request('GET', '/php/cart');
        self::assertSame(['cart' => ['apple', 'pear']], json_decode((string) $client->getResponse()->getContent(), true));
    }

    public function testRustSeesUserAndChecksRoles(): void
    {
        $client = self::createClient();
        $client->request('GET', '/rust/whoami', server: ['PHP_AUTH_USER' => 'admin', 'PHP_AUTH_PW' => 'admin']);
        self::assertSame(['user' => 'admin', 'request_user' => 'admin', 'is_admin' => true], json_decode((string) $client->getResponse()->getContent(), true));
        $client->request('GET', '/rust/whoami', server: ['PHP_AUTH_USER' => 'user', 'PHP_AUTH_PW' => 'user']);
        self::assertSame(['user' => 'user', 'request_user' => 'user', 'is_admin' => false], json_decode((string) $client->getResponse()->getContent(), true));
    }

    public function testParallelStatsMatchPhp(): void
    {
        $client = self::createClient();
        foreach ([0, 1, 7, 1000, 99991] as $n) {
            $client->request('GET', "/rust/stats-parallel/$n");
            $rust = json_decode((string) $client->getResponse()->getContent(), true);
            $client->request('GET', "/php/stats/$n");
            self::assertEquals(json_decode((string) $client->getResponse()->getContent(), true), $rust, "n=$n");
        }
    }

    public function testPhpAndTwigCallRustFunctions(): void
    {
        $client = self::createClient();
        $client->request('GET', '/php/slug/Hello%20Rust%20World');
        self::assertSame(['slug' => 'hello-rust-world'], json_decode((string) $client->getResponse()->getContent(), true));
        $client->request('GET', '/php/article');
        self::assertStringContainsString('<article data-slug="rust-inside-symfony">Rust Inside Symfony! costs 19.99 EUR</article>', (string) $client->getResponse()->getContent());
    }

    public function testBinaryBodiesRoundTripUnchanged(): void
    {
        $client = self::createClient();
        $payload = "\x89PNG\r\n\x1a\n\x00\xff\xfe".random_bytes(4096)."\xc3\x28";
        $client->request('POST', '/rust/echo', server: ['CONTENT_TYPE' => 'application/octet-stream'], content: $payload);
        self::assertResponseIsSuccessful();
        self::assertSame((string) \strlen($payload), $client->getResponse()->headers->get('x-length'));
        self::assertSame(bin2hex($payload), bin2hex((string) $client->getResponse()->getContent()), 'bytes survive both directions and the Rust response listener');
    }

    public function testReplacedRouteIsServedByRustOnTheNormalPathToo(): void
    {
        $client = self::createClient();
        $client->request('GET', '/legacy/greet/Ann');
        self::assertResponseIsSuccessful();
        self::assertSame(['text' => 'Hello, Ann! (greeted by PHP)'], json_decode((string) $client->getResponse()->getContent(), true), 'Rust handler shape, no "engine": "php"');
    }
}
