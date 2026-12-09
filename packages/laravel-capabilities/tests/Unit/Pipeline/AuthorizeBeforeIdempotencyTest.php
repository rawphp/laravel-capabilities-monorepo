<?php

declare(strict_types=1);

// Authorize runs before the idempotency lookup and claim (D-005): a denied caller never
// receives a stored replay and never claims, stores or consumes an Idempotency-Key.

use Rawphp\Capabilities\Contracts\IdempotencyStore;
use Rawphp\Capabilities\Pipeline\PipelineStages;
use Rawphp\Capabilities\Tests\Fixtures\PipelineHelpers;

/**
 * Records every store call and delegates to the real in-memory store.
 */
function idempotencySpy(IdempotencyStore $inner): object
{
    return new class($inner) implements IdempotencyStore
    {
        /** @var list<string> */
        public array $calls = [];

        /** @var list<array<string, mixed>> */
        public array $claims = [];

        public function __construct(public readonly IdempotencyStore $inner) {}

        public function find(?string $tenantId, string $actorType, string $actorId, string $capabilityName, string $key): ?array
        {
            $this->calls[] = 'find';

            return $this->inner->find($tenantId, $actorType, $actorId, $capabilityName, $key);
        }

        public function put(array $record): array
        {
            $this->calls[] = 'put';

            return $this->inner->put($record);
        }

        public function claim(array $record): bool
        {
            $this->calls[] = 'claim';
            $this->claims[] = $record;

            return $this->inner->claim($record);
        }

        public function update(?string $tenantId, string $actorType, string $actorId, string $capabilityName, string $key, array $attributes): ?array
        {
            $this->calls[] = 'update';

            return $this->inner->update($tenantId, $actorType, $actorId, $capabilityName, $key, $attributes);
        }
    };
}

/**
 * The stored row for the first claim the spy saw, read straight from the wrapped store.
 *
 * @return array<string, mixed>|null
 */
function idempotencyRow(object $spy, string $key): ?array
{
    $claim = $spy->claims[0] ?? null;
    if ($claim === null) {
        return null;
    }

    return $spy->inner->find(
        $claim['tenant_id'] ?? null,
        (string) $claim['actor_type'],
        (string) $claim['actor_id'],
        (string) $claim['capability_name'],
        $key,
    );
}

/**
 * @return array{0: array<string, mixed>, 1: Closure(): object}
 */
function authorizeFirstHarness(bool &$allow): array
{
    $spy = null;
    $h = PipelineHelpers::harness([
        'authorize_cb' => function () use (&$allow) {
            return $allow;
        },
        'idempotency_store_wrap' => function (IdempotencyStore $store) use (&$spy) {
            return $spy = idempotencySpy($store);
        },
    ]);

    return [$h, fn () => $spy];
}

it('happy: authorize is listed directly after resolve_scope and before idempotency_lookup [PIPE-001 / D-005]', function () {
    $order = PipelineStages::ordered();
    $scope = array_search(PipelineStages::RESOLVE_SCOPE, $order, true);

    expect($order[$scope + 1])->toBe(PipelineStages::AUTHORIZE)
        ->and($order[$scope + 2])->toBe(PipelineStages::IDEMPOTENCY_LOOKUP);
});

it('fail: a revoked caller resending a completed key gets forbidden, not the stored replay [D-005]', function () {
    $allow = true;
    [$h, $spy] = authorizeFirstHarness($allow);
    $options = PipelineHelpers::options('http', ['idempotency_key' => 'k1']);

    $first = $h['registry']->invoke($h['name'], PipelineHelpers::validInput(), $options);
    $rowBefore = idempotencyRow($spy(), 'k1');
    $callsBefore = $spy()->calls;

    $allow = false;
    $second = $h['registry']->invoke($h['name'], PipelineHelpers::validInput(), $options);

    expect($first->isOk())->toBeTrue()
        ->and($rowBefore)->not->toBeNull()
        ->and($rowBefore['status'])->toBe('completed')
        ->and($second->isOk())->toBeFalse()
        ->and($second->errorCode())->toBe('forbidden')
        ->and($second->error['http_status'])->toBe(403)
        ->and($second->meta['idempotent_replay'] ?? false)->toBeFalse()
        ->and(idempotencyRow($spy(), 'k1'))->toBe($rowBefore)
        ->and($spy()->calls)->toBe($callsBefore)
        ->and($h['runCount']->value)->toBe(1);
});

