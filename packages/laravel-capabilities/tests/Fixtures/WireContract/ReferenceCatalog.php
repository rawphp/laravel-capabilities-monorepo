<?php

declare(strict_types=1);

namespace Rawphp\Capabilities\Tests\Fixtures\WireContract;

use Rawphp\Capabilities\Capability;
use Rawphp\Capabilities\Registry\CapabilityRegistry;
use Rawphp\Capabilities\Support\InMemoryApprovalStore;
use Rawphp\Capabilities\Support\InMemoryAuditWriter;
use Rawphp\Capabilities\Support\InMemoryIdempotencyStore;
use Rawphp\Capabilities\Support\InMemoryRateLimiter;
use Rawphp\Capabilities\Support\StubAuthorizer;
use Rawphp\Capabilities\Support\SystemClock;
use RuntimeException;

/**
 * The six reference capabilities of contract/wire/v1 (reference-catalog.md), registered on
 * a real {@see CapabilityRegistry} (and so the real InvokePipeline) with in-memory stores.
 * Test code only: the reference catalog never lives in src/.
 *
 * State shared by the steps of one case: a run counter per capability, and a deny set that
 * switches a capability's own authorize to deny while the caller's token stays valid.
 */
final class ReferenceCatalog
{
    public const NAMES = ['ref-echo', 'ref-create', 'ref-http-only', 'ref-forbidden', 'ref-domain-error', 'ref-bad-output'];

    /** @var array<string, int> */
    public array $runs;

    /** @var array<string, true> */
    private array $denied = [];

    public readonly CapabilityRegistry $registry;

    public function __construct()
    {
        $clock = new SystemClock;
        $this->registry = new CapabilityRegistry(
            globallyEnabledSurfaces: [
                'agent' => false,
                'mcp' => false,
                'http' => true,
                'cli' => true,
                'job' => false,
                'artisan' => false,
                'messaging' => false,
            ],
            authorizer: StubAuthorizer::allow(),
            approvalStore: new InMemoryApprovalStore($clock),
            idempotencyStore: new InMemoryIdempotencyStore($clock),
            auditWriter: new InMemoryAuditWriter($clock),
            rateLimiter: new InMemoryRateLimiter,
        );
        $this->runs = array_fill_keys(self::NAMES, 0);
        $this->register();
    }

    /**
     * Switch a capability's own authorize to deny; the caller's token is untouched.
     */
    public function deny(string $name): void
    {
        $this->denied[$name] = true;
    }

    private function allowed(string $name): bool
    {
        return ! isset($this->denied[$name]);
    }

    private function register(): void
    {
        Capability::define('ref-echo')
            ->description('Reference: read-only, returns its input.')
            ->surfaces(['http', 'cli'])
            ->readOnly()
            ->input(RefEchoInput::class)
            ->output(RefEchoOutput::class)
            ->authorize(fn (): bool => $this->allowed('ref-echo'))
            ->run(function (RefEchoInput $in): RefEchoOutput {
                $this->runs['ref-echo']++;

                return new RefEchoOutput(message: $in->message);
            })
            ->register($this->registry);

        Capability::define('ref-create')
            ->description('Reference: mutating, returns a counter that increments per run.')
            ->surfaces(['http', 'cli'])
            ->input(RefCreateInput::class)
            ->output(RefCountOutput::class)
            ->idempotent('optional')
            ->authorize(fn (): bool => $this->allowed('ref-create'))
            ->run(fn (): RefCountOutput => new RefCountOutput(count: ++$this->runs['ref-create']))
            ->register($this->registry);

        Capability::define('ref-http-only')
            ->description('Reference: mutating, http surface only.')
            ->surfaces(['http'])
            ->input(RefHttpOnlyInput::class)
            ->output(RefCountOutput::class)
            ->idempotent('optional')
            ->authorize(fn (): bool => $this->allowed('ref-http-only'))
            ->run(fn (): RefCountOutput => new RefCountOutput(count: ++$this->runs['ref-http-only']))
            ->register($this->registry);

        Capability::define('ref-forbidden')
            ->description('Reference: authorize always denies.')
            ->surfaces(['http', 'cli'])
            ->input(RefEchoInput::class)
            ->output(RefCountOutput::class)
            ->idempotent('optional')
            ->authorize(fn (): bool => false)
            ->run(fn (): RefCountOutput => new RefCountOutput(count: ++$this->runs['ref-forbidden']))
            ->register($this->registry);

        Capability::define('ref-domain-error')
            ->description('Reference: run returns domain_error.')
            ->surfaces(['http', 'cli'])
            ->input(RefEchoInput::class)
            ->output(RefCountOutput::class)
            ->idempotent('optional')
            ->authorize(fn (): bool => $this->allowed('ref-domain-error'))
            ->run(function (): RefCountOutput {
                $this->runs['ref-domain-error']++;

                throw new RuntimeException('Reference domain error.');
            })
            ->register($this->registry);

        Capability::define('ref-bad-output')
            ->description('Reference: run returns output that fails its output schema.')
            ->surfaces(['http', 'cli'])
            ->input(RefEchoInput::class)
            ->output(RefCountOutput::class)
            ->idempotent('optional')
            ->authorize(fn (): bool => $this->allowed('ref-bad-output'))
            ->run(function (): array {
                $this->runs['ref-bad-output']++;

                return ['count' => 'not-a-number'];
            })
            ->register($this->registry);
    }
}
