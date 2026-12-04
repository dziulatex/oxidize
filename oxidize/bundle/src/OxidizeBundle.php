<?php

declare(strict_types=1);

namespace Oxidize\Bundle;

use Oxidize\Bundle\Attribute\AsRustService;
use Oxidize\Bundle\Bridge\Ops\CacheOps;
use Oxidize\Bundle\Bridge\Ops\DbalOps;
use Oxidize\Bundle\Bridge\Ops\EventOps;
use Oxidize\Bundle\Bridge\Ops\SerializerOps;
use Oxidize\Bundle\Bridge\Ops\TwigOps;
use Oxidize\Bundle\Bridge\Ops\ValidatorOps;
use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Controller\RustController;
use Oxidize\Bundle\Controller\ServiceEndpointController;
use Oxidize\Bundle\Bridge\RequestPacker;
use Oxidize\Bundle\DependencyInjection\CachePoolsPass;
use Oxidize\Bundle\DependencyInjection\CommandsPass;
use Oxidize\Bundle\DependencyInjection\ListenersPass;
use Oxidize\Bundle\EventListener\AccessMapListener;
use Oxidize\Bundle\EventListener\AuthorizeListener;
use Oxidize\Bundle\EventListener\FpmScopeListener;
use Oxidize\Bundle\EventListener\InternalHeadersListener;
use Oxidize\Bundle\EventListener\ReplaceRoutesListener;
use Oxidize\Bundle\FastPath\FastRoutesWarmer;
use Oxidize\Bundle\DependencyInjection\MessengerHandlersPass;
use Oxidize\Bundle\DependencyInjection\ProfilerPass;
use Oxidize\Bundle\DependencyInjection\RustServiceAdaptersPass;
use Oxidize\Bundle\DependencyInjection\RustServicesPass;
use Symfony\Component\DependencyInjection\Compiler\PassConfig;
use Oxidize\Bundle\Kernel\ExtensionKernel;
use Oxidize\Bundle\Kernel\RustKernel;
use Oxidize\Bundle\Resource\RustRegistryResource;
use Oxidize\Bundle\Scope\ScopeSessionStorageFactory;
use Oxidize\Bundle\Security\AccessMapExporter;
use Oxidize\Bundle\Routing\RustRouteLoader;
use Oxidize\Bundle\Service\RustFunctions;
use Oxidize\Bundle\Twig\RustTwigExtension;
use Symfony\Component\Config\Definition\Configurator\DefinitionConfigurator;
use Symfony\Component\DependencyInjection\ChildDefinition;
use Symfony\Component\DependencyInjection\ContainerBuilder;
use Symfony\Component\DependencyInjection\Loader\Configurator\ContainerConfigurator;

use function Symfony\Component\DependencyInjection\Loader\Configurator\tagged_iterator;
use Symfony\Component\DependencyInjection\Reference;
use Symfony\Component\DependencyInjection\ContainerInterface;
use Symfony\Component\HttpKernel\Bundle\AbstractBundle;

final class OxidizeBundle extends AbstractBundle
{
    /** Services implementing Bridge\Ops\StateOps, reachable from Rust through ServiceBridge::state(). */
    public const STATE_OPS_TAG = 'oxidize.state_ops';

