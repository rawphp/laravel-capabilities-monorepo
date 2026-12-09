<?php

declare(strict_types=1);

namespace Rawphp\Capabilities\Tests\Fixtures\WireContract;

use Rawphp\Capabilities\Attributes\Field;
use Rawphp\Capabilities\Support\CapabilityData;

/**
 * contract/wire/v1 reference catalog: the nested object in ref-create's input.
 */
final class RefAddress extends CapabilityData
{
    public function __construct(
        #[Field(minLength: 1, maxLength: 80)]
        public string $city,
        public string $postcode,
    ) {}
}
