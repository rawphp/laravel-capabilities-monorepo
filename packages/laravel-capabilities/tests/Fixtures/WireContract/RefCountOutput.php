<?php

declare(strict_types=1);

namespace Rawphp\Capabilities\Tests\Fixtures\WireContract;

use Rawphp\Capabilities\Support\CapabilityData;

/**
 * contract/wire/v1 reference catalog: the `{count}` output of the mutating capabilities.
 */
final class RefCountOutput extends CapabilityData
{
    public function __construct(
        public int $count,
    ) {}
}
