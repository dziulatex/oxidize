<?php

namespace App\Entity;

use App\Enum\OrderStatus;
use App\Enum\Priority;
use App\Repository\OrderRepository;
use Doctrine\Common\Collections\ArrayCollection;
use Doctrine\Common\Collections\Collection;
use Doctrine\DBAL\Types\Types;
use Doctrine\ORM\Mapping as ORM;

#[ORM\Entity(repositoryClass: OrderRepository::class)]
#[ORM\Table(name: 'orders')]
#[ORM\Index(name: 'idx_orders_status', columns: ['status'])]
#[ORM\HasLifecycleCallbacks]
class Order
{
    #[ORM\Id]
    #[ORM\GeneratedValue]
    #[ORM\Column]
    public ?int $id = null;

    #[ORM\Column(length: 32)]
    public string $number = '';

    #[ORM\Column(length: 16, enumType: OrderStatus::class)]
    public OrderStatus $status = OrderStatus::New;

    #[ORM\Column(nullable: true, enumType: Priority::class)]
    public ?Priority $priority = null;

    #[ORM\Column(type: Types::DECIMAL, precision: 10, scale: 2)]
    public string $total = '0.00';

    #[ORM\Column(type: Types::DATETIMETZ_IMMUTABLE)]
    public \DateTimeImmutable $placedAt;

    #[ORM\Column(type: Types::JSON, nullable: true)]
    public ?array $meta = null;

    #[ORM\Column(type: Types::SIMPLE_ARRAY, nullable: true)]
    public array $labels = [];

    #[ORM\Column(type: Types::TEXT, nullable: true)]
    public ?string $note = null;

    #[ORM\Column(nullable: true)]
    public ?\DateTimeImmutable $updatedAt = null;

    #[ORM\ManyToOne(targetEntity: Customer::class, inversedBy: 'orders')]
    #[ORM\JoinColumn(nullable: false)]
    public Customer $customer;

    /** @var Collection<int, OrderItem> */
    #[ORM\OneToMany(targetEntity: OrderItem::class, mappedBy: 'order')]
    public Collection $items;

    /** @var Collection<int, Tag> */
    #[ORM\ManyToMany(targetEntity: Tag::class, inversedBy: 'orders')]
    #[ORM\JoinTable(name: 'order_tag')]
    public Collection $tags;

    public function __construct()
    {
        $this->placedAt = new \DateTimeImmutable();
        $this->items = new ArrayCollection();
        $this->tags = new ArrayCollection();
    }

    #[ORM\PreUpdate]
    public function touch(): void
    {
        $this->updatedAt = new \DateTimeImmutable('2030-01-01 00:00:00');
    }
}
