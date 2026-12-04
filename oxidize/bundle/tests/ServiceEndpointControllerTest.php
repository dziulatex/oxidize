<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Controller\ServiceEndpointController;
use Oxidize\Bundle\Routing\RustRouteLoader;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ServiceLocator;
use Symfony\Component\HttpFoundation\Request;

final class ServiceEndpointControllerTest extends TestCase
{
    private function controller(string $secret = 's3cret'): ServiceEndpointController
    {
        $svc = new class { public function twice(int $x): int { return 2 * $x; } };

        return new ServiceEndpointController(new ServiceBridge(new ServiceLocator(['math' => static fn () => $svc])), $secret);
    }

    /** @return array{int, array<string, mixed>} */
    private function post(ServiceEndpointController $c, mixed $payload, ?string $secret = 's3cret'): array
    {
        $r = Request::create('/_oxidize/services', 'POST', content: \is_string($payload) ? $payload : json_encode($payload));
        if (null !== $secret) {
            $r->headers->set('x-oxidize-secret', $secret);
            $r->headers->set('x-oxidize-protocol', (string) \Oxidize\Bundle\Protocol::VERSION);
        }
        $res = $c($r);

        return [$res->getStatusCode(), json_decode((string) $res->getContent(), true)];
    }

    public function testCallAndHas(): void
    {
        self::assertSame([200, ['ok' => true, 'value' => 42]], $this->post($this->controller(), ['op' => 'call', 'id' => 'math', 'method' => 'twice', 'args' => [21]]));
        self::assertSame([200, ['ok' => true, 'value' => true]], $this->post($this->controller(), ['op' => 'has', 'id' => 'math']));
        self::assertSame([200, ['ok' => true, 'value' => false]], $this->post($this->controller(), ['op' => 'has', 'id' => 'nope']));
    }

    public function testWrongOrMissingSecretIsForbidden(): void
    {
        self::assertSame(403, $this->post($this->controller(), ['op' => 'has', 'id' => 'math'], 'wrong')[0]);
        self::assertSame(403, $this->post($this->controller(), ['op' => 'has', 'id' => 'math'], null)[0]);
    }

    public function testEmptyConfiguredSecretNeverAuthorizes(): void
    {
        self::assertSame(403, $this->post($this->controller(''), ['op' => 'has', 'id' => 'math'], '')[0]);
    }

    public function testMalformedPayloads(): void
    {
        self::assertSame(400, $this->post($this->controller(), '{nope')[0]);
        self::assertSame(400, $this->post($this->controller(), ['op' => 'has'])[0]);
        self::assertSame(400, $this->post($this->controller(), ['op' => 'drop', 'id' => 'math'])[0]);
    }

    public function testRouteIsOnlyRegisteredWhenEnabled(): void
    {
        self::assertNull((new RustRouteLoader(new FakeKernel()))->load('.', 'oxidize')->get('oxidize_service_endpoint'));
        $route = (new RustRouteLoader(new FakeKernel(), null, true))->load('.', 'oxidize')->get('oxidize_service_endpoint');
        self::assertSame(['/_oxidize/services', ['POST']], [$route?->getPath(), $route?->getMethods()]);
    }
}
