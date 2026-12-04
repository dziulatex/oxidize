<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\EventListener\AccessMapListener;
use Oxidize\Bundle\Security\AccessMapExporter;
use PHPUnit\Framework\TestCase;
use Symfony\Component\HttpFoundation\ChainRequestMatcher;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\RequestMatcher\IpsRequestMatcher;
use Symfony\Component\HttpFoundation\RequestMatcher\MethodRequestMatcher;
use Symfony\Component\HttpFoundation\RequestMatcher\PathRequestMatcher;
use Symfony\Component\HttpKernel\Event\RequestEvent;
use Symfony\Component\HttpKernel\HttpKernelInterface;
use Symfony\Component\Security\Http\AccessMap;
use Symfony\Component\Security\Http\AccessMapInterface;

/**
 * Security review HIGH 2: the access_control rules exported for the mode B
 * server, which authorizes every native request one of them may cover.
 */
final class AccessMapExporterTest extends TestCase
{
    public function testRulesAreExportedInOrderAndUnknownConditionsAreUncertain(): void
    {
        $map = new AccessMap();
        $map->add(new ChainRequestMatcher([new MethodRequestMatcher(['get', 'post']), new PathRequestMatcher('^/rust/reports')]), ['ROLE_ADMIN']);
        $map->add(new ChainRequestMatcher([new PathRequestMatcher('^/rust/login')]), ['PUBLIC_ACCESS']);
        $map->add(new ChainRequestMatcher([new PathRequestMatcher('^/rust/https'), ]), ['PUBLIC_ACCESS'], 'https');
        $map->add(new ChainRequestMatcher([new PathRequestMatcher('^/internal'), new IpsRequestMatcher('10.0.0.0/8')]), ['PUBLIC_ACCESS']);
        $map->add(new ChainRequestMatcher([]), ['IS_AUTHENTICATED_FULLY']);
        self::assertSame(['version' => 1, 'dotall' => true, 'rules' => [
            ['path' => '^/rust/reports', 'methods' => ['GET', 'POST', 'HEAD'], 'uncertain' => false, 'public' => false],
            ['path' => '^/rust/login', 'methods' => [], 'uncertain' => false, 'public' => true],
            ['path' => '^/rust/https', 'methods' => [], 'uncertain' => false, 'public' => false],
            ['path' => '^/internal', 'methods' => [], 'uncertain' => true, 'public' => true],
            ['path' => null, 'methods' => [], 'uncertain' => false, 'public' => false],
        ]], (new AccessMapExporter($map, true))->export());
    }

    // Security review 2 LOW 2: IS_AUTHENTICATED_ANONYMOUSLY was exported as
    // public, so Rust served the route while Symfony 6+/7.4 (no voter for it)
    // denies it. Only PUBLIC_ACCESS is public now.
    public function testOnlyPublicAccessIsPublic(): void
    {
        $map = new AccessMap();
        $map->add(new ChainRequestMatcher([new PathRequestMatcher('^/legacy')]), ['IS_AUTHENTICATED_ANONYMOUSLY']);
        $map->add(new ChainRequestMatcher([new PathRequestMatcher('^/mixed')]), ['PUBLIC_ACCESS', 'IS_AUTHENTICATED_ANONYMOUSLY']);
        $map->add(new ChainRequestMatcher([new PathRequestMatcher('^/open')]), ['PUBLIC_ACCESS']);
        self::assertSame([false, false, true], array_column((new AccessMapExporter($map, true))->export()['rules'], 'public'));
    }

    public function testWithoutSecurityThereIsNothingToEnforceAndACustomMapIsUncertain(): void
    {
        self::assertSame(['version' => 1, 'dotall' => true, 'rules' => []], (new AccessMapExporter(dotall: true))->export());
        $custom = new class implements AccessMapInterface {
            public function getPatterns(Request $request): array
            {
                return [null, null];
            }
        };
        self::assertSame([['path' => null, 'methods' => [], 'uncertain' => true, 'public' => false]], (new AccessMapExporter($custom))->export()['rules']);
    }

