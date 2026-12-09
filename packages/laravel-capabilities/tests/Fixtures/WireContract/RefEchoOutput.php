<?php

declare(strict_types=1);

namespace Rawphp\Capabilities\Tests\Fixtures\WireContract;

use Rawphp\Capabilities\Support\CapabilityData;

/**
 * contract/wire/v1 reference catalog: output of ref-echo.
 */
final class RefEchoOutput extends CapabilityData
{
    public function __construct(
        public string $message,
    ) {}
}
