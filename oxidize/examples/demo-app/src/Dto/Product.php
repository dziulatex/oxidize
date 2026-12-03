<?php

declare(strict_types=1);

namespace App\Dto;

use Symfony\Component\Serializer\Attribute\Groups;
use Symfony\Component\Serializer\Attribute\SerializedName;

/** Serialized from Rust with ctx.serialize_as(.., "App\\Dto\\Product", "json", groups). */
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
