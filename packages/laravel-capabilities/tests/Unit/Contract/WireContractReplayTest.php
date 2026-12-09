<?php

declare(strict_types=1);

// contract/wire/v1 (RS-002): every shared wire case replays through the real
// CapabilityController, CapabilityRegistry and InvokePipeline with the reference catalog and
// in-memory stores. The fixtures are this package's synced copy (tools/sync_wire_fixtures.py).

use Rawphp\Capabilities\Tests\Fixtures\WireContract\ReferenceCatalog;
use Rawphp\Capabilities\Tests\Fixtures\WireContract\WireMatcher;
use Rawphp\Capabilities\Tests\Fixtures\WireContract\WireReplay;

// The 21 cases of the spec's "Cases (v1)" table plus invoke-revoked-no-replay (#171). A case
// file added later replays without touching this list; this list only guards that none of
// these goes missing.
const WIRE_V1_REQUIRED_CASES = [
    'health',
    'list',
    'list-surface-filtered',
    'list-include-schemas',
    'list-unauthenticated',
    'describe',
    'describe-hidden',
    'describe-unknown',
    'invoke-success',
    'invoke-unknown',
    'invoke-unauthenticated',
    'invoke-surface-not-allowed',
    'invoke-validation-failed',
    'invoke-forbidden',
    'invoke-domain-error',
    'invoke-output-invalid',
    'invoke-idempotent-replay',
    'invoke-idempotency-conflict',
    'invoke-idempotency-same-user-two-tokens',
    'invoke-idempotency-bad-key',
    'invoke-no-key',
    'invoke-revoked-no-replay',
];

it('happy: the wire v1 fixture set has every spec case plus invoke-revoked-no-replay [RS-002]', function () {
    $names = array_keys(WireReplay::cases());

    expect(array_values(array_diff(WIRE_V1_REQUIRED_CASES, $names)))->toBe([])
        ->and(count($names))->toBeGreaterThanOrEqual(22);
});

it('happy: every wire v1 case names itself and carries a one-line reason [RS-002]', function () {
    foreach (WireReplay::cases() as $file => $case) {
        expect($case->name)->toBe($file)
            ->and($case->reason)->toBeString()->not->toBe('')
            ->and(str_contains($case->reason, "\n"))->toBeFalse()
            ->and($case->steps)->toBeArray()->not->toBeEmpty();
    }
});

it('happy: the PHP core replays wire v1 case', function (string $name) {
    $case = WireReplay::cases()[$name];

    expect((new WireReplay)->replay($case))->toBe([]);
})->with(array_keys(WireReplay::cases()));

it('happy: the PHP core replays every wire v1 case through the real registry and pipeline [RS-002]', function () {
    $failures = [];
    foreach (WireReplay::cases() as $name => $case) {
        foreach ((new WireReplay)->replay($case) as $problem) {
            $failures[] = "{$name}: {$problem}";
        }
    }

    expect($failures)->toBe([]);
});

it('fail: invoke-forbidden never calls ref-forbidden run [RS-002]', function () {
    $replay = new WireReplay;

    expect($replay->replay(WireReplay::cases()['invoke-forbidden']))->toBe([])
        ->and($replay->catalog->runs['ref-forbidden'])->toBe(0);
});

it('fail: invoke-revoked-no-replay denies the stored key and calls run once in total [RS-002]', function () {
    $replay = new WireReplay;

    expect($replay->replay(WireReplay::cases()['invoke-revoked-no-replay']))->toBe([])
        ->and($replay->catalog->runs['ref-create'])->toBe(1);
});

it('fail: a replay reports a status, body or run-count mismatch [RS-002]', function () {
    $case = json_decode((string) json_encode(WireReplay::cases()['invoke-forbidden']));
    $case->steps[0]->expect->status = 200;
    $case->steps[0]->expect->body->error->code = 'conflict';
    $case->runs->{'ref-forbidden'} = 1;

    expect((new WireReplay)->replay($case))->toBe([
        'step 0: status 403, expected 200',
        'step 0: body.error.code: "forbidden", expected "conflict"',
        'runs.ref-forbidden: 0, expected 1',
    ]);
});

