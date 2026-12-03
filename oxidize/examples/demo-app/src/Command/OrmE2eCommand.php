<?php

namespace App\Command;

use App\Entity\Address;
use App\Entity\Customer;
use App\Entity\Order;
use App\Entity\OrderItem;
use App\Entity\Profile;
use App\Entity\Tag;
use App\Enum\OrderStatus;
use App\Enum\Priority;
use Doctrine\ORM\EntityManagerInterface;
use Symfony\Component\Console\Attribute\AsCommand;
use Symfony\Component\Console\Command\Command;
use Symfony\Component\Console\Input\InputArgument;
use Symfony\Component\Console\Input\InputInterface;
use Symfony\Component\Console\Output\OutputInterface;
use Symfony\Component\Uid\Uuid;

/**
 * The PHP half of the weld-orm interop E2E (weld/examples/orm-demo/e2e.sh):
 *   seed         create entities with associations through Doctrine
 *   dump FILE    write every row as Doctrine reads it, in the canonical JSON that
 *                the Rust side (`orm-e2e dump`) writes too
 *   php-mutate   change rows the Rust side created
 */
#[AsCommand(name: 'app:orm-e2e', description: 'weld-orm interop E2E steps (seed, dump, php-mutate)')]
final class OrmE2eCommand extends Command
{
    public function __construct(private readonly EntityManagerInterface $em)
    {
        parent::__construct();
    }

    protected function configure(): void
    {
        $this->addArgument('step', InputArgument::REQUIRED)->addArgument('file', InputArgument::OPTIONAL);
    }

    protected function execute(InputInterface $input, OutputInterface $output): int
    {
        match ($input->getArgument('step')) {
            'seed' => $this->seed(),
            'dump' => file_put_contents($input->getArgument('file'), json_encode($this->dump(), \JSON_PRETTY_PRINT | \JSON_UNESCAPED_SLASHES | \JSON_UNESCAPED_UNICODE | \JSON_PRESERVE_ZERO_FRACTION | \JSON_THROW_ON_ERROR)),
            'php-mutate' => $this->mutate(),
        };
        $output->writeln('ok '.$input->getArgument('step'));

        return Command::SUCCESS;
    }

    private function seed(): void
    {
        $alice = new Customer();
        $alice->email = 'alice@example.com';
        $alice->createdAt = new \DateTimeImmutable('2026-01-15 08:30:00');
        $alice->address = new Address('Długa 5', 'Kraków', '31-147');
        $bob = new Customer();
        $bob->email = 'bob@example.com';
        $bob->createdAt = new \DateTimeImmutable('2025-12-31 23:59:59');
        $bob->address = new Address('Main St 1', 'Springfield', null);

        $profile = new Profile();
        $profile->customer = $alice;
        $profile->birthday = new \DateTimeImmutable('1990-02-28');
        $profile->externalId = '0f8fad5b-d9cb-469f-a165-70867728950e';
        $profile->opensAt = new \DateTimeImmutable('09:15:00');

        $red = new Tag();
        $red->name = 'red';
        $blue = new Tag();
        $blue->name = 'blue';

        $o1 = new Order();
        $o1->number = 'PHP-1';
        $o1->status = OrderStatus::Paid;
        $o1->priority = Priority::High;
        $o1->total = '12345678.90';
        $o1->placedAt = new \DateTimeImmutable('2026-03-29 01:30:00', new \DateTimeZone('+02:00'));
        $o1->meta = ['source' => 'web', 'nested' => ['a' => 1, 'ratio' => 0.5, 'list' => [1, 2, 3]], 'unicode' => 'zażółć'];
        $o1->labels = ['urgent', 'gift'];
        $o1->note = "multi\nline";
        $o1->customer = $alice;
        $o1->tags->add($red);
        $o1->tags->add($blue);

        $o2 = new Order();
        $o2->number = 'PHP-2';
        $o2->status = OrderStatus::New;
        $o2->total = '20.00';
        $o2->placedAt = new \DateTimeImmutable('2026-01-01 00:00:00', new \DateTimeZone('UTC'));
        $o2->customer = $bob;
        $o2->tags->add($red);

        foreach ([[$o1, 'pen', 3, 0.15, 9_000_000_001, true], [$o1, 'ink', 1, null, 7, false], [$o2, 'paper', 500, 0.0, 1, false]] as [$o, $product, $qty, $discount, $stock, $gift]) {
            $item = new OrderItem();
            $item->order = $o;
            $item->product = $product;
            $item->quantity = $qty;
            $item->discount = $discount;
            $item->stockRef = $stock;
            $item->gift = $gift;
            $this->em->persist($item);
        }
        foreach ([$alice, $bob, $profile, $red, $blue, $o1, $o2] as $e) {
            $this->em->persist($e);
        }
        $this->em->flush();
    }