    // Security review 2 HIGH 2: PathRequestMatcher has the `s` flag on newer
    // Symfony 7.4 releases only (7.4.25: `{...}s`, 7.4.8: `{...}`); the Rust
    // server assumed it always, so GET /area/public/a%0Ab matched a PUBLIC
    // `^/area/public/.+$` rule there while Symfony 7.4.8 applied the next
    // (ROLE_ADMIN) rule. The dialect is now probed and exported.
    public function testTheRegexDialectIsProbedOnTheInstalledMatcher(): void
    {
        self::assertTrue(AccessMapExporter::probeDotall(), 'this Symfony matches with the s flag');
        self::assertFalse(AccessMapExporter::probeDotall(OldPathRequestMatcher::class));
        self::assertTrue((new AccessMapExporter())->export()['dotall']);
        self::assertFalse((new AccessMapExporter(dotall: false))->export()['dotall']);
    }

    public function testTheListenerAnswersOnlyTheSecretRequest(): void
    {
        $map = new AccessMap();
        $map->add(new ChainRequestMatcher([new PathRequestMatcher('^/a')]), ['ROLE_A']);
        $listener = new AccessMapListener(new AccessMapExporter($map), 's3cret');
        $kernel = $this->createMock(HttpKernelInterface::class);
        $event = static function (string $secret, string $method = 'GET', string $path = AccessMapListener::PATH) use ($kernel): RequestEvent {
            $request = Request::create($path, $method, server: ['HTTP_X_OXIDIZE_SECRET' => $secret, 'HTTP_X_OXIDIZE_PROTOCOL' => (string) \Oxidize\Bundle\Protocol::VERSION]);

            return new RequestEvent($kernel, $request, HttpKernelInterface::MAIN_REQUEST);
        };
        foreach ([$event('wrong'), $event('s3cret', 'POST'), $event('s3cret', 'GET', '/other')] as $e) {
            $listener->onRequest($e);
            self::assertNull($e->getResponse());
        }
        $listener->onRequest($e = $event('s3cret'));
        self::assertSame('^/a', json_decode((string) $e->getResponse()->getContent(), true)['rules'][0]['path']);
        $open = new AccessMapListener(new AccessMapExporter($map), '');
        $open->onRequest($e = $event(''));
        self::assertNull($e->getResponse(), 'no secret configured: never');
    }

    // Mode B E2E over php-fpm: the server's access-map request got Symfony's
    // 404 ("cannot read the access_control rules", every native request
    // authorized): InternalHeadersListener (same priority, registered first)
    // had removed the secret header before this listener looked for it.
    public function testTheListenerAnswersAfterTheInternalHeadersWereRemoved(): void
    {
        $request = Request::create(AccessMapListener::PATH, 'GET', server: ['HTTP_X_OXIDIZE_SECRET' => 's3cret', 'HTTP_X_OXIDIZE_PROTOCOL' => (string) \Oxidize\Bundle\Protocol::VERSION]);
        $event = new RequestEvent($this->createMock(HttpKernelInterface::class), $request, HttpKernelInterface::MAIN_REQUEST);
        (new \Oxidize\Bundle\EventListener\InternalHeadersListener('s3cret'))->onRequest($event);
        self::assertFalse($request->headers->has('x-oxidize-secret'));
        (new AccessMapListener(new AccessMapExporter(), 's3cret'))->onRequest($event);
        self::assertSame(200, $event->getResponse()?->getStatusCode());
        self::assertSame(['version' => 1, 'dotall' => true, 'rules' => []], json_decode((string) $event->getResponse()?->getContent(), true));
    }
}

/** PathRequestMatcher as in Symfony 7.4.8: no `s` flag. */
final class OldPathRequestMatcher extends PathRequestMatcher
{
    public function __construct(private readonly string $pattern)
    {
        parent::__construct($pattern);
    }

    public function matches(Request $request): bool
    {
        return (bool) preg_match('{'.$this->pattern.'}', rawurldecode($request->getPathInfo()));
    }
}