it('edge: same_as_step reuses the earlier request and generates each key once per case [RS-002]', function () {
    $case = json_decode((string) json_encode([
        'name' => 'keys',
        'given' => ['tokens' => ['a' => ['user' => 1, 'caller' => 'cli']]],
        'steps' => [
            ['request' => ['method' => 'POST', 'path' => '/capabilities/ref-echo', 'token' => 'a', 'headers' => ['Idempotency-Key' => '{{key:k1}}'], 'body' => ['message' => '{{key:k1}}']], 'expect' => []],
            ['request' => ['same_as_step' => 0], 'expect' => []],
            ['request' => ['same_as_step' => 0, 'body' => ['message' => '{{key:k1}}']], 'expect' => []],
            ['request' => ['same_as_step' => 0, 'body' => ['message' => '{{key:k2}}']], 'expect' => []],
        ],
    ]));

    $messages = array_map(fn (array $r) => $r['body']->data->message, (new WireReplay)->record($case));

    expect($messages[0])->toStartWith('wire-k1-')
        ->and($messages[1])->toBe($messages[0])
        ->and($messages[2])->toBe($messages[0])
        ->and($messages[3])->toStartWith('wire-k2-');
});

it('happy: the recorder prints the actual responses of a named case [RS-002]', function () {
    $out = WireReplay::recordCase('invoke-forbidden');

    expect($out)->toContain('"status": 403')
        ->and($out)->toContain('"code": "forbidden"');
});

it('fail: the recorder refuses an unknown case name [RS-002]', function () {
    WireReplay::recordCase('no-such-case');
})->throws(RuntimeException::class, 'No wire v1 case named "no-such-case".');

it('edge: two tokens of one user present two distinct credentials [RS-002]', function () {
    $case = json_decode((string) json_encode([
        'name' => 'tokens',
        'given' => ['tokens' => ['a' => ['user' => 1, 'caller' => 'cli'], 'b' => ['user' => 1, 'caller' => 'cli']]],
        'steps' => [],
    ]));
    $replay = new WireReplay;

    expect($replay->credentialFor('a', $case->given->tokens)['credential'])
        ->not->toBe($replay->credentialFor('b', $case->given->tokens)['credential'])
        ->and($replay->credentialFor('a', $case->given->tokens)['user']->id)->toBe(1)
        ->and($replay->credentialFor('b', $case->given->tokens)['user']->id)->toBe(1);
});

it('edge: same_as_step must name an earlier step [RS-002]', function () {
    $case = json_decode((string) json_encode([
        'name' => 'bad',
        'steps' => [['request' => ['same_as_step' => 3], 'expect' => []]],
    ]));

    (new WireReplay)->replay($case);
})->throws(RuntimeException::class, 'same_as_step must name an earlier step.');

it('edge: an unsupported method is refused by the replay harness [RS-002]', function () {
    $case = json_decode((string) json_encode([
        'name' => 'bad',
        'steps' => [['request' => ['method' => 'DELETE', 'path' => '/capabilities/ref-echo'], 'expect' => []]],
    ]));

    (new WireReplay)->replay($case);
})->throws(RuntimeException::class, 'Unsupported request DELETE /capabilities/ref-echo.');

it('edge: a case file that is not a JSON object is refused [RS-002]', function () {
    $dir = sys_get_temp_dir().'/wire-cases-'.bin2hex(random_bytes(4));
    mkdir($dir);
    file_put_contents($dir.'/list.json', '[1]');

    try {
        WireReplay::cases($dir);
    } finally {
        unlink($dir.'/list.json');
        rmdir($dir);
    }
})->throws(RuntimeException::class, 'is not a JSON object');

it('happy: the reference catalog registers the six reference capabilities [RS-002]', function () {
    $names = array_map(
        static fn ($d) => $d->name,
        array_values((new ReferenceCatalog)->registry->definitions()),
    );

    expect($names)->toBe(ReferenceCatalog::NAMES);
});

