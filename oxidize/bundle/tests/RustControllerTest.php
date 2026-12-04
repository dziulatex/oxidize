<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\RequestPacker;
use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Controller\RustController;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ServiceLocator;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\Security\Core\Authentication\Token\Storage\TokenStorage;
use Symfony\Component\Security\Core\Authentication\Token\UsernamePasswordToken;
use Symfony\Component\Security\Core\Authorization\AuthorizationCheckerInterface;
use Symfony\Component\Security\Core\Exception\AccessDeniedException;
use Symfony\Component\Security\Core\User\InMemoryUser;

final class RustControllerTest extends TestCase
{
    private function request(array $routeParams = [], array $granted = []): Request
    {
        $r = Request::create('/items/7?q=1&arr[]=x', 'POST', content: '{"a":1}', server: ['HTTP_X_TEST' => 'yes']);
        $r->attributes->set('_oxidize_handler', 'item');
        $r->attributes->set('_oxidize_is_granted', $granted);
        $r->attributes->set('_route_params', $routeParams + ['_locale' => 'pl']);

        return $r;
    }

    private function checker(bool $allow): AuthorizationCheckerInterface
    {
        return new class($allow) implements AuthorizationCheckerInterface {
            public function __construct(private bool $allow)
            {
            }

            public function isGranted(mixed $attribute, mixed $subject = null, ?\Symfony\Component\Security\Core\Authorization\AccessDecision $accessDecision = null): bool
            {
                return $this->allow;
            }
        };
    }

    // Symfony Demo case study: {_locale} reached a Rust handler in mode B (the
    // server passes every path placeholder) but not in mode A.
    public function testUnderscorePlaceholdersOfTheRustRouteArePassedLikeInModeB(): void
    {
        $r = $this->request(['id' => 7, '_format' => 'html', '_oxidize_fast' => false]);
        $r->attributes->set('_oxidize_path', '/{_locale<en|pl>}/items/{id}');
        self::assertSame(['id' => '7', '_locale' => 'pl'], (new RequestPacker())->request($r)['params']);
        $r->attributes->set('_oxidize_path', '/items/{id}');
        self::assertSame(['id' => '7'], (new RequestPacker())->request($r)['params'], 'a default, not a placeholder');
    }

    public function testPacksRequestAndBuildsResponse(): void
    {
        $kernel = new FakeKernel();
        $bridge = new ServiceBridge(new ServiceLocator([]));
        $res = (new RustController($kernel, $bridge, new RequestPacker()))($this->request(['id' => 7]));

        self::assertSame(201, $res->getStatusCode());
        self::assertSame('ok:item', $res->getContent());
        self::assertSame('1', $res->headers->get('x-rust'));
        [$route, $packed, $services] = $kernel->calls[0];
        self::assertSame('item', $route);
        self::assertSame($bridge, $services);
        self::assertSame('POST', $packed['method']);
        self::assertSame('/items/7', $packed['path']);
        self::assertSame(['q' => '1'], $packed['query'], 'non-scalar query values are dropped');
        self::assertSame('yes', $packed['headers']['x-test']);
        self::assertSame('{"a":1}', $packed['body']);
        self::assertSame(['id' => '7'], $packed['params'], 'internal _params are not passed');
        self::assertNull($packed['user']);
    }

    public function testPassesAuthenticatedUser(): void
    {
        $tokens = new TokenStorage();
        $tokens->setToken(new UsernamePasswordToken(new InMemoryUser('ann', null, ['ROLE_A']), 'main', ['ROLE_A']));
        $kernel = new FakeKernel();
        (new RustController($kernel, new ServiceBridge(new ServiceLocator([])), new RequestPacker($tokens)))($this->request());
        self::assertSame(['identifier' => 'ann', 'roles' => ['ROLE_A']], $kernel->calls[0][1]['user']);
    }

    public function testDeniesWhenNotGranted(): void
    {
        $kernel = new FakeKernel();
        $c = new RustController($kernel, new ServiceBridge(new ServiceLocator([])), new RequestPacker(), $this->checker(false));
        try {
            $c($this->request([], ['ROLE_ADMIN']));
            self::fail('Expected AccessDeniedException');
        } catch (AccessDeniedException $e) {
            self::assertSame(['ROLE_ADMIN'], $e->getAttributes());
        }
        self::assertSame([], $kernel->calls, 'Rust is not called when access is denied');
    }

    public function testAllowsWhenGranted(): void
    {
        $kernel = new FakeKernel();
        $c = new RustController($kernel, new ServiceBridge(new ServiceLocator([])), new RequestPacker(), $this->checker(true));
        self::assertSame(201, $c($this->request([], ['ROLE_ADMIN']))->getStatusCode());
    }

    public function testIsGrantedWithoutSecurityIsAConfigurationError(): void
    {
        $this->expectException(\LogicException::class);
        $this->expectExceptionMessage('symfony/security-bundle');
        (new RustController(new FakeKernel(), new ServiceBridge(new ServiceLocator([])), new RequestPacker()))($this->request([], ['ROLE_X']));
    }
}
