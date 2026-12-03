<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Console\RustCommand;
use Oxidize\Bundle\DependencyInjection\CommandsPass;
use PHPUnit\Framework\TestCase;
use Symfony\Component\Console\Application;
use Symfony\Component\Console\Tester\CommandTester;
use Symfony\Component\DependencyInjection\ContainerBuilder;

final class RustCommandTest extends TestCase
{
    private const META = [
        'name' => 'app:report',
        'description' => 'Monthly report',
        'arguments' => [
            ['name' => 'month', 'mode' => 'required', 'description' => 'The month', 'default' => null],
            ['name' => 'year', 'mode' => 'optional', 'description' => '', 'default' => '2026'],
            ['name' => 'tags', 'mode' => 'array', 'description' => '', 'default' => null],
        ],
        'options' => [
            ['name' => 'format', 'shortcut' => null, 'mode' => 'value', 'description' => 'Output format', 'default' => 'text'],
            ['name' => 'shout', 'shortcut' => 's', 'mode' => 'flag', 'description' => '', 'default' => null],
            ['name' => 'only', 'shortcut' => null, 'mode' => 'array', 'description' => '', 'default' => null],
        ],
    ];

    public function testDefinitionFromMetadata(): void
    {
        $command = new RustCommand(self::META, new FakeKernel());
        $def = $command->getDefinition();
        self::assertSame('Monthly report', $command->getDescription());
        self::assertTrue($def->getArgument('month')->isRequired());
        self::assertSame('2026', $def->getArgument('year')->getDefault());
        self::assertTrue($def->getArgument('tags')->isArray());
        self::assertSame('text', $def->getOption('format')->getDefault());
        self::assertSame('s', $def->getOption('shout')->getShortcut());
        self::assertFalse($def->getOption('shout')->acceptValue());
        self::assertTrue($def->getOption('only')->isArray());
    }

    public function testExecutePassesDeclaredInputAndWritesOutput(): void
    {
        $kernel = new FakeKernel();
        $tester = new CommandTester(new RustCommand(self::META, $kernel));
        self::assertSame(0, $tester->execute(['month' => '3', 'tags' => ['a'], '--shout' => true]));
        self::assertSame(
            ['arguments' => ['month' => '3', 'year' => '2026', 'tags' => ['a']], 'options' => ['format' => 'text', 'shout' => true, 'only' => []]],
            $kernel->calls[0][1],
        );
        self::assertStringStartsWith('ran {', $tester->getDisplay());
    }

    public function testErrorsAreShownAndExitCodeKept(): void
    {
        $tester = new CommandTester(new RustCommand(self::META, new FakeKernel()));
        self::assertSame(1, $tester->execute(['month' => 'fail']));
        self::assertStringContainsString('partial', $tester->getDisplay());
        self::assertStringContainsString('[ERROR] no such month', $tester->getDisplay());
    }

    public function testPassRegistersLazyConsoleCommands(): void
    {
        $kernel = new FakeKernel();
        $kernel->commands = [self::META];
        $c = new ContainerBuilder();
        (new CommandsPass($kernel))->process($c);
        $def = $c->getDefinition('oxidize.command.app:report');
        self::assertSame(RustCommand::class, $def->getClass());
        self::assertSame([['command' => 'app:report', 'description' => 'Monthly report']], $def->getTag('console.command'));

        $app = new Application();
        $app->add(new RustCommand(self::META, $kernel));
        self::assertTrue($app->has('app:report'));
        (new CommandsPass(new FakeKernel(loaded: false)))->process($empty = new ContainerBuilder());
        self::assertFalse($empty->hasDefinition('oxidize.command.app:report'));
    }
}