dataset('wire matcher', [
    'subset object ignores unlisted keys' => [['a' => 1], ['a' => 1, 'b' => 2], []],
    'listed key missing' => [['a' => 1], ['b' => 2], ['body.a: missing']],
    'scalar mismatch' => [['a' => 1], ['a' => 2], ['body.a: 2, expected 1']],
    'string placeholder' => [['m' => '{{string}}'], ['m' => 'x'], []],
    'string placeholder rejects empty' => [['m' => '{{string}}'], ['m' => ''], ['body.m: expected a non-empty string']],
    'schema placeholder' => [['s' => '{{schema}}'], ['s' => ['type' => 'object']], []],
    'schema placeholder rejects a list' => [['s' => '{{schema}}'], ['s' => [1]], ['body.s: expected a JSON object']],
    'object expected' => [['a' => ['b' => 1]], ['a' => 3], ['body.a: expected an object']],
    'array element for element' => [['l' => [1, 2]], ['l' => [1, 2]], []],
    'array length differs' => [['l' => [1, 2]], ['l' => [1]], ['body.l: expected a list of 2']],
    'array order matters' => [['l' => [1, 2]], ['l' => [2, 1]], ['body.l.0: 2, expected 1', 'body.l.1: 1, expected 2']],
    'capabilities is an exact name set' => [
        ['data' => ['capabilities' => [['name' => 'b'], ['name' => 'a']]]],
        ['data' => ['capabilities' => [['name' => 'a', 'x' => 1], ['name' => 'b']]]],
        [],
    ],
    'capabilities extra name fails' => [
        ['data' => ['capabilities' => [['name' => 'a']]]],
        ['data' => ['capabilities' => [['name' => 'a'], ['name' => 'b']]]],
        ['body.data.capabilities: names ["a","b"], expected ["a"]'],
    ],
    'capabilities must be a list' => [
        ['data' => ['capabilities' => [['name' => 'a']]]],
        ['data' => ['capabilities' => 'a']],
        ['body.data.capabilities: expected a list'],
    ],
    'capabilities rows are subsets keyed on name' => [
        ['data' => ['capabilities' => [['name' => 'a', 'input_schema' => '{{schema}}']]]],
        ['data' => ['capabilities' => [['name' => 'a', 'input_schema' => ['type' => 'object'], 'x' => 1]]]],
        [],
    ],
    'capabilities row missing a listed key fails' => [
        ['data' => ['capabilities' => [['name' => 'a', 'input_schema' => '{{schema}}']]]],
        ['data' => ['capabilities' => [['name' => 'a']]]],
        ['body.data.capabilities[a].input_schema: missing'],
    ],
    'violations are a set keyed on field' => [
        ['error' => ['violations' => [['field' => 'b'], ['field' => 'a']]]],
        ['error' => ['violations' => [['field' => 'a', 'message' => 'x'], ['field' => 'b', 'message' => 'y']]]],
        [],
    ],
    'violations missing field fails' => [
        ['error' => ['violations' => [['field' => 'a'], ['field' => 'b']]]],
        ['error' => ['violations' => [['field' => 'a']]]],
        ['body.error.violations: fields ["a"], expected ["a","b"]'],
    ],
    'violations compare listed keys per field' => [
        ['error' => ['violations' => [['field' => 'a', 'message' => 'm']]]],
        ['error' => ['violations' => [['field' => 'a', 'message' => 'n']]]],
        ['body.error.violations[a].message: "n", expected "m"'],
    ],
    'violations must be a list' => [
        ['error' => ['violations' => [['field' => 'a']]]],
        ['error' => ['violations' => null]],
        ['body.error.violations: expected a list'],
    ],
]);

it('edge: the wire matcher applies the v1 matcher rules', function (array $expected, array $actual, array $problems) {
    expect(WireMatcher::match(WireReplay::wire($expected), WireReplay::wire($actual)))->toBe($problems);
})->with('wire matcher');
