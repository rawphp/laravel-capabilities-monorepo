<?php

declare(strict_types=1);

// contract/wire/v1: ErrorCodeMap defaults equal error-codes.json, code for code, and the
// reference catalog schemas PHP emits equal schemas/php.json, with every schema vector
// getting its marked verdict from PHP's own validation (RS-001, RS-012).

use Rawphp\Capabilities\Schema\InputValidator;
use Rawphp\Capabilities\Schema\SchemaValidationException;
use Rawphp\Capabilities\Support\ErrorCodeMap;
use Rawphp\Capabilities\Tests\Fixtures\WireContract\ReferenceCatalog;
use Rawphp\Capabilities\Tests\Fixtures\WireContract\WireReplay;

/**
 * @return array<string, mixed>
 */
function wireFixture(string $file): array
{
    return json_decode((string) file_get_contents(WireReplay::fixtureDir().'/'.$file), true, 512, JSON_THROW_ON_ERROR);
}

/**
 * @return array<string, array{0: string, 1: string, 2: string, 3: array<string, mixed>}>
 */
function wireSchemaVectors(): array
{
    $rows = [];
    foreach (wireFixture('schema-vectors.json') as $capability => $verdicts) {
        foreach ($verdicts as $verdict => $vectors) {
            foreach ($vectors as $vector) {
                $rows["{$capability} {$verdict} {$vector['name']}"] = [$capability, $verdict, $vector['name'], $vector['input']];
            }
        }
    }

    return $rows;
}

it('happy: the synced wire v1 copy has every file of the v1 layout [RS-001]', function () {
    $dir = WireReplay::fixtureDir();

    foreach (['README.md', 'error-codes.json', 'reference-catalog.md', 'schema-vectors.json', 'schemas/php.json'] as $file) {
        expect(is_file($dir.'/'.$file))->toBeTrue($file);
    }
    expect(glob($dir.'/cases/*.json'))->not->toBeEmpty();
});

/**
 * Every difference between ErrorCodeMap's defaults and an error-codes.json document.
 *
 * @param  array<string, mixed>  $file
 * @return list<string>
 */
function errorCodeDrift(array $file): array
{
    $codes = ErrorCodeMap::codes();
    $drift = [];
    foreach (array_diff($codes, array_keys($file)) as $code) {
        $drift[] = "{$code}: missing from error-codes.json";
    }
    foreach (array_diff(array_keys($file), $codes) as $code) {
        $drift[] = "{$code}: not in ErrorCodeMap";
    }
    foreach (array_intersect($codes, array_keys($file)) as $code) {
        $map = [
            'http_status' => ErrorCodeMap::httpStatus($code),
            'cli_exit' => ErrorCodeMap::cliExit($code),
            'retryable' => ErrorCodeMap::retryableDefault($code),
        ];
        if ($file[$code] !== $map) {
            $drift[] = "{$code}: file ".json_encode($file[$code]).', map '.json_encode($map);
        }
    }

    return $drift;
}

it('happy: ErrorCodeMap defaults equal error-codes.json code for code [RS-001]', function () {
    expect(errorCodeDrift(wireFixture('error-codes.json')))->toBe([]);
});

it('fail: a code missing from either side of error-codes.json is reported [RS-001]', function () {
    $file = wireFixture('error-codes.json');
    unset($file['conflict']);
    $file['made_up'] = ['http_status' => 418, 'cli_exit' => 1, 'retryable' => false];
    $file['forbidden']['cli_exit'] = 5;

    expect(errorCodeDrift($file))->toBe([
        'conflict: missing from error-codes.json',
        'made_up: not in ErrorCodeMap',
        'forbidden: file {"http_status":403,"cli_exit":5,"retryable":false}, map {"http_status":403,"cli_exit":3,"retryable":false}',
    ]);
});

it('happy: the emitted reference catalog schemas equal schemas/php.json [RS-012]', function () {
    $emitted = [];
    foreach ((new ReferenceCatalog)->registry->definitions() as $definition) {
        $emitted[$definition->name] = [
            'input_schema' => $definition->inputSchema(),
            'output_schema' => $definition->outputSchema(),
        ];
    }
    ksort($emitted);
    $snapshot = wireFixture('schemas/php.json');
    ksort($snapshot);

    expect($emitted)->toBe($snapshot);
});

it('happy: every reference capability that takes input has accept and reject vectors [RS-012]', function () {
    $vectors = wireFixture('schema-vectors.json');

    foreach ((new ReferenceCatalog)->registry->definitions() as $definition) {
        expect($definition->input)->not->toBeNull()
            ->and($vectors[$definition->name]['accept'] ?? [])->not->toBeEmpty()
            ->and($vectors[$definition->name]['reject'] ?? [])->not->toBeEmpty();
    }
});

it('happy: the ref-create vectors cover a null nullable, a nested object, a list and an invalid uuid [RS-012]', function () {
    $create = wireFixture('schema-vectors.json')['ref-create'];
    $accept = array_column($create['accept'], 'input');

    expect(array_filter($accept, fn (array $in) => array_key_exists('note', $in) && $in['note'] === null))->not->toBeEmpty()
        ->and(array_filter($accept, fn (array $in) => is_array($in['address']) && ! array_is_list($in['address'])))->not->toBeEmpty()
        ->and(array_filter($accept, fn (array $in) => array_is_list($in['lines']) && $in['lines'] !== []))->not->toBeEmpty()
        ->and(array_column($create['reject'], 'input', 'name')['invalid uuid format']['reference'])->toBe('not-a-uuid');
});

it('happy: PHP validation gives each schema vector its marked verdict [RS-012]', function (string $capability, string $verdict, string $name, array $input) {
    $definition = (new ReferenceCatalog)->registry->get($capability);

    try {
        (new InputValidator)->validate($definition, $input);
        $actual = 'accept';
    } catch (SchemaValidationException|InvalidArgumentException) {
        $actual = 'reject';
    }

    expect($actual)->toBe($verdict);
})->with(wireSchemaVectors());

it('fail: PHP rejects the invalid uuid vector at the server [RS-012]', function () {
    $definition = (new ReferenceCatalog)->registry->get('ref-create');
    $input = array_column(wireFixture('schema-vectors.json')['ref-create']['reject'], 'input', 'name')['invalid uuid format'];

    expect(fn () => (new InputValidator)->validate($definition, $input))
        ->toThrow(SchemaValidationException::class);
});
