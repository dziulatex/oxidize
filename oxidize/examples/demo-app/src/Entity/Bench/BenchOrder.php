<?php

declare(strict_types=1);

namespace App\Entity\Bench;

use Doctrine\ORM\Mapping as ORM;

/** A benchmark order (oxidize/bench/realistic.sh). */
#[ORM\Entity]
#[ORM\Table(name: 'bench_orders')]
#[ORM\Index(name: 'bench_orders_customer_idx', columns: ['customer', 'id'])]
class BenchOrder
{
    #[ORM\Id]
    #[ORM\GeneratedValue]
    #[ORM\Column]
    private ?int $id = null;

    public function __construct(
        #[ORM\Column(length: 64)]
        private string $customer,
        #[ORM\Column(length: 64)]
        private string $item,
        #[ORM\Column]
        private int $amount,
    ) {
    }

    public function getId(): ?int
    {
        return $this->id;
    }
}
