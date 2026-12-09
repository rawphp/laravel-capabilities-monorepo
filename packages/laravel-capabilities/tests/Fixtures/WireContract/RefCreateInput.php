<?php

declare(strict_types=1);

namespace Rawphp\Capabilities\Tests\Fixtures\WireContract;

use Rawphp\Capabilities\Attributes\Field;
use Rawphp\Capabilities\Support\CapabilityData;

/**
 * contract/wire/v1 reference catalog: ref-create's typed input. A required int, a bounded
 * string, a nullable string, a nested object, a list and a `format: uuid` string.
 */
final class RefCreateInput extends CapabilityData
{
    /**
     * @param  list<RefLine>  $lines
     */
    public function __construct(
        #[Field(minimum: 1)]
        public int $quantity,
        #[Field(minLength: 1, maxLength: 40)]
        public string $title,
        public RefAddress $address,
        #[Field(items: RefLine::class)]
        public array $lines,
        #[Field(format: 'uuid')]
        public string $reference,
        #[Field(maxLength: 200)]
        public ?string $note,
    ) {}
}
