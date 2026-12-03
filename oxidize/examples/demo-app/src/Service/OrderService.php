<?php

declare(strict_types=1);

namespace App\Service;

use App\Entity\Bench\BenchOrder;
use Doctrine\ORM\EntityManagerInterface;
use Oxidize\Bundle\Attribute\AsRustService;

/** Doctrine work shared by the PHP twin and the Rust route (benchmark S2). */
#[AsRustService]
final class OrderService
{
    public function __construct(private readonly EntityManagerInterface $em)
    {
    }

    /**
     * Inserts an order, then returns the customer's last 10 orders.
     *
     * @return list<array{id: int, customer: string, item: string, amount: int}>
     */
    public function placeAndList(string $customer, string $item, int $amount): array
    {
        $this->em->persist(new BenchOrder($customer, $item, $amount));
        $this->em->flush();

        return $this->em->createQuery(
            'SELECT o.id, o.customer, o.item, o.amount FROM App\Entity\Bench\BenchOrder o WHERE o.customer = :c ORDER BY o.id DESC'
        )->setParameter('c', $customer)->setMaxResults(10)->getArrayResult();
    }
}
