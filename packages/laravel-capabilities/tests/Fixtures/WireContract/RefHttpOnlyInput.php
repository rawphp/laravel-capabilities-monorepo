<?php

declare(strict_types=1);

namespace Rawphp\Capabilities\Tests\Fixtures\WireContract;

use Rawphp\Capabilities\Attributes\Field;
use Rawphp\Capabilities\Support\CapabilityData;

/**
 * contract/wire/v1 reference catalog: ref-http-only's input.
 */
final class RefHttpOnlyInput extends CapabilityData
{
    public function __construct(
        #[Field(minLength: 1, maxLength: 40)]
        public string $name,
    ) {}
}
