<?php

namespace App\Entity;

use Doctrine\Common\Collections\ArrayCollection;
use Doctrine\Common\Collections\Collection;
use Doctrine\ORM\Mapping as ORM;

#[ORM\Entity]
#[ORM\UniqueConstraint(name: 'uniq_customer_email', columns: ['email'])]
class Customer
{
    #[ORM\Id]
    #[ORM\GeneratedValue]
    #[ORM\Column]
    public ?int $id = null;

    #[ORM\Column(length: 180)]
    public string $email = '';

    #[ORM\Column]
    public \DateTimeImmutable $createdAt;

    #[ORM\Embedded(class: Address::class)]
    public Address $address;

    /** @var Collection<int, Order> */
    #[ORM\OneToMany(targetEntity: Order::class, mappedBy: 'customer')]
    #[ORM\OrderBy(['number' => 'ASC'])]
    public Collection $orders;

    #[ORM\OneToOne(targetEntity: Profile::class, mappedBy: 'customer')]
    public ?Profile $profile = null;

    public function __construct()
    {
        $this->createdAt = new \DateTimeImmutable();
        $this->address = new Address();
        $this->orders = new ArrayCollection();
    }
}