    public function configure(DefinitionConfigurator $definition): void
    {
        $definition->rootNode()
            ->children()
                ->scalarNode('service_endpoint_secret')
                    ->info('Enables the internal service endpoint used by the mode B Rust server (e.g. "%env(OXIDIZE_SERVICE_SECRET)%"). Empty = disabled.')
                    ->defaultValue('')
                ->end()
                ->arrayNode('fast_routes')
                    ->info('Rust routes served on the mode A fast path (route names or globs), in addition to #[route(.., fast)].')
                    ->scalarPrototype()->end()
                    ->defaultValue([])
                ->end()
                ->arrayNode('replace')
                    ->info('Symfony routes served by a Rust handler instead of their controller: {php_route_name: rust_handler_name}.')
                    ->useAttributeAsKey('route')
                    ->scalarPrototype()->end()
                    ->defaultValue([])
                ->end()
                ->scalarNode('dbal_connection')
                    ->info('Service id of the Doctrine DBAL Connection used by ctx.dbal() (shared with Doctrine).')
                    ->defaultValue('doctrine.dbal.default_connection')
                ->end()
                ->arrayNode('services')
                    ->info('Service ids reachable from Rust handlers, in addition to #[AsRustService] classes.')
                    ->scalarPrototype()->end()
                    ->defaultValue([])
                ->end()
                ->arrayNode('state_ops')
                    ->info('Built-in state operations Rust may run (families: '.implode(', ', ServiceBridge::STATE_OP_FAMILIES).'). validate, serializer, event (denormalize into any class) and dbal (any SQL) are opt-in.')
                    ->scalarPrototype()
                        ->validate()
                            ->ifNotInArray(ServiceBridge::STATE_OP_FAMILIES)
                            ->thenInvalid('Unknown state operation family %s.')
                        ->end()
                    ->end()
                    ->defaultValue(ServiceBridge::DEFAULT_STATE_OPS)
                ->end()
                ->arrayNode('profiler')
                    ->info('Web profiler panel "Rust" (only where the profiler is enabled): what crossed the PHP <-> Rust boundary.')
                    ->addDefaultsIfNotSet()
                    ->children()
                        ->booleanNode('contents')
                            ->info('Also record argument/result contents (as truncated JSON), not only their sizes. May show personal data in profiles.')
                            ->defaultFalse()
                        ->end()
                        ->integerNode('max_content_bytes')
                            ->info('Cap of each recorded argument/result preview.')
                            ->defaultValue(512)
                            ->min(16)
                        ->end()
                    ->end()
                ->end()
            ->end();
    }

