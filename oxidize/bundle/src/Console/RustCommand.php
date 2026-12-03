<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Console;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Kernel\RustKernel;
use Symfony\Component\Console\Command\Command;
use Symfony\Component\Console\Input\InputArgument;
use Symfony\Component\Console\Input\InputInterface;
use Symfony\Component\Console\Input\InputOption;
use Symfony\Component\Console\Output\OutputInterface;
use Symfony\Component\Console\Style\SymfonyStyle;

/**
 * A console command implemented by a Rust `#[command]` (registered by CommandsPass).
 * The Rust output is written when the command ends; it is not streamed.
 */
final class RustCommand extends Command
{
    private const ARG_MODES = [
        'required' => InputArgument::REQUIRED,
        'optional' => InputArgument::OPTIONAL,
        'array' => InputArgument::IS_ARRAY | InputArgument::OPTIONAL,
        'required_array' => InputArgument::IS_ARRAY | InputArgument::REQUIRED,
    ];
    private const OPTION_MODES = [
        'flag' => InputOption::VALUE_NONE,
        'value' => InputOption::VALUE_REQUIRED,
        'array' => InputOption::VALUE_REQUIRED | InputOption::VALUE_IS_ARRAY,
    ];

    /** @var list<string> */
    private array $optionNames = [];

    /** @param array{name: string, description: string, arguments: list<array<string, mixed>>, options: list<array<string, mixed>>} $meta */
    public function __construct(
        private readonly array $meta,
        private readonly RustKernel $kernel,
        private readonly ?ServiceBridge $bridge = null,
    ) {
        parent::__construct($meta['name']);
    }

    protected function configure(): void
    {
        $this->setDescription($this->meta['description']);
        foreach ($this->meta['arguments'] as $a) {
            $mode = self::ARG_MODES[$a['mode']] ?? throw new \LogicException(\sprintf('Unknown argument mode "%s".', $a['mode']));
            $this->addArgument($a['name'], $mode, $a['description'], $mode & InputArgument::REQUIRED ? null : $a['default']);
        }
        foreach ($this->meta['options'] as $o) {
            $mode = self::OPTION_MODES[$o['mode']] ?? throw new \LogicException(\sprintf('Unknown option mode "%s".', $o['mode']));
            $this->addOption($o['name'], $o['shortcut'], $mode, $o['description'], 'flag' === $o['mode'] ? null : $o['default']);
            $this->optionNames[] = $o['name'];
        }
    }

    protected function execute(InputInterface $input, OutputInterface $output): int
    {
        $arguments = $input->getArguments();
        unset($arguments['command']);
        $options = array_intersect_key($input->getOptions(), array_flip($this->optionNames));
        $result = $this->kernel->runCommand($this->meta['name'], ['arguments' => $arguments, 'options' => $options], $this->bridge);
        $output->write($result['output']);
        if (null !== $result['error']) {
            (new SymfonyStyle($input, $output))->error($result['error']);
        }

        return $result['code'];
    }
}
