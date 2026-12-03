<?php

namespace App\Entity;

use Doctrine\ORM\Mapping as ORM;

#[ORM\Embeddable]
class Address
{
    public function __construct(
        #[ORM\Column(length: 120)]
        public string $street = '',
        #[ORM\Column(length: 60)]
        public string $city = '',
        #[ORM\Column(length: 10, nullable: true)]
        public ?string $zip = null,
    ) {
    }
}
