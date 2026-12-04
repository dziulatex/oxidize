<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Scope\ScopeInputStream;
use Oxidize\Bundle\Scope\ScopeSessionStorage;
use Oxidize\Bundle\Scope\ScopeSessionStorageFactory;
use PHPUnit\Framework\Attributes\RunInSeparateProcess;
use PHPUnit\Framework\TestCase;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Session\Session;
use Symfony\Component\HttpFoundation\Session\Storage\Handler\NativeFileSessionHandler;
use Symfony\Component\HttpFoundation\Session\Storage\MockArraySessionStorage;
use Symfony\Component\HttpFoundation\Session\Storage\NativeSessionStorage;
use Symfony\Component\HttpFoundation\Session\Storage\SessionStorageFactoryInterface;
use Symfony\Component\HttpFoundation\Session\Storage\SessionStorageInterface;

/**
 * php-fpm request scopes: session id regeneration after the scope sent its
 * headers (ScopeSessionStorage) and `php://input` (ScopeInputStream).
 */
final class ScopeSessionAndInputTest extends TestCase
{
    protected function tearDown(): void
    {
        ScopeInputStream::uninstall();
    }

    public function testPhpInputReadsTheBodyAndOtherPhpStreamsPassThrough(): void
    {
        ScopeInputStream::install('{"a":1}');
        self::assertSame('{"a":1}', file_get_contents('php://input'));
        self::assertSame('{"a":1}', file_get_contents('php://input'), 'readable again, like PHP\'s own');
        $in = fopen('php://input', 'rb');
        self::assertSame('{"a"', fread($in, 4));
        self::assertTrue(rewind($in));
        self::assertSame(['{"a":1}', true], [stream_get_contents($in), feof($in)]);
        fclose($in);
        $memory = fopen('php://memory', 'w+b');
        fwrite($memory, 'abc');
        rewind($memory);
        self::assertSame('abc', stream_get_contents($memory), 'php://memory is PHP\'s own');
        $temp = fopen('php://temp/maxmemory:16', 'w+b');
        fwrite($temp, str_repeat('x', 100));
        self::assertTrue(ftruncate($temp, 10));
        self::assertSame(10, fstat($temp)['size']);
        self::assertSame('ABC', file_get_contents('php://filter/read=string.toupper/resource=data:,abc'));
        self::assertFalse(@fopen('php://nope', 'r'), 'an unknown php:// stream fails as natively');
        ScopeInputStream::install('second');
        self::assertSame('second', file_get_contents('php://input'), 'installing again replaces the body');
        ScopeInputStream::uninstall();
        self::assertFalse(ScopeInputStream::installed());
        self::assertSame('', file_get_contents('php://input'), 'PHP\'s own php:// again (no body in the CLI)');
        ScopeInputStream::uninstall(); // a no-op, no notice
    }

    public function testTheFactoryWrapsNativeStoragesOfFpmScopesOnly(): void
    {
        $inner = new class implements SessionStorageFactoryInterface {
            public ?SessionStorageInterface $next = null;

            public function createStorage(?Request $request): SessionStorageInterface
            {
                return $this->next ?? new NativeSessionStorage([], new NativeFileSessionHandler(sys_get_temp_dir()));
            }
        };
        $factory = new ScopeSessionStorageFactory($inner);
        $scope = Request::create('/rust/x');
        $scope->attributes->set('_oxidize_scope_fpm', true);
        self::assertInstanceOf(ScopeSessionStorage::class, $factory->createStorage($scope));
        $embedded = Request::create('/rust/x');
        $embedded->attributes->set('_oxidize_scope', true);
        self::assertInstanceOf(NativeSessionStorage::class, $factory->createStorage($embedded), 'embedded scopes buffer their output');
        self::assertInstanceOf(NativeSessionStorage::class, $factory->createStorage(Request::create('/')));
        self::assertInstanceOf(NativeSessionStorage::class, $factory->createStorage(null));
        $inner->next = $mock = new MockArraySessionStorage();
        self::assertSame($mock, $factory->createStorage($scope), 'test storages are left alone');
    }