    private function mutate(): void
    {
        $repo = $this->em->getRepository(Order::class);
        $order = $repo->findOneBy(['number' => 'RUST-1']) ?? throw new \RuntimeException('RUST-1 not found');
        $order->status = OrderStatus::Shipped;
        $order->total = '0.01';
        $order->meta = ['php' => true];
        $tag = $this->em->getRepository(Tag::class)->findOneBy(['name' => 'rust']) ?? throw new \RuntimeException('tag rust not found');
        $order->tags->removeElement($tag);
        $this->em->flush();
    }

    private static function dec(?string $v): ?string
    {
        if ($v === null) {
            return null;
        }

        return str_contains($v, '.') ? rtrim(rtrim($v, '0'), '.') : $v;
    }

    private function dump(): array
    {
        $this->em->clear();
        $utc = new \DateTimeZone('UTC');
        $out = ['customers' => [], 'orders' => [], 'items' => [], 'tags' => [], 'profiles' => []];
        foreach ($this->em->getRepository(Customer::class)->findBy([], ['id' => 'ASC']) as $c) {
            $out['customers'][] = [
                'id' => $c->id,
                'email' => $c->email,
                'created_at' => $c->createdAt->format('Y-m-d H:i:s'),
                'address' => ['street' => $c->address->street, 'city' => $c->address->city, 'zip' => $c->address->zip],
                'order_numbers' => array_values(array_map(fn (Order $o) => $o->number, $c->orders->toArray())),
                'profile_id' => $c->profile?->id,
            ];
        }
        foreach ($this->em->getRepository(Order::class)->findBy([], ['id' => 'ASC']) as $o) {
            $items = array_map(fn (OrderItem $i) => $i->id, $o->items->toArray());
            sort($items);
            $tags = array_map(fn (Tag $t) => $t->name, $o->tags->toArray());
            sort($tags);
            $out['orders'][] = [
                'id' => $o->id,
                'number' => $o->number,
                'status' => $o->status->value,
                'priority' => $o->priority?->value,
                'total' => self::dec($o->total),
                'placed_at' => $o->placedAt->setTimezone($utc)->format('Y-m-d\TH:i:sP'),
                'meta' => $o->meta,
                'labels' => array_values($o->labels),
                'note' => $o->note,
                'updated_at' => $o->updatedAt?->format('Y-m-d H:i:s'),
                'customer_id' => $o->customer->id,
                'customer_email' => $o->customer->email,
                'item_ids' => $items,
                'tag_names' => $tags,
            ];
        }
        foreach ($this->em->getRepository(OrderItem::class)->findBy([], ['id' => 'ASC']) as $i) {
            $out['items'][] = [
                'id' => $i->id,
                'order_id' => $i->order->id,
                'product' => $i->product,
                'quantity' => $i->quantity,
                'discount' => $i->discount,
                'stock_ref' => (int) $i->stockRef,
                'gift' => $i->gift,
            ];
        }
        $tags = $this->em->getRepository(Tag::class)->findAll();
        usort($tags, fn (Tag $a, Tag $b) => strcmp($a->name, $b->name));
        foreach ($tags as $t) {
            $numbers = array_map(fn (Order $o) => $o->number, $t->orders->toArray());
            sort($numbers);
            $out['tags'][] = ['id' => $t->id->toRfc4122(), 'name' => $t->name, 'order_numbers' => $numbers];
        }
        foreach ($this->em->getRepository(Profile::class)->findBy([], ['id' => 'ASC']) as $p) {
            $out['profiles'][] = [
                'id' => $p->id,
                'customer_id' => $p->customer->id,
                'birthday' => $p->birthday?->format('Y-m-d'),
                'external_id' => $p->externalId,
                'opens_at' => $p->opensAt?->format('H:i:s'),
            ];
        }

        return $out;
    }
}
