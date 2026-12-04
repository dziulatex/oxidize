<?php

declare(strict_types=1);

namespace App\Tests;

use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

/**
 * End-to-end: PHP fatal errors and exit() while Rust frames are on the stack
 * (`oxidize_php::fatal`). A Rust handler holding a drop probe calls
 * `App\Service\FatalProbe`, which dies. Each case runs in its own PHP process
 * (a console command, or the built-in web server, which like a php-fpm worker
 * keeps serving after a fatal error), started with this process's `-d` options
 * (the extension among them).
 *
 * Before the fix (PHP 8.4.28): 4 of 7 tests failed, no "fatal probe dropped"
 * for the compile error, the timeout and the nested case (the bailout jumped
 * over the Rust frames; 2 probe drops instead of 7 over HTTP).
 */
final class FatalErrorsTest extends TestCase
{
    /** @var resource|null */
    private static $server = null;
    private static int $serverPid = 0;
    private static string $base = '';

    protected function setUp(): void
    {
        if (!class_exists(\Oxidize\Kernel::class, false)) {
            self::markTestSkipped('Oxidize demo extension is not loaded.');
        }
    }

    public static function tearDownAfterClass(): void
    {
        if (null !== self::$server) {
            proc_terminate(self::$server);
            proc_close(self::$server);
            self::$server = null;
        }
    }

    /** @return iterable<string, array{string, int, string, int}> */
    public static function cliCases(): iterable
    {
        // PHP 8.4 says "Cannot redeclare function f()", 8.2/8.3 "Cannot redeclare f()".
        yield 'compile error' => ['error', 255, 'oxidize_demo_twice() (previously declared', 1];
        yield 'memory_limit' => ['memory', 255, 'Allowed memory size', 1];
        yield 'max_execution_time' => ['timeout', 255, 'Maximum execution time of 1 second exceeded', 1];
        yield 'exit()' => ['exit', 3, 'exit() from FatalProbe', 1];
        yield 'nested Rust levels' => ['nested', 255, 'oxidize_demo_twice() (previously declared', 2];
        yield 'no failure' => ['ok', 0, 'survived: ok', 1];
    }

    #[DataProvider('cliCases')]
    public function testConsoleCommandDropsRustFramesAndEndsLikePhp(string $how, int $code, string $message, int $drops): void
    {
        [$exit, $stdout, $stderr] = self::runPhp([...self::phpArgs(), 'bin/console', 'app:rust-fatal', $how, '--no-ansi'], ['OXIDIZE_FATAL_PROBE_ECHO' => '1']);

        self::assertSame($code, $exit, $stdout.$stderr);
        self::assertStringContainsString($message, $stdout.$stderr);
        self::assertSame($drops, substr_count($stderr, 'oxidize: fatal probe dropped'), $stdout.$stderr);
    }

    public function testWebServerAnswersLikeThePhpTwinAndKeepsServing(): void
    {
        self::startServer();
        $before = self::drops();

        foreach (['error', 'memory', 'timeout', 'exit', 'nested'] as $how) {
            [$rustStatus, $rustBody] = self::get("/rust/fatal/$how");
            [$phpStatus, $phpBody] = self::get("/php/fatal/$how");
            self::assertSame($phpStatus, $rustStatus, "$how: status with Rust frames vs without");
            if ('exit' === $how) {
                self::assertSame(200, $rustStatus);
                self::assertSame("exit() from FatalProbe\n", $rustBody);
                self::assertSame($phpBody, $rustBody);
            } else {
                self::assertSame(500, $rustStatus, "$how: $rustBody");
            }
        }
        // One probe per Rust route, two for the nested one, one for the PHP
        // route of `nested` (it reaches Rust through fatal_probe_inner).
        self::assertSame($before + 7, self::drops());

        // Many fatal requests: the same process keeps serving, every probe is
        // dropped and its memory stays flat (measured: +40..140 kB per 1000
        // requests, like the PHP twin and /rust/hello).
        $fatal = fn (int $i): int => self::get('/rust/fatal/'.(0 === $i % 3 ? 'memory' : 'error'))[0];
        for ($i = 0; $i < 60; ++$i) {
            $fatal($i);
        }
        $rss = self::rss();
        $n = 300;
        for ($i = 0; $i < $n; ++$i) {
            self::assertSame(500, $fatal($i));
        }
        $growth = self::rss() - $rss;
        self::assertSame($before + 7 + 60 + $n, self::drops());
        self::assertLessThan(2048, $growth, "server RSS grew by $growth kB over $n fatal requests");
        self::assertSame([200, 'survived: ok'], self::get('/rust/fatal/ok'));
        self::assertSame(200, self::get('/rust/hello/Ann')[0]);
    }

