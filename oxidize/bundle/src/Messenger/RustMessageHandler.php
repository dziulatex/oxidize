<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Messenger;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Kernel\RustKernel;
use Symfony\Component\Serializer\Normalizer\NormalizerInterface;

/**
 * One instance per Rust `#[message_handler]`, registered by MessengerHandlersPass.
 * The message object is normalized to an array and decoded with serde in Rust.
 */
final class RustMessageHandler
{
    public function __construct(
        private readonly string $name,
        private readonly RustKernel $kernel,
        private readonly ServiceBridge $bridge,
        private readonly ?NormalizerInterface $normalizer = null,
    ) {
    }

    public function __invoke(object $message): mixed
    {
        $data = $this->normalizer?->normalize($message) ?? get_object_vars($message);
        if (!\is_array($data)) {
            throw new \UnexpectedValueException(\sprintf('Message %s must normalize to an array.', $message::class));
        }

        return $this->kernel->handleMessage($this->name, $data, $this->bridge);
    }
}