it('fail: a denied invoke leaves no idempotency row, so the key still runs once after access is granted [D-005]', function () {
    $allow = false;
    [$h, $spy] = authorizeFirstHarness($allow);
    $options = PipelineHelpers::options('http', ['idempotency_key' => 'k2']);

    $denied = $h['registry']->invoke($h['name'], PipelineHelpers::validInput(), $options);

    expect($denied->errorCode())->toBe('forbidden')
        ->and($spy()->calls)->toBe([])
        ->and($h['runCount']->value)->toBe(0);

    $allow = true;
    $granted = $h['registry']->invoke($h['name'], PipelineHelpers::validInput(), $options);

    expect($granted->isOk())->toBeTrue()
        ->and($granted->meta['idempotent_replay'] ?? false)->toBeFalse()
        ->and($h['runCount']->value)->toBe(1)
        ->and(idempotencyRow($spy(), 'k2')['status'])->toBe('completed');
});

it('fail: a denied invoke never calls lookup, claim or storeResult on the store [D-005]', function () {
    $allow = false;
    [$h, $spy] = authorizeFirstHarness($allow);

    $result = $h['registry']->invoke(
        $h['name'],
        PipelineHelpers::validInput(),
        PipelineHelpers::options('http', ['idempotency_key' => 'k3']),
    );

    expect($result->errorCode())->toBe('forbidden')
        ->and($spy()->calls)->toBe([])
        ->and($h['registry']->lastStages())->toContain(PipelineStages::AUTHORIZE)
        ->and($h['registry']->lastStages())->not->toContain(PipelineStages::IDEMPOTENCY_LOOKUP);
});

it('fail: an approved run denied at authorize settles its pending_approval row, so a retry replays forbidden [D-005 §11 / D-006]', function () {
    $allow = true;
    [$h, $spy] = authorizeFirstHarness($allow);
    $options = PipelineHelpers::options('http', ['idempotency_key' => 'k5', 'needs_approval' => true]);
    $approver = PipelineHelpers::userActor(7);
    $approver->tenant_id = 't-1';

    $pending = $h['registry']->invoke($h['name'], PipelineHelpers::validInput(), $options);
    $rowPending = $spy()->inner->find('t-1', 'user', '7', $h['name'], 'k5');

    $allow = false;
    $accepted = $h['registry']->approvals()->accept((string) $pending->approvalId(), $approver);
    $row = $spy()->inner->find('t-1', 'user', '7', $h['name'], 'k5');

    $allow = true;
    $retry = $h['registry']->invoke($h['name'], PipelineHelpers::validInput(), $options);

    expect($pending->isApprovalRequired())->toBeTrue()
        ->and($rowPending['status'])->toBe('pending_approval')
        ->and($accepted->errorCode())->toBe('forbidden')
        ->and($row['status'])->toBe('failed')
        ->and($row['approval_id'])->toBe($pending->approvalId())
        ->and($row['request_hash'])->toBe($rowPending['request_hash'])
        ->and($row['result_json']['error']['code'])->toBe('forbidden')
        ->and($retry->errorCode())->toBe('forbidden')
        ->and($retry->meta['idempotent_replay'] ?? false)->toBeTrue()
        ->and($h['runCount']->value)->toBe(0);
});

it('edge: a denied live invoke never settles a pending_approval row it does not own [D-005 / D-006]', function () {
    $allow = true;
    [$h, $spy] = authorizeFirstHarness($allow);
    $options = PipelineHelpers::options('http', ['idempotency_key' => 'k6', 'needs_approval' => true]);

    $h['registry']->invoke($h['name'], PipelineHelpers::validInput(), $options);
    $rowPending = $spy()->inner->find('t-1', 'user', '7', $h['name'], 'k6');

    $allow = false;
    $denied = $h['registry']->invoke($h['name'], PipelineHelpers::validInput(), $options);
    $forged = $h['registry']->invoke($h['name'], PipelineHelpers::validInput(), $options + ['executing_approval_id' => 'not-this-approval']);

    expect($denied->errorCode())->toBe('forbidden')
        ->and($forged->errorCode())->toBe('forbidden')
        ->and($spy()->inner->find('t-1', 'user', '7', $h['name'], 'k6'))->toBe($rowPending);
});

