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

    /** @param list<string>|null $rustGrants what the Rust server sends (default: the route's own) */
    private function authorizeEvent(?string $secret, array $isGranted, bool $rustRoute = true, ?string $expected = 'rust_admin', ?array $rustGrants = null): RequestEvent
    {
        $r = Request::create('/rust/admin');
        if (null !== $secret) {
            $r->headers->set('x-oxidize-authorize', $secret);
            $r->headers->set('x-oxidize-protocol', (string) \Oxidize\Bundle\Protocol::VERSION);
        }
        if ($rustRoute) {
            $r->attributes->set('_oxidize_handler', 'rust_admin');
            $r->attributes->set('_oxidize_is_granted', $isGranted);
            $r->attributes->set('_route', 'rust_admin');
        }
        if (null !== $expected) {
            $r->headers->set(AuthorizeListener::ROUTE_HEADER, $expected);
            $r->headers->set(AuthorizeListener::IS_GRANTED_HEADER, json_encode($rustGrants ?? $isGranted));
            $r->attributes->set('_oxidize_expected_route', $expected);
            $r->attributes->set('_oxidize_expected_is_granted', $rustGrants ?? $isGranted);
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

    // Security review 2 HIGH 1: the replay of `POST /rust/admin` with
    // `X-HTTP-Method-Override: PATCH` was authorized as the PATCH Symfony saw,
    // although Rust evaluated access_control for the POST it runs.
    public function testAReplayWithAnOverriddenMethodIsRefused(): void
    {
        foreach ([['x-http-method-override', 'PATCH'], ['x-http-method-override', 'PA TCH']] as [$name, $value]) {
            $event = $this->authorizeEvent('s', ['ROLE_USER']);
            $request = $event->getRequest();
            $request->server->set('REQUEST_METHOD', 'POST');
            $request->headers->set($name, $value);
            (new AuthorizeListener($this->bridge($request), 's'))->onRequest($event);
            self::assertSame(400, $event->getResponse()?->getStatusCode(), $value);
            self::assertNull($event->getResponse()?->headers->get(AuthorizeListener::GRANTED_HEADER));
        }
        // The real method alone is authorized as before.
        $event = $this->authorizeEvent('s', ['ROLE_USER']);
        $event->getRequest()->server->set('REQUEST_METHOD', 'POST');
        (new AuthorizeListener($this->bridge($event->getRequest()), 's'))->onRequest($event);
        self::assertSame(200, $event->getResponse()?->getStatusCode());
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

    // Security review HIGH 4: `/items/admin` matched `item_show` (open) in
    // Symfony while Rust ran `items_admin` (ROLE_ADMIN): granted before.
    public function testARouteSymfonyMatchedInsteadOfRustsIsRefused(): void
    {
        foreach ([true, false] as $inProcess) {
            $event = $this->authorizeEvent($inProcess ? null : 's', [], expected: 'rust_items_admin', rustGrants: ['ROLE_ADMIN']);
            if ($inProcess) {
                $event->getRequest()->attributes->set('_oxidize_authorize', true);
            }
            try {
                (new AuthorizeListener($this->bridge($event->getRequest()), 's'))->onRequest($event);
                self::fail('authorized by another route: '.$event->getResponse()?->getContent());
            } catch (AccessDeniedException $e) {
                self::assertStringContainsString('rust_items_admin', $e->getMessage());
            }
        }
    }

    public function testRustsIsGrantedListIsCheckedToo(): void
    {
        $event = $this->authorizeEvent('s', [], rustGrants: ['ROLE_ADMIN']);
        $this->expectException(AccessDeniedException::class);
        (new AuthorizeListener($this->bridge($event->getRequest()), 's'))->onRequest($event);
    }

    public function testAReplayWithoutTheExpectedRouteIsNotAuthorized(): void
    {
        foreach ([null, ''] as $expected) {
            $event = $this->authorizeEvent('s', [], expected: $expected);
            (new AuthorizeListener($this->bridge($event->getRequest()), 's'))->onRequest($event);
            self::assertSame(400, $event->getResponse()?->getStatusCode());
        }
        $event = $this->authorizeEvent('s', []);
        $event->getRequest()->headers->set(AuthorizeListener::IS_GRANTED_HEADER, 'not json');
        (new AuthorizeListener($this->bridge($event->getRequest()), 's'))->onRequest($event);
        self::assertSame(400, $event->getResponse()?->getStatusCode());
    }

    // Security review LOW 12: a grant is authenticated (any 200 {"granted":
    // true} counted before): HMAC marker for the Rust server, an attribute
    // in-process.
    public function testAGrantCarriesItsMarker(): void
    {
        $event = $this->authorizeEvent('s', ['ROLE_USER']);
        $event->getRequest()->headers->set(AuthorizeListener::NONCE_HEADER, 'abc123');
        (new AuthorizeListener($this->bridge($event->getRequest()), 's'))->onRequest($event);
        $marker = $event->getResponse()?->headers->get(AuthorizeListener::GRANTED_HEADER);
        self::assertSame(hash_hmac('sha256', "oxidize-granted\nabc123\nrust_admin", 's'), $marker);
        self::assertNull($event->getRequest()->attributes->get('_oxidize_granted'));

        $event = $this->authorizeEvent(null, ['ROLE_USER']);
        $event->getRequest()->attributes->set('_oxidize_authorize', true);
        (new AuthorizeListener($this->bridge($event->getRequest()), ''))->onRequest($event);
        self::assertTrue($event->getRequest()->attributes->get('_oxidize_granted'));
        self::assertNull($event->getResponse()?->headers->get(AuthorizeListener::GRANTED_HEADER), 'no secret in-process');
    }

    public function testAttributeMustBeExactlyTrue(): void
    {
        $event = $this->authorizeEvent(null, ['ROLE_USER']);
        $event->getRequest()->attributes->set('_oxidize_authorize', '1'); // e.g. from a query string, never trusted
        (new AuthorizeListener($this->bridge($event->getRequest()), ''))->onRequest($event);
        self::assertFalse($event->hasResponse());
    }
}