    /** The `-d` options of this PHP process (`php -d extension=... vendor/bin/phpunit`). */
    private static function phpArgs(): array
    {
        $cmdline = explode("\0", rtrim((string) file_get_contents('/proc/self/cmdline'), "\0"));
        $args = [];
        for ($i = 1, $n = \count($cmdline); $i < $n; ++$i) {
            if ('-d' === $cmdline[$i] && isset($cmdline[$i + 1])) {
                array_push($args, '-d', $cmdline[++$i]);
            } elseif (str_starts_with($cmdline[$i], '-d')) {
                $args[] = $cmdline[$i];
            }
        }

        return $args;
    }

    /**
     * @param list<string>          $args
     * @param array<string, string> $env
     *
     * @return array{int, string, string}
     */
    private static function runPhp(array $args, array $env): array
    {
        $proc = proc_open([\PHP_BINARY, ...$args], [1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes, \dirname(__DIR__), self::env($env));
        self::assertIsResource($proc);
        $stdout = (string) stream_get_contents($pipes[1]);
        $stderr = (string) stream_get_contents($pipes[2]);

        return [proc_close($proc), $stdout, $stderr];
    }

    /** @return array<string, string> */
    private static function env(array $extra): array
    {
        return ['APP_ENV' => 'test', 'APP_DEBUG' => '0', 'SHELL_VERBOSITY' => '0'] + $extra + getenv();
    }

    private static function startServer(): void
    {
        if (null !== self::$server) {
            return;
        }
        $socket = stream_socket_server('tcp://127.0.0.1:0');
        self::assertIsResource($socket);
        $address = (string) stream_socket_get_name($socket, false);
        fclose($socket);
        $root = \dirname(__DIR__);
        $server = proc_open([\PHP_BINARY, ...self::phpArgs(), '-S', $address, '-t', "$root/public", "$root/public/index.php"],
            [1 => ['file', '/dev/null', 'w'], 2 => ['file', '/dev/null', 'w']], $pipes, $root, self::env([]));
        self::assertIsResource($server);
        self::$server = $server;
        self::$serverPid = proc_get_status($server)['pid'];
        self::$base = "http://$address";
        for ($i = 0; $i < 100; ++$i) {
            if (200 === (self::get('/rust/hello/up')[0] ?? 0)) {
                return;
            }
            usleep(100_000);
        }
        self::fail('the built-in server did not start');
    }

    /** @return array{int, string} */
    private static function get(string $path): array
    {
        $context = stream_context_create(['http' => ['ignore_errors' => true, 'timeout' => 20]]);
        $body = @file_get_contents(self::$base.$path, false, $context);
        $status = isset($http_response_header[0]) ? (int) explode(' ', $http_response_header[0])[1] : 0;

        return [$status, false === $body ? '' : $body];
    }

    private static function drops(): int
    {
        return (int) json_decode(self::get('/rust/fatal-drops')[1], true)['process'];
    }

    /** Resident memory of the server process, in kB. */
    private static function rss(): int
    {
        preg_match('/^VmRSS:\s+(\d+)/m', (string) file_get_contents('/proc/'.self::$serverPid.'/status'), $m);

        return (int) ($m[1] ?? 0);
    }
}
