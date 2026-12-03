<?php

namespace App\Entity;

use Doctrine\DBAL\Types\Types;
use Doctrine\ORM\Mapping as ORM;

#[ORM\Entity]
class Profile
{
    #[ORM\Id]
    #[ORM\GeneratedValue]
    #[ORM\Column]
    public ?int $id = null;

    #[ORM\OneToOne(targetEntity: Customer::class, inversedBy: 'profile')]
    #[ORM\JoinColumn(nullable: false)]
    public Customer $customer;

    #[ORM\Column(type: Types::DATE_IMMUTABLE, nullable: true)]
    public ?\DateTimeImmutable $birthday = null;

    #[ORM\Column(type: Types::GUID, nullable: true)]
    public ?string $externalId = null;

    #[ORM\Column(type: Types::TIME_IMMUTABLE, nullable: true)]
    public ?\DateTimeImmutable $opensAt = null;
}
