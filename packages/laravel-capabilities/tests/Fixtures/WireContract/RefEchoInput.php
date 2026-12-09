<?php

declare(strict_types=1);

namespace Rawphp\Capabilities\Tests\Fixtures\WireContract;

use Rawphp\Capabilities\Attributes\Field;
use Rawphp\Capabilities\Support\CapabilityData;

/**
 * contract/wire/v1 reference catalog: input of ref-echo, ref-forbidden, ref-domain-error, ref-bad-output.
 */
final class RefEchoInput extends CapabilityData
{
    public function __construct(
        #[Field(maxLength: 200)]
        public string $message,
    ) {}
}