    /** @param array{services: list<string>, state_ops: list<string>, service_endpoint_secret: string, fast_routes: list<string>, replace: array<string, string>, dbal_connection: string, profiler: array{contents: bool, max_content_bytes: int}} $config */
    public function loadExtension(array $config, ContainerConfigurator $container, ContainerBuilder $builder): void
    {
        $builder->setParameter(RustServicesPass::CONFIG_PARAM, $config['services']);
        $builder->setParameter(ProfilerPass::CONTENTS_PARAM, $config['profiler']['contents']);
        $builder->setParameter(ProfilerPass::MAX_CONTENT_PARAM, $config['profiler']['max_content_bytes']);
        $services = $container->services();
        $services->set(RustKernel::class, ExtensionKernel::class);
        $services->set(ServiceBridge::class)
            ->args([
                '$services' => null, // replaced by RustServicesPass
                '$normalizer' => new Reference('serializer', ContainerInterface::NULL_ON_INVALID_REFERENCE),
                '$requests' => new Reference('request_stack', ContainerInterface::NULL_ON_INVALID_REFERENCE),
                '$tokens' => new Reference('security.token_storage', ContainerInterface::NULL_ON_INVALID_REFERENCE),
                '$authorization' => new Reference('security.authorization_checker', ContainerInterface::NULL_ON_INVALID_REFERENCE),
                '$sessionFactory' => new Reference('session.factory', ContainerInterface::NULL_ON_INVALID_REFERENCE),
                '$ops' => tagged_iterator(self::STATE_OPS_TAG),
                '$stateOps' => array_values(array_unique($config['state_ops'])),
            ]);
        $services->set(ValidatorOps::class)
            ->args([
                new Reference('validator', ContainerInterface::NULL_ON_INVALID_REFERENCE),
                new Reference('serializer', ContainerInterface::NULL_ON_INVALID_REFERENCE),
            ])
            ->tag(self::STATE_OPS_TAG);
        $services->set(SerializerOps::class)
            ->args([new Reference('serializer', ContainerInterface::NULL_ON_INVALID_REFERENCE)])
            ->tag(self::STATE_OPS_TAG);
        $services->set(CacheOps::class)
            ->args([null]) // the pool locator, set by CachePoolsPass
            ->tag(self::STATE_OPS_TAG);
        $services->set(EventOps::class)
            ->args([
                new Reference('event_dispatcher', ContainerInterface::NULL_ON_INVALID_REFERENCE),
                new Reference('serializer', ContainerInterface::NULL_ON_INVALID_REFERENCE),
            ])
            ->tag(self::STATE_OPS_TAG);
        $services->set(DbalOps::class)
            ->args([new Reference($config['dbal_connection'], ContainerInterface::NULL_ON_INVALID_REFERENCE)])
            ->tag(self::STATE_OPS_TAG);
        $services->set(TwigOps::class)
            ->args([new Reference('twig', ContainerInterface::NULL_ON_INVALID_REFERENCE)])
            ->tag(self::STATE_OPS_TAG);
        $services->set(RustFunctions::class)
            ->args([new Reference(RustKernel::class), new Reference(ServiceBridge::class)])
            ->public();
        if (class_exists(\Twig\Extension\AbstractExtension::class)) {
            $services->set(RustTwigExtension::class)
                ->args([new Reference(RustKernel::class), new Reference(RustFunctions::class)])
                ->tag('twig.extension');
        }
        $grants = self::rustGrants();
        $services->set(FastRoutesWarmer::class)
            ->args([new Reference('router'), $config['fast_routes'], $config['replace'], $grants])
            ->tag('kernel.cache_warmer');
        if ([] !== $config['replace']) {
            $services->set(ReplaceRoutesListener::class)
                ->args([$config['replace'], $grants])
                ->tag('kernel.event_listener', ['event' => 'kernel.request', 'method' => 'onRequest', 'priority' => 31]);
        }
        // Public handle for hosts that embed PHP (oxidize-embed) and need the bridge directly.
        $services->alias('oxidize.service_bridge', ServiceBridge::class)->public();
        // Removes the internal secret headers right after the request scope listener (4096) read
        // its own, and keeps authenticated internal requests out of the profiler.
        $services->set(InternalHeadersListener::class)
            ->args([$config['service_endpoint_secret'], new Reference('profiler', ContainerInterface::NULL_ON_INVALID_REFERENCE)])
            ->tag('kernel.event_listener', ['event' => 'kernel.request', 'method' => 'onRequest', 'priority' => InternalHeadersListener::PRIORITY]);
        $services->set(AuthorizeListener::class)
            ->args([new Reference(ServiceBridge::class), $config['service_endpoint_secret']])
            ->tag('kernel.event_listener', ['event' => 'kernel.request', 'method' => 'onRequest', 'priority' => 7]);
        // Mode B: the access_control rules, so the Rust server knows which native
        // requests must pass the firewall first (php-fpm: AccessMapListener; embedded: in-process).
        $services->set(AccessMapExporter::class)
            ->args([new Reference('security.access_map', ContainerInterface::NULL_ON_INVALID_REFERENCE)]);
        $services->alias('oxidize.access_map', AccessMapExporter::class)->public();
        if ('' !== $config['service_endpoint_secret']) {
            $services->set(AccessMapListener::class)
                ->args([new Reference(AccessMapExporter::class), $config['service_endpoint_secret']])
                ->tag('kernel.event_listener', ['event' => 'kernel.request', 'method' => 'onRequest', 'priority' => 4095]);
            // Mode B over php-fpm: request scopes (the Rust server holds one request open).
            $services->set(FpmScopeListener::class)
                ->args([new Reference(ServiceBridge::class), $config['service_endpoint_secret']])
                ->tag('kernel.event_listener', ['event' => 'kernel.request', 'method' => 'onRequest', 'priority' => 4096])
                ->tag('kernel.event_listener', ['event' => 'kernel.response', 'method' => 'onResponse', 'priority' => -2048])
                ->tag('kernel.event_listener', ['event' => 'kernel.terminate', 'method' => 'onTerminate', 'priority' => -2048]);
            // Session id regeneration (migrate(), login) after the scope sent its headers.
            $services->set(ScopeSessionStorageFactory::class)
                ->decorate('session.storage.factory', null, 0, ContainerInterface::IGNORE_ON_INVALID_REFERENCE)
                ->args([new Reference('.inner')]);
        }
        $services->set(RequestPacker::class)
            ->args([new Reference('security.token_storage', ContainerInterface::NULL_ON_INVALID_REFERENCE)]);
        $services->set(ServiceEndpointController::class)
            ->args([
                new Reference(ServiceBridge::class),
                $config['service_endpoint_secret'],
                new Reference('kernel'),
                new Reference('services_resetter', ContainerInterface::NULL_ON_INVALID_REFERENCE),
            ])
            ->public()
            ->tag('controller.service_arguments');
        $services->set(RustRouteLoader::class)
            ->args([new Reference(RustKernel::class), '%kernel.environment%', '' !== $config['service_endpoint_secret']])
            ->tag('routing.loader');
        $services->set(RustController::class)
            ->args([
                new Reference(RustKernel::class),
                new Reference(ServiceBridge::class),
                new Reference(RequestPacker::class),
                new Reference('security.authorization_checker', ContainerInterface::NULL_ON_INVALID_REFERENCE),
            ])
            ->public()
            ->tag('controller.service_arguments');

        $builder->registerAttributeForAutoconfiguration(
            AsRustService::class,
            static function (ChildDefinition $definition, AsRustService $attribute): void {
                $definition->addTag(RustServicesPass::TAG, null === $attribute->id ? [] : ['id' => $attribute->id]);
            },
        );
    }

