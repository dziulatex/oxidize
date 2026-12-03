<?php

declare(strict_types=1);

namespace App\Dto;

use Symfony\Component\Validator\Constraints as Assert;

/** Validated from Rust with ctx.validate(&body, "App\\Dto\\Signup"). */
final class Signup
{
    #[Assert\NotBlank]
    #[Assert\Email]
    public string $email = '';

    #[Assert\Range(min: 18)]
    public int $age = 0;

    /** @var list<string> */
    #[Assert\Count(max: 3)]
    public array $tags = [];
}
