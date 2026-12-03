<?php

// Regenerates the PHP-produced envelope fixtures used by weld-messenger's tests.
//
//   php generate.php /path/to/demo-app
//
// It boots the demo app's kernel and encodes envelopes with the very service Symfony uses for
// `serializer.default_serializer: messenger.transport.symfony_serializer`, so the fixtures are
// byte-for-byte what a PHP sender writes into a transport.

declare(strict_types=1);

use App\Kernel;
use App\Message\Interop\FailingTask;
use App\Message\Interop\InvoiceRequested;
use App\Message\Interop\OrderPlaced;
use Symfony\Component\Messenger\Envelope;
use Symfony\Component\Messenger\Stamp\BusNameStamp;
use Symfony\Component\Messenger\Stamp\DelayStamp;
use Symfony\Component\Messenger\Stamp\ErrorDetailsStamp;
use Symfony\Component\Messenger\Stamp\HandledStamp;
use Symfony\Component\Messenger\Stamp\ReceivedStamp;
use Symfony\Component\Messenger\Stamp\RedeliveryStamp;
use Symfony\Component\Messenger\Stamp\SentStamp;
use Symfony\Component\Messenger\Stamp\SentToFailureTransportStamp;
use Symfony\Component\Messenger\Stamp\TransportMessageIdStamp;
use Symfony\Component\Messenger\Stamp\TransportNamesStamp;
use Symfony\Component\Messenger\Exception\RecoverableMessageHandlingException;

$app = $argv[1] ?? throw new InvalidArgumentException('usage: php generate.php /path/to/demo-app');
require $app.'/vendor/autoload.php';

$kernel = new Kernel('test', false);
$kernel->boot();
$serializer = $kernel->getContainer()->get('test.service_container')->get('messenger.default_serializer');

$at = new DateTimeImmutable('2026-12-03T10:20:30+00:00');
$order = new OrderPlaced('o-42', 4250, ['book', 'pen / ink', 'zażółć'], 'gift "wrap"');

function failure(): RuntimeException
{
    return new RuntimeException('handler exploded', 42, new LogicException('root cause'));
}

$cases = [
    'order_plain' => new Envelope($order, [new BusNameStamp('messenger.bus.default')]),
    'order_null_note' => new Envelope(new OrderPlaced('o-43', 0), []),
    'invoice' => new Envelope(new InvoiceRequested('o-42', 4250, 'EUR'), [new BusNameStamp('messenger.bus.default')]),
    'all_stamps' => new Envelope($order, [
        new BusNameStamp('messenger.bus.default'),
        new DelayStamp(1500),
        new TransportNamesStamp(['interop_rust', 'audit']),
        new RedeliveryStamp(1, $at),
        new RedeliveryStamp(2, $at->modify('+1 second')),
        new HandledStamp('ignored result', 'App\\MessageHandler\\Audit::__invoke'),
        new SentToFailureTransportStamp('interop_rust'),
        new TransportMessageIdStamp('17'),
        // non-sendable: never written
        new SentStamp('Some\\Sender', 'interop_rust'),
        new ReceivedStamp('interop_rust'),
    ]),
    'error_details' => new Envelope(new FailingTask('f-1'), [
        new RedeliveryStamp(0, $at),
        ErrorDetailsStamp::create(failure()),
        new SentToFailureTransportStamp('interop_rust'),
    ]),
    'error_details_recoverable' => new Envelope(new FailingTask('f-2'), [
        ErrorDetailsStamp::create(new RecoverableMessageHandlingException('try again', 7)),
    ]),
];

foreach ($cases as $name => $envelope) {
    $encoded = $serializer->encode($envelope);
    // keep machine paths out of the fixtures
    foreach ($encoded['headers'] as $k => $v) {
        $encoded['headers'][$k] = str_replace([__FILE__, str_replace('/', '\\/', __FILE__)], ['/app/generate.php', '\\/app\\/generate.php'], $v);
    }
    file_put_contents(__DIR__."/php/$name.json", json_encode($encoded, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE)."\n");
    echo "$name\n";
}
