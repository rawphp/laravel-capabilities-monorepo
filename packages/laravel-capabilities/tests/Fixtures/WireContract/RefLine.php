<?php

declare(strict_types=1);

namespace Rawphp\Capabilities\Tests\Fixtures\WireContract;

use Rawphp\Capabilities\Attributes\Field;
use Rawphp\Capabilities\Support\CapabilityData;

/**
 * contract/wire/v1 reference catalog: one item of ref-create's `lines` list.
 */
final class RefLine extends CapabilityData
{
    public function __construct(
        public string $sku,
        #[Field(minimum: 1)]
        public int $amount,
    ) {}
}