    /** A login in a scope: data kept, new id, old session destroyed, after the headers went out. */
    #[RunInSeparateProcess]
    public function testMigrateWorksAfterTheHeadersWereSent(): void
    {
        $dir = sys_get_temp_dir().'/oxidize-scope-session-'.bin2hex(random_bytes(4));
        mkdir($dir);
        $options = ['use_cookies' => 0, 'cache_limiter' => '', 'use_strict_mode' => 1];
        // The storages apply their ini options while they still can, as the
        // scope's prepareSession() does before its first frame.
        $plain = new Session(new NativeSessionStorage($options, new NativeFileSessionHandler($dir)));
        $storage = new ScopeSessionStorage(new NativeSessionStorage($options, new NativeFileSessionHandler($dir)));
        $reader = new Session(new NativeSessionStorage($options, new NativeFileSessionHandler($dir)));
        $levels = ob_get_level();
        while (ob_get_level() > 0) {
            ob_end_flush();
        }
        echo ' ';
        flush();
        self::assertTrue(headers_sent(), 'precondition: the scope streams its frames, the headers are out');
        try {
            // Without the scope storage Symfony refuses (and so would session_regenerate_id()).
            $plain->set('user', 'ann');
            $before = $plain->getId();
            self::assertFalse($plain->migrate(true), 'NativeSessionStorage: headers already sent');
            self::assertSame($before, $plain->getId());
            $plain->save();

            $session = new Session($storage);
            $session->setId($before);
            $session->start();
            self::assertSame('ann', $session->get('user'), 'the same session');
            $session->getFlashBag()->add('notice', 'welcome');
            $created = $session->getMetadataBag()->getCreated();
            self::assertTrue($session->migrate(true));
            $after = $session->getId();
            self::assertNotSame($before, $after);
            self::assertSame(['ann', ['welcome']], [$session->get('user'), $session->getFlashBag()->peek('notice')], 'data moved to the new id');
            $session->set('role', 'admin');
            self::assertSame('admin', $_SESSION['_sf2_attributes']['role'] ?? null, 'the bags write to the new $_SESSION');
            self::assertGreaterThanOrEqual($created, $session->getMetadataBag()->getCreated());
            $session->save();
            self::assertFileDoesNotExist($dir.'/sess_'.$before, 'migrate(true) destroyed the old session');
            self::assertFileExists($dir.'/sess_'.$after);

            // migrate(false) keeps the old session; a lifetime cannot be applied any more.
            $session->start();
            self::assertTrue($session->migrate(false, 600));
            $third = $session->getId();
            self::assertNotSame($after, $third);
            self::assertSame('0', \ini_get('session.cookie_lifetime'), 'PHP refuses ini changes after the headers');
            $session->save();
            self::assertFileExists($dir.'/sess_'.$after, 'migrate(false) keeps the old session');

            $reader->setId($third);
            $reader->start();
            self::assertSame(['ann', 'admin'], [$reader->get('user'), $reader->get('role')], 'saved under the new id');
            $reader->save();
        } finally {
            array_map('unlink', glob($dir.'/*') ?: []);
            rmdir($dir);
            while (ob_get_level() < $levels) {
                ob_start();
            }
        }
    }

    #[RunInSeparateProcess]
    public function testRegenerateIsDelegatedWhileTheHeadersAreNotSent(): void
    {
        $inner = new class([], new NativeFileSessionHandler(sys_get_temp_dir())) extends NativeSessionStorage {
            public array $calls = [];

            public function regenerate(bool $destroy = false, ?int $lifetime = null): bool
            {
                $this->calls[] = [$destroy, $lifetime];

                return false;
            }
        };
        $storage = new ScopeSessionStorage($inner);
        self::assertFalse($storage->regenerate(true), 'no active session: the native path decides');
        self::assertSame([[true, null]], $inner->calls);
        self::assertSame($inner, $storage->inner());
    }
}
