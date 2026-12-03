<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\Ops\SerializerOps;
use Oxidize\Bundle\Bridge\ServiceBridge;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ServiceLocator;
use Symfony\Component\PropertyInfo\Extractor\ReflectionExtractor;
use Symfony\Component\Serializer\Attribute\Groups;
use Symfony\Component\Serializer\Attribute\SerializedName;
use Symfony\Component\Serializer\Encoder\JsonEncoder;
use Symfony\Component\Serializer\Encoder\XmlEncoder;
use Symfony\Component\Serializer\Mapping\Factory\ClassMetadataFactory;
use Symfony\Component\Serializer\Mapping\Loader\AttributeLoader;
use Symfony\Component\Serializer\NameConverter\MetadataAwareNameConverter;
use Symfony\Component\Serializer\Normalizer\ObjectNormalizer;
use Symfony\Component\Serializer\Serializer;

final class Product
{
    #[Groups(['public', 'admin'])]
    public int $id = 0;

    #[Groups(['public', 'admin'])]
    #[SerializedName('product_name')]
    public string $name = '';

    #[Groups(['admin'])]
    public float $cost = 0.0;
}

final class SerializerOpsTest extends TestCase
{
    private function bridge(): ServiceBridge
    {
        $metadata = new ClassMetadataFactory(new AttributeLoader());
        $normalizer = new ObjectNormalizer($metadata, new MetadataAwareNameConverter($metadata), propertyTypeExtractor: new ReflectionExtractor());
        $serializer = new Serializer([$normalizer], [new JsonEncoder(), new XmlEncoder()]);

        return new ServiceBridge(new ServiceLocator([]), ops: [new SerializerOps($serializer)]);
    }

    private function ok(string $op, array $args): mixed
    {
        $out = $this->bridge()->state($op, $args);
        self::assertTrue($out['ok'], $out['error'] ?? '');

        return $out['value'];
    }

    public function testSerializePlainData(): void
    {
        self::assertSame('{"a":1,"b":[true]}', $this->ok('serializer.serialize', [['a' => 1, 'b' => [true]], 'json', null, null]));
    }

    public function testSerializeThroughTheClassAppliesGroupsAndNames(): void
    {
        $data = ['id' => 7, 'product_name' => 'Lamp', 'cost' => 3.5];
        self::assertSame('{"id":7,"product_name":"Lamp"}', $this->ok('serializer.serialize', [$data, 'json', Product::class, ['public']]));
        self::assertSame('{"id":7,"product_name":"Lamp","cost":3.5}', $this->ok('serializer.serialize', [$data, 'json', Product::class, ['admin']]));
        self::assertStringContainsString('<product_name>Lamp</product_name>', $this->ok('serializer.serialize', [$data, 'xml', Product::class, ['public']]));
    }

    public function testDeserializeAndNormalizeBack(): void
    {
        $json = '{"id":7,"product_name":"Lamp","cost":3.5}';
        self::assertSame(['id' => 7, 'product_name' => 'Lamp'], $this->ok('serializer.deserialize', [$json, Product::class, 'json', ['public']]));
        self::assertSame(['id' => 7, 'product_name' => 'Lamp', 'cost' => 3.5], $this->ok('serializer.deserialize', [$json, Product::class, 'json', null]));
    }

    public function testErrors(): void
    {
        self::assertStringContainsString('no such class', $this->bridge()->state('serializer.deserialize', ['{}', 'App\Nope', 'json', null])['error']);
        self::assertStringContainsString('format "yaml" is not supported', $this->bridge()->state('serializer.serialize', [[], 'yaml', null, null])['error']);
        $bare = new ServiceBridge(new ServiceLocator([]), ops: [new SerializerOps()]);
        self::assertStringContainsString('Install symfony/serializer', $bare->state('serializer.serialize', [[], 'json'])['error']);
    }
}
