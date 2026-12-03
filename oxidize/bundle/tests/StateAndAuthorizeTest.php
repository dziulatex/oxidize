<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\EventListener\AuthorizeListener;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ServiceLocator;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\RequestStack;
use Symfony\Component\HttpFoundation\Session\Session;
use Symfony\Component\HttpFoundation\Session\Storage\MockArraySessionStorage;
use Symfony\Component\HttpKernel\Event\RequestEvent;
use Symfony\Component\HttpKernel\HttpKernelInterface;
use Symfony\Component\Security\Core\Authentication\Token\Storage\TokenStorage;
use Symfony\Component\Security\Core\Authentication\Token\UsernamePasswordToken;
use Symfony\Component\Security\Core\Authorization\AuthorizationCheckerInterface;
use Symfony\Component\Security\Core\Exception\AccessDeniedException;
use Symfony\Component\Security\Core\User\InMemoryUser;

final class StateAndAuthorizeTest extends TestCase
{
    private function bridge(Request $request, array $granted = ['ROLE_USER']): ServiceBridge
    {
        $stack = new RequestStack();
        $stack->push($request);
        $tokens = new TokenStorage();
        $tokens->setToken(new UsernamePasswordToken(new InMemoryUser('ann', null, ['ROLE_USER']), 'main', ['ROLE_USER']));
        $checker = new class($granted) implements AuthorizationCheckerInterface {
            public function __construct(private array $granted)
            {
            }

            public function isGranted(mixed $attribute, mixed $subject = null, ?\Symfony\Component\Security\Core\Authorization\AccessDecision $accessDecision = null): bool
            {
                return \in_array($attribute, $this->granted, true);
            }
        };

        return new ServiceBridge(new ServiceLocator([]), null, $stack, $tokens, $checker);
    }

    private function requestWithSession(): Request
    {
        $r = Request::create('/x');
        $r->setSession(new Session(new MockArraySessionStorage()));

        return $r;
    }

    public function testSessionRoundTrip(): void
    {
        $b = $this->bridge($r = $this->requestWithSession());
        self::assertSame(['ok' => true, 'value' => null], $b->state('session.set', ['cart', ['a' => 1]]));
        self::assertSame(['ok' => true, 'value' => ['a' => 1]], $b->state('session.get', ['cart']));
        self::assertSame(['a' => 1], $r->getSession()->get('cart'), 'Rust writes are visible to PHP');
        self::assertSame(['ok' => true, 'value' => 'dflt'], $b->state('session.get', ['missing', 'dflt']));
        $b->state('session.remove', ['cart']);
        self::assertSame(['ok' => true, 'value' => []], $b->state('session.all', []));
    }

    public function testFlashAndAttributesAndUserAndIsGranted(): void
    {
        $b = $this->bridge($r = $this->requestWithSession());
        $b->state('flash.add', ['success', 'Saved by Rust']);
        self::assertSame(['Saved by Rust'], $r->getSession()->getFlashBag()->get('success'));
        $r->attributes->set('_route', 'cart');
        self::assertSame('cart', $b->state('attributes.get', ['_route'])['value']);
        $b->state('attributes.set', ['from_rust', 1]);
        self::assertSame(1, $r->attributes->get('from_rust'));
        self::assertSame(['identifier' => 'ann', 'roles' => ['ROLE_USER']], $b->state('user', [])['value']);
        self::assertTrue($b->state('is_granted', ['ROLE_USER'])['value']);
        self::assertFalse($b->state('is_granted', ['ROLE_ADMIN'])['value']);
    }

    public function testErrorsAreEnvelopes(): void
    {
        $b = $this->bridge(Request::create('/no-session'));
        self::assertSame(['ok' => false, 'error' => 'LogicException: There is no session for the current request.'], $b->state('session.get', ['x']));
        self::assertStringContainsString('Unknown state operation', $b->state('nope', [])['error']);
    }

    private function authorizeEvent(?string $secret, array $isGranted, bool $rustRoute = true): RequestEvent
    {
        $r = Request::create('/rust/admin');
        if (null !== $secret) {
            $r->headers->set('x-oxidize-authorize', $secret);
        }
        if ($rustRoute) {
            $r->attributes->set('_oxidize_handler', 'rust_admin');
            $r->attributes->set('_oxidize_is_granted', $isGranted);
        }

        return new RequestEvent($this->createStub(HttpKernelInterface::class), $r, HttpKernelInterface::MAIN_REQUEST);
    }

    public function testAuthorizeAnswersWithUserWhenGranted(): void
    {
        $event = $this->authorizeEvent('s', ['ROLE_USER']);
        (new AuthorizeListener($this->bridge($event->getRequest()), 's'))->onRequest($event);
        self::assertSame(['granted' => true, 'user' => ['identifier' => 'ann', 'roles' => ['ROLE_USER']]], json_decode((string) $event->getResponse()?->getContent(), true));
    }

    public function testAuthorizeThrowsAccessDeniedSoSymfonyAnswers(): void
    {
        $event = $this->authorizeEvent('s', ['ROLE_ADMIN']);
        $this->expectException(AccessDeniedException::class);
        (new AuthorizeListener($this->bridge($event->getRequest()), 's'))->onRequest($event);
    }

    public function testWrongMissingOrDisabledSecretIsIgnored(): void
    {
        foreach ([['wrong', 's'], [null, 's'], ['', '']] as [$given, $configured]) {
            $event = $this->authorizeEvent($given, ['ROLE_ADMIN']);
            (new AuthorizeListener($this->bridge($event->getRequest()), $configured))->onRequest($event);
            self::assertFalse($event->hasResponse(), 'the request continues normally');
        }
    }

    public function testNonRustRouteIsRejected(): void
    {
        $event = $this->authorizeEvent('s', [], false);
        (new AuthorizeListener($this->bridge($event->getRequest()), 's'))->onRequest($event);
        self::assertSame(404, $event->getResponse()?->getStatusCode());
    }

    public function testInProcessAttributeAuthorizesWithoutSecret(): void
    {
        $event = $this->authorizeEvent(null, ['ROLE_USER']);
        $event->getRequest()->attributes->set('_oxidize_authorize', true);
        (new AuthorizeListener($this->bridge($event->getRequest()), ''))->onRequest($event);
        self::assertSame(['granted' => true, 'user' => ['identifier' => 'ann', 'roles' => ['ROLE_USER']]], json_decode((string) $event->getResponse()?->getContent(), true));
    }

    public function testAttributeMustBeExactlyTrue(): void
    {
        $event = $this->authorizeEvent(null, ['ROLE_USER']);
        $event->getRequest()->attributes->set('_oxidize_authorize', '1'); // e.g. from a query string, never trusted
        (new AuthorizeListener($this->bridge($event->getRequest()), ''))->onRequest($event);
        self::assertFalse($event->hasResponse());
    }
}
