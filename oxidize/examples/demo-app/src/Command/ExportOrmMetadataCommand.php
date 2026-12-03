<?php

namespace App\Command;

use Doctrine\ORM\EntityManagerInterface;
use Doctrine\ORM\Mapping\ClassMetadata;
use Symfony\Component\Console\Attribute\AsCommand;
use Symfony\Component\Console\Command\Command;
use Symfony\Component\Console\Input\InputInterface;
use Symfony\Component\Console\Input\InputOption;
use Symfony\Component\Console\Output\OutputInterface;

/**
 * Dumps every Doctrine ClassMetadata to JSON in the format read by weld-orm
 * (`weld-orm codegen`, `schema_check`): tables, columns, types, nullability,
 * associations, join columns/tables, generators, inheritance, embeddables, enums.
 */
#[AsCommand(name: 'oxidize:orm:export-metadata', description: 'Export Doctrine mapping metadata as JSON for weld-orm')]
final class ExportOrmMetadataCommand extends Command
{
    public function __construct(private readonly EntityManagerInterface $em)
    {
        parent::__construct();
    }

    protected function configure(): void
    {
        $this->addOption('output', 'o', InputOption::VALUE_REQUIRED, 'Write to this file instead of stdout');
    }

    protected function execute(InputInterface $input, OutputInterface $output): int
    {
        $entities = [];
        $embeddables = [];
        $enums = [];
        $embeddedClasses = [];
        $all = $this->em->getMetadataFactory()->getAllMetadata();
        // The benchmark's entity (App\Entity\Bench) is not part of the ORM interop demo.
        $all = array_values(array_filter($all, static fn ($m) => !str_starts_with($m->getName(), 'App\\Entity\\Bench\\')));
        usort($all, fn (ClassMetadata $a, ClassMetadata $b) => strcmp($a->getName(), $b->getName()));
        foreach ($all as $meta) {
            if ($meta->isMappedSuperclass) {
                continue;
            }
            if ($meta->isEmbeddedClass) {
                $embeddables[] = [
                    'class' => $meta->getName(),
                    'name' => $meta->getReflectionClass()->getShortName(),
                    'fields' => $this->fields($meta, $enums),
                ];
                continue;
            }
            $entities[] = $this->entity($meta, $enums);
            foreach ($meta->embeddedClasses as $e) {
                $embeddedClasses[$e->class] = true;
            }
        }
        ksort($embeddedClasses);
        foreach (array_keys($embeddedClasses) as $class) {
            $meta = $this->em->getClassMetadata($class);
            $embeddables[] = [
                'class' => $class,
                'name' => $meta->getReflectionClass()->getShortName(),
                'fields' => $this->fields($meta, $enums),
            ];
        }
        ksort($enums);
        $doc = [
            'version' => 1,
            'platform' => $this->platformName(),
            'entities' => $entities,
            'embeddables' => $embeddables,
            'enums' => array_values($enums),
        ];
        $json = json_encode($doc, \JSON_PRETTY_PRINT | \JSON_UNESCAPED_SLASHES | \JSON_PRESERVE_ZERO_FRACTION | \JSON_THROW_ON_ERROR)."\n";
        if ($file = $input->getOption('output')) {
            file_put_contents($file, $json);
            $output->writeln(sprintf('<info>%d entities written to %s</info>', \count($entities), $file));
        } else {
            $output->write($json);
        }

        return Command::SUCCESS;
    }

    private function platformName(): string
    {
        $class = (new \ReflectionClass($this->em->getConnection()->getDatabasePlatform()))->getShortName();

        return match (true) {
            str_starts_with($class, 'PostgreSQL') => 'postgresql',
            str_starts_with($class, 'SQLite') => 'sqlite',
            str_starts_with($class, 'MySQL'), str_starts_with($class, 'MariaDB') => 'mysql',
            default => strtolower($class),
        };
    }