    /** @return array<string, list<string>> Rust handler => is_granted (read at container build) */
    private static function rustGrants(): array
    {
        $kernel = new ExtensionKernel();
        if (!$kernel->isLoaded()) {
            return [];
        }
        $grants = [];
        foreach ($kernel->routes() as $r) {
            $grants[$r['name']] = $r['is_granted'];
        }

        return $grants;
    }

    public function boot(): void
    {
        // Mode A: the extension must speak this bundle's protocol (throws in debug, logs otherwise).
        Protocol::checkExtension((bool) $this->container?->getParameter('kernel.debug'));
        self::useProjectForSharedStore((string) $this->container?->getParameter('kernel.project_dir'));
    }

    /**
     * The shared store's default segment is per project (`/oxidize-<hash>`, see
     * oxidize::shared::default_name): every process of the app (php-fpm,
     * console, workers, the mode B server) derives the same name from it.
     */
    public static function useProjectForSharedStore(string $projectDir): void
    {
        if ('' !== $projectDir && class_exists(\Oxidize\Shared::class, false) && method_exists(\Oxidize\Shared::class, 'useProjectDir')) {
            \Oxidize\Shared::useProjectDir($projectDir);
        }
    }

    public function build(ContainerBuilder $container): void
    {
        // Rebuild the container in debug mode when the Rust registry changes.
        $container->addResource(new RustRegistryResource());
        $container->addCompilerPass(new RustServicesPass());
        // After FrameworkBundle's CachePoolPass (before optimization, priority 32).
        $container->addCompilerPass(new CachePoolsPass(), PassConfig::TYPE_BEFORE_OPTIMIZATION, -10);
        // Before FrameworkBundle's MessengerPass (same type, priority 0).
        $container->addCompilerPass(new MessengerHandlersPass(), PassConfig::TYPE_BEFORE_OPTIMIZATION, 10);
        $container->addCompilerPass(new ListenersPass(), PassConfig::TYPE_BEFORE_OPTIMIZATION, 10);
        // Before AddConsoleCommandPass (before removing).
        $container->addCompilerPass(new CommandsPass(), PassConfig::TYPE_BEFORE_OPTIMIZATION, 10);
        // Before autowiring (ResolveClassPass/AutowirePass), so the interface alias wins.
        $container->addCompilerPass(new RustServiceAdaptersPass(), PassConfig::TYPE_BEFORE_OPTIMIZATION, 100);
        // Before FrameworkBundle's ProfilerPass (same type, priority 0); no-op without the profiler.
        $container->addCompilerPass(new ProfilerPass(), PassConfig::TYPE_BEFORE_OPTIMIZATION, 10);
    }
}
