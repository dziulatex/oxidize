<?php

declare(strict_types=1);

namespace App\Tests;

use Symfony\Bundle\FrameworkBundle\Test\WebTestCase;

/**
 * End-to-end tests of the Symfony bridges used from Rust (rust/src/bridges.rs).
 * Requires the extension (`php -d extension=...`).
 */
final class BridgesTest extends WebTestCase
{
    protected function setUp(): void
    {
        if (!class_exists(\Oxidize\Kernel::class, false)) {
            self::markTestSkipped('Oxidize demo extension is not loaded.');
        }
    }

    public function testTwigRenderFromRust(): void
    {
        $client = self::createClient();
        $client->request('GET', '/rust/page/Bridges');
        self::assertResponseIsSuccessful();
        self::assertResponseHeaderSame('content-type', 'text/html; charset=UTF-8');
        self::assertSame(
            "<h1>Bridges</h1>\n<ul><li>hello-world</li><li>rust-twig</li></ul>\n",
            $client->getResponse()->getContent(),
        );
    }

    public function testValidatorFromRust(): void
    {
        $client = self::createClient();
        $client->request('POST', '/rust/signup', content: '{"email":"ann@example.com","age":30,"tags":["a"]}');
        self::assertResponseStatusCodeSame(201);

        $client->request('POST', '/rust/signup', content: '{"email":"nope","age":12,"tags":["a","b","c","d"]}');
        self::assertResponseStatusCodeSame(422);
        $violations = json_decode((string) $client->getResponse()->getContent(), true)['violations'];
        self::assertSame(['email', 'age', 'tags'], array_column($violations, 'path'));
        self::assertSame(\Symfony\Component\Validator\Constraints\Email::INVALID_FORMAT_ERROR, $violations[0]['code']);

        $client->request('POST', '/rust/signup', content: '{"email":"ann@example.com","age":"old"}');
        self::assertResponseStatusCodeSame(422);
        self::assertSame(
            [['path' => 'age', 'message' => 'This value should be of type int.', 'code' => \Symfony\Component\Validator\Constraints\Type::INVALID_TYPE_ERROR]],
            json_decode((string) $client->getResponse()->getContent(), true)['violations'],
        );
    }

    public function testSerializerFromRust(): void
    {
        $client = self::createClient();
        $client->request('GET', '/rust/product/public');
        self::assertSame('{"id":7,"product_name":"Lamp"}', $client->getResponse()->getContent());
        $client->request('GET', '/rust/product/admin');
        self::assertSame('{"id":7,"product_name":"Lamp","cost":3.5}', $client->getResponse()->getContent());

        $client->request('POST', '/rust/product-from-xml', content: '<response><id>9</id><product_name>Desk</product_name><cost>99</cost></response>');
        self::assertResponseIsSuccessful();
        self::assertSame(['id' => 9, 'product_name' => 'Desk'], json_decode((string) $client->getResponse()->getContent(), true));
    }

    public function testCacheFromRust(): void
    {
        $client = self::createClient();
        $key = 'k'.bin2hex(random_bytes(4));
        $client->request('GET', '/rust/cached/'.$key);
        self::assertSame(['value' => 'computed for '.$key, 'computed' => true], json_decode((string) $client->getResponse()->getContent(), true));
        $client->request('GET', '/rust/cached/'.$key);
        self::assertSame(['value' => 'computed for '.$key, 'computed' => false], json_decode((string) $client->getResponse()->getContent(), true));
        // The same pool PHP uses.
        self::assertSame('computed for '.$key, self::getContainer()->get('cache.app')->getItem($key)->get());

        $client->request('POST', '/rust/cache-tags/'.$key);
        self::assertSame([true, false], json_decode((string) $client->getResponse()->getContent(), true));
    }

    public function testPhpEventWithARustListener(): void
    {
        $client = self::createClient();
        $client->request('POST', '/php/order/250');
        self::assertSame(
            ['status' => 'review', 'notes' => ['P-1 flagged by Rust', 'audited by PHP (status review)']],
            json_decode((string) $client->getResponse()->getContent(), true),
        );
        $client->request('POST', '/php/order/20');
        self::assertSame(['status' => 'new', 'notes' => ['audited by PHP (status new)']], json_decode((string) $client->getResponse()->getContent(), true));
    }

    public function testRustDispatchesAPhpEvent(): void
    {
        $client = self::createClient();
        $client->request('POST', '/rust/order/500');
        self::assertSame(
            ['status' => 'review', 'notes' => ['R-1 flagged by Rust', 'audited by PHP (status review)']],
            json_decode((string) $client->getResponse()->getContent(), true),
        );
    }

    public function testDbalFromRust(): void
    {
        $client = self::createClient();
        $text = 'note-'.bin2hex(random_bytes(4));
        $client->request('POST', '/rust/notes/'.$text);
        self::assertResponseIsSuccessful();
        $rows = json_decode((string) $client->getResponse()->getContent(), true);
        self::assertSame([$text], array_column($rows, 'text'));
        // PHP reads what Rust wrote: the same connection.
        $db = self::getContainer()->get(\Doctrine\DBAL\Connection::class);
        self::assertSame(1, (int) $db->fetchOne('SELECT COUNT(*) FROM notes WHERE text = ?', [$text]));
    }

    public function testRustTransactionCommitsOrRollsBack(): void
    {
        $client = self::createClient();
        $text = 'tx-'.bin2hex(random_bytes(4));
        $client->request('POST', '/rust/notes-tx/'.$text);
        self::assertSame(['result' => ['Ok' => 1], 'rows' => 1], json_decode((string) $client->getResponse()->getContent(), true));
        $client->request('POST', '/rust/notes-tx/'.$text.'-x?fail=1');
        self::assertSame(['result' => ['Err' => '409 rolled back on purpose'], 'rows' => 0], json_decode((string) $client->getResponse()->getContent(), true));
    }

    public function testOneTransactionAcrossPhpAndRust(): void
    {
        $client = self::createClient();
        $client->request('POST', '/php/notes/shared-rollback/shared-'.bin2hex(random_bytes(4)));
        self::assertSame(['inside_transaction' => 1, 'after_rollback' => 0], json_decode((string) $client->getResponse()->getContent(), true));
    }
}