    private function entity(ClassMetadata $meta, array &$enums): array
    {
        $generator = match ($meta->generatorType) {
            ClassMetadata::GENERATOR_TYPE_IDENTITY => 'identity',
            ClassMetadata::GENERATOR_TYPE_SEQUENCE => 'sequence',
            ClassMetadata::GENERATOR_TYPE_NONE => 'none',
            ClassMetadata::GENERATOR_TYPE_CUSTOM => str_contains(strtolower((string) ($meta->customGeneratorDefinition['class'] ?? '')), 'uuid') ? 'uuid' : 'custom',
            default => 'custom',
        };
        $sequence = null;
        if ($meta->sequenceGeneratorDefinition) {
            $sequence = [
                'name' => $meta->sequenceGeneratorDefinition['sequenceName'],
                'allocation_size' => (int) $meta->sequenceGeneratorDefinition['allocationSize'],
                'initial_value' => (int) $meta->sequenceGeneratorDefinition['initialValue'],
            ];
        }
        $embedded = [];
        foreach ($meta->embeddedClasses as $field => $e) {
            if (str_contains($field, '.')) {
                continue;
            }
            $embedded[] = ['field' => $field, 'class' => $e->class, 'column_prefix' => $e->columnPrefix === false ? null : $e->columnPrefix];
        }
        // Embedded prefixes default to "<field>_" (naming strategy); resolve from the columns.
        foreach ($embedded as &$e) {
            if ($e['column_prefix'] === null) {
                foreach ($meta->fieldMappings as $f) {
                    if ($f->declaredField === $e['field']) {
                        $e['column_prefix'] = substr($f->columnName, 0, -\strlen($this->em->getClassMetadata($e['class'])->getColumnName($f->originalField)));
                        break;
                    }
                }
            }
        }
        unset($e);

        return [
            'class' => $meta->getName(),
            'name' => $meta->getReflectionClass()->getShortName(),
            'table' => $meta->getTableName(),
            'repository_class' => $meta->customRepositoryClassName,
            'identifier' => $meta->getIdentifierFieldNames(),
            'id_generator' => $generator,
            'sequence' => $sequence,
            'inheritance' => [
                'type' => match ($meta->inheritanceType) {
                    ClassMetadata::INHERITANCE_TYPE_JOINED => 'joined',
                    ClassMetadata::INHERITANCE_TYPE_SINGLE_TABLE => 'single_table',
                    default => 'none',
                },
                'discriminator_column' => $meta->discriminatorColumn?->name,
                'discriminator_map' => (object) $meta->discriminatorMap,
                'parent_classes' => $meta->parentClasses,
            ],
            'fields' => $this->fields($meta, $enums),
            'embedded' => $embedded,
            'associations' => array_map(fn ($a) => $this->association($a), array_values($meta->associationMappings)),
            'indexes' => $this->indexes($meta->table['indexes'] ?? []),
            'unique_constraints' => $this->indexes($meta->table['uniqueConstraints'] ?? []),
            'lifecycle_callbacks' => (object) $meta->lifecycleCallbacks,
        ];
    }

    private function fields(ClassMetadata $meta, array &$enums): array
    {
        $out = [];
        foreach ($meta->fieldMappings as $f) {
            $out[] = $this->field($f, $enums);
        }

        return $out;
    }

    private function field(object $f, array &$enums): array
    {
        if ($f->enumType && !isset($enums[$f->enumType])) {
            $r = new \ReflectionEnum($f->enumType);
            $enums[$f->enumType] = [
                'class' => $f->enumType,
                'name' => $r->getShortName(),
                'backing' => (string) $r->getBackingType() === 'int' ? 'int' : 'string',
                'cases' => array_map(fn ($c) => ['name' => $c->name, 'value' => $c->value], ($f->enumType)::cases()),
            ];
        }

        return [
            'field' => $f->fieldName,
            'column' => $f->columnName,
            'type' => $f->type,
            'nullable' => (bool) $f->nullable,
            'unique' => (bool) $f->unique,
            'length' => $f->length,
            'precision' => $f->precision ?: null,
            'scale' => $f->scale ?: null,
            'id' => (bool) $f->id,
            'enum_type' => $f->enumType,
            'declared_field' => $f->declaredField,
        ];
    }

    private function joinColumn(object $jc): array
    {
        return [
            'name' => $jc->name,
            'referenced_column' => $jc->referencedColumnName,
            'nullable' => $jc->nullable ?? true,
            'unique' => (bool) $jc->unique,
            'on_delete' => $jc->onDelete,
        ];
    }

    private function association(object $a): array
    {
        $kind = match ($a->type()) {
            ClassMetadata::MANY_TO_ONE => 'many_to_one',
            ClassMetadata::ONE_TO_MANY => 'one_to_many',
            ClassMetadata::MANY_TO_MANY => 'many_to_many',
            default => 'one_to_one',
        };
        $joinTable = null;
        if (property_exists($a, 'joinTable') && $a->isOwningSide()) {
            $joinTable = [
                'name' => $a->joinTable->name,
                'join_columns' => array_map(fn ($jc) => $this->joinColumn($jc), $a->joinTable->joinColumns),
                'inverse_join_columns' => array_map(fn ($jc) => $this->joinColumn($jc), $a->joinTable->inverseJoinColumns),
            ];
        }

        return [
            'field' => $a->fieldName,
            'kind' => $kind,
            'target' => $a->targetEntity,
            'target_name' => (new \ReflectionClass($a->targetEntity))->getShortName(),
            'owning' => $a->isOwningSide(),
            'mapped_by' => property_exists($a, 'mappedBy') ? $a->mappedBy : null,
            'inversed_by' => property_exists($a, 'inversedBy') ? $a->inversedBy : null,
            'join_columns' => property_exists($a, 'joinColumns') ? array_map(fn ($jc) => $this->joinColumn($jc), $a->joinColumns) : [],
            'join_table' => $joinTable,
            'order_by' => (object) array_map(
                fn ($dir) => match (strtoupper($dir instanceof \BackedEnum ? (string) $dir->value : ($dir instanceof \UnitEnum ? $dir->name : (string) $dir))) {
                    'DESC', 'DESCENDING' => 'DESC',
                    default => 'ASC',
                },
                method_exists($a, 'orderBy') ? $a->orderBy() : [],
            ),
            'cascade' => $a->cascade,
            'orphan_removal' => $a->orphanRemoval,
        ];
    }

    private function indexes(array $list): array
    {
        $out = [];
        foreach ($list as $name => $def) {
            $out[] = ['name' => \is_string($name) ? $name : null, 'columns' => $def['columns'] ?? []];
        }

        return $out;
    }
}
