<?php

declare(strict_types=1);

namespace App\Message;

/** Handled by the Rust `resize_image` handler. */
final class ResizeImage
{
    public function __construct(
        public readonly string $name,
        public readonly int $width,
        public readonly int $height,
        public readonly int $maxSide,
    ) {
    }
}
