<?php

namespace Rawphp\Capabilities\Pipeline;

use Rawphp\Capabilities\Registry\CapabilityDefinition;
use Rawphp\Capabilities\Support\CapabilityContext;
use Rawphp\Capabilities\Support\CapabilityData;
use Rawphp\Capabilities\Support\CapabilityResult;

/**
 * Mutable state carried through the registry invoke pipeline.
 */
final class InvokeState
{
    /** @var list<string> */
    public array $stages = [];

    public mixed $input = null;

    public mixed $output = null;

    public ?CapabilityResult $result = null;

    public ?CapabilityContext $context = null;

    public ?string $idempotencyKey = null;

    /**
     * The Idempotency-Key this request was sent with (or derived from its input), resolved
     * before authorize. Audit and the approval-row settle read it; it never claims or writes
     * a key on its own, unlike {@see $idempotencyKey}, which is set only by the lookup (D-005).
     */
    public ?string $requestedIdempotencyKey = null;

    public ?string $requestHash = null;

    public bool $idempotentReplay = false;

    public bool $runCalled = false;

    public int $runCount = 0;

    public bool $domainSideEffect = false;

    /** Strict wrap_run left the connection transaction open through audit (D-010). */
    public bool $wrapHeld = false;

    public ?string $approvalId = null;

    /** Surface the invoke was gated on; differs from caller after an HTTP downgrade (D-022). */
    public ?string $surface = null;

    /** Class handler (D-017), resolved once per invoke and shared by authorize / needsApproval / run. */
    public ?object $handler = null;

    /**
     * @param  array<string, mixed>  $rawInput
     * @param  array<string, mixed>  $options
     */
    public function __construct(
        public readonly CapabilityDefinition $definition,
        public readonly array $rawInput,
        public readonly string $caller,
        public readonly array $options = [],
        public readonly ?string $requestId = null,
    ) {}

    /**
     * Coerced input for the fields the client sent. toArray() also carries omitted
     * optionals as null, and Laravel rules such as exists would run on those (D-004).
     *
     * @return array<string, mixed>
     */
    public function sentInput(): array
    {
        return $this->input instanceof CapabilityData
            ? array_intersect_key($this->input->toArray(), $this->rawInput)
            : $this->rawInput;
    }

    public function mark(string $stage): void
    {
        $this->stages[] = $stage;
    }

    public function hasStage(string $stage): bool
    {
        return in_array($stage, $this->stages, true);
    }

    public function stageIndex(string $stage): ?int
    {
        $idx = array_search($stage, $this->stages, true);

        return $idx === false ? null : (int) $idx;
    }
}
