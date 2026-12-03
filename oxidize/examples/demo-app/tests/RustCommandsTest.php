<?php

declare(strict_types=1);

namespace App\Tests;

use Symfony\Bundle\FrameworkBundle\Console\Application;
use Symfony\Bundle\FrameworkBundle\Test\KernelTestCase;
use Symfony\Component\Console\Tester\ApplicationTester;

/** The Rust `#[command]` registered as a Symfony console command. */
final class RustCommandsTest extends KernelTestCase
{
    private function app(): ApplicationTester
    {
        if (!class_exists(\Oxidize\Kernel::class, false)) {
            self::markTestSkipped('Oxidize demo extension is not loaded.');
        }
        $app = new Application(self::bootKernel());
        $app->setAutoExit(false);

        return new ApplicationTester($app);
    }

    public function testVisibleInList(): void
    {
        $tester = $this->app();
        $tester->run(['command' => 'list', '--raw' => true]);
        self::assertMatchesRegularExpression('/^app:rust-report\s+Prints a monthly report \(implemented in Rust\)$/m', $tester->getDisplay());
        $tester->run(['command' => 'help', 'command_name' => 'app:rust-report']);
        self::assertStringContainsString('--shout', $tester->getDisplay());
    }

    public function testRunsWithArgumentsAndOptions(): void
    {
        $tester = $this->app();
        self::assertSame(0, $tester->run(['command' => 'app:rust-report', 'month' => '3']));
        self::assertSame("Report 2026-03: Hello, console! (greeted by PHP)\n", $tester->getDisplay());
        self::assertSame(0, $tester->run(['command' => 'app:rust-report', 'month' => '12', 'year' => '2027', '--format' => 'json', '-s' => true]));
        self::assertSame('{"MONTH":12,"YEAR":2027,"GREETING":"HELLO, CONSOLE! (GREETED BY PHP)"}'."\n", $tester->getDisplay());
    }

    public function testErrorsBecomeExitCodeOne(): void
    {
        $tester = $this->app();
        self::assertSame(1, $tester->run(['command' => 'app:rust-report', 'month' => '13']));
        self::assertStringContainsString('There is no month 13.', $tester->getDisplay());
    }
}
