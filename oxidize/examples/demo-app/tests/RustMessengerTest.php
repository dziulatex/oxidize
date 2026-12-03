<?php

declare(strict_types=1);

namespace App\Tests;

use App\Message\ResizeImage;
use Symfony\Bundle\FrameworkBundle\Test\KernelTestCase;
use Symfony\Component\Messenger\Exception\HandlerFailedException;
use Symfony\Component\Messenger\MessageBusInterface;
use Symfony\Component\Messenger\Stamp\HandledStamp;

/** Messages dispatched on the Symfony bus are handled by Rust `#[message_handler]`s. */
final class RustMessengerTest extends KernelTestCase
{
    protected function setUp(): void
    {
        if (!class_exists(\Oxidize\Kernel::class, false)) {
            self::markTestSkipped('Oxidize demo extension is not loaded.');
        }
    }

    public function testRustHandlerResultIsInHandledStamp(): void
    {
        $bus = self::getContainer()->get(MessageBusInterface::class);
        $envelope = $bus->dispatch(new ResizeImage('cat.jpg', 4000, 3000, 400));
        $stamps = $envelope->all(HandledStamp::class);
        self::assertCount(1, $stamps);
        self::assertSame(['name' => 'thumb_cat.jpg', 'width' => 400, 'height' => 300], $stamps[0]->getResult());
    }

    public function testRustHandlerErrorFailsTheMessage(): void
    {
        $bus = self::getContainer()->get(MessageBusInterface::class);
        try {
            $bus->dispatch(new ResizeImage('empty.png', 0, 10, 100));
            self::fail('Expected HandlerFailedException');
        } catch (HandlerFailedException $e) {
            self::assertInstanceOf(\Oxidize\RustHandlerException::class, $e->getPrevious());
            self::assertSame('empty.png: empty image', $e->getPrevious()->getMessage());
        }
    }
}
