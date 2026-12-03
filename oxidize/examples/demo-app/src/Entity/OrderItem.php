<?php

namespace App\Entity;

use Doctrine\DBAL\Types\Types;
use Doctrine\ORM\Mapping as ORM;

#[ORM\Entity]
class OrderItem
{
    #[ORM\Id]
    #[ORM\GeneratedValue]
    #[ORM\Column]
    public ?int $id = null;

    #[ORM\ManyToOne(targetEntity: Order::class, inversedBy: 'items')]
    #[ORM\JoinColumn(nullable: false)]
    public Order $order;

    #[ORM\Column(length: 100)]
    public string $product = '';

    #[ORM\Column(type: Types::SMALLINT)]
    public int $quantity = 1;

    #[ORM\Column(nullable: true)]
    public ?float $discount = null;

    #[ORM\Column(type: Types::BIGINT)]
    public int $stockRef = 0;

    #[ORM\Column]
    public bool $gift = false;
}