it('happy: the audit row of a denied invoke still carries the Idempotency-Key it was sent with [D-005 / D-010]', function () {
    $allow = false;
    [$h, $spy] = authorizeFirstHarness($allow);

    $h['registry']->invoke(
        $h['name'],
        PipelineHelpers::validInput(),
        PipelineHelpers::options('http', ['idempotency_key' => 'k7']),
    );
    $entries = $h['fakes']->audit->all();
    $deny = end($entries);

    expect($deny)->not->toBeFalse()
        ->and($deny['result']['code'])->toBe('forbidden')
        ->and($deny['idempotency_key'])->toBe('k7')
        ->and($deny['idempotency'])->toBe('k7')
        ->and($spy()->calls)->toBe([]);
});

it('edge: an approved run that settled its row is never overwritten by a later denied execution of that approval [D-005 §11]', function () {
    $allow = true;
    [$h, $spy] = authorizeFirstHarness($allow);
    $options = PipelineHelpers::options('http', ['idempotency_key' => 'k8', 'needs_approval' => true]);
    $approver = PipelineHelpers::userActor(7);
    $approver->tenant_id = 't-1';

    $pending = $h['registry']->invoke($h['name'], PipelineHelpers::validInput(), $options);
    $h['registry']->approvals()->accept((string) $pending->approvalId(), $approver);
    $completed = $spy()->inner->find('t-1', 'user', '7', $h['name'], 'k8');

    $allow = false;
    $again = $h['registry']->executeApproval($h['fakes']->approvals->find((string) $pending->approvalId()));

    expect($completed['status'])->toBe('completed')
        ->and($completed['approval_id'])->toBe($pending->approvalId())
        ->and($again->errorCode())->toBe('forbidden')
        ->and($spy()->inner->find('t-1', 'user', '7', $h['name'], 'k8'))->toBe($completed)
        ->and($h['runCount']->value)->toBe(1);
});

it('fail: an approved run whose authorize throws settles its pending_approval row as internal [D-005 §11 / L-009]', function () {
    $throw = false;
    $spy = null;
    $h = PipelineHelpers::harness([
        'authorize_cb' => function () use (&$throw) {
            if ($throw) {
                throw new RuntimeException('policy store down');
            }

            return true;
        },
        'idempotency_store_wrap' => function (IdempotencyStore $store) use (&$spy) {
            return $spy = idempotencySpy($store);
        },
    ]);
    $options = PipelineHelpers::options('http', ['idempotency_key' => 'k9', 'needs_approval' => true]);
    $approver = PipelineHelpers::userActor(7);
    $approver->tenant_id = 't-1';

    $pending = $h['registry']->invoke($h['name'], PipelineHelpers::validInput(), $options);
    $throw = true;
    $accepted = $h['registry']->approvals()->accept((string) $pending->approvalId(), $approver);
    $row = $spy->inner->find('t-1', 'user', '7', $h['name'], 'k9');

    expect($accepted->errorCode())->toBe('internal')
        ->and($row['status'])->toBe('failed')
        ->and($row['result_json']['error']['code'])->toBe('internal')
        ->and($h['runCount']->value)->toBe(0);
});

it('edge: a denied invoke sent with a malformed Idempotency-Key writes no key to its audit row [D-005 / D-010]', function () {
    $allow = false;
    [$h, $spy] = authorizeFirstHarness($allow);

    $h['registry']->invoke(
        $h['name'],
        PipelineHelpers::validInput(),
        PipelineHelpers::options('http', ['idempotency_key' => "bad key\nforged: line"]),
    );
    $entries = $h['fakes']->audit->all();
    $deny = end($entries);

    expect($deny['result']['code'])->toBe('forbidden')
        ->and($deny['idempotency_key'])->toBeNull()
        ->and($deny['idempotency'])->toBeNull()
        ->and($spy()->calls)->toBe([]);
});

it('happy: an allowed caller resending the same key still gets the stored result, and the replay is rate limited [D-005 / D-013]', function () {
    $allow = true;
    [$h, $spy] = authorizeFirstHarness($allow);
    $options = PipelineHelpers::options('http', ['idempotency_key' => 'k4']);

    $first = $h['registry']->invoke($h['name'], PipelineHelpers::validInput(), $options);
    $second = $h['registry']->invoke($h['name'], PipelineHelpers::validInput(), $options);

    expect($first->isOk())->toBeTrue()
        ->and($second->isOk())->toBeTrue()
        ->and($second->meta['idempotent_replay'])->toBeTrue()
        ->and($h['runCount']->value)->toBe(1)
        ->and($h['registry']->lastStages())->toContain(PipelineStages::AUTHORIZE)
        ->and($h['registry']->lastStages())->toContain(PipelineStages::RATE_LIMIT);
});
