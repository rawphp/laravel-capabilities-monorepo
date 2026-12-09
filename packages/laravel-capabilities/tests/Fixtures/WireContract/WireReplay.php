<?php

declare(strict_types=1);

namespace Rawphp\Capabilities\Tests\Fixtures\WireContract;

use Rawphp\Capabilities\Adapters\Http\CapabilityController;
use Rawphp\Capabilities\Http\HttpAuthGate;
use Rawphp\Capabilities\Http\HttpRequestContext;
use Rawphp\Capabilities\Http\HttpResponse;
use Rawphp\Capabilities\Registry\CapabilityRegistry;
use RuntimeException;
use stdClass;

/**
 * Replays one contract/wire/v1 case through the real {@see CapabilityController},
 * {@see CapabilityRegistry} and InvokePipeline, backed by the
 * {@see ReferenceCatalog} and in-memory stores. No Illuminate kernel, no database.
 *
 * The case shape and matcher rules are the ones contract/wire/v1/README.md documents.
 */
final class WireReplay
{
    public const PREFIX = '/capabilities';

    public readonly ReferenceCatalog $catalog;

    private readonly CapabilityController $controller;

    /** @var array<string, string> */
    private array $keys = [];

    public function __construct()
    {
        $this->catalog = new ReferenceCatalog;
        $this->controller = new CapabilityController(
            $this->catalog->registry,
            [
                'token_abilities' => ['capabilities:cli' => 'cli'],
                'privilege_order' => ['http', 'cli', 'mcp', 'agent', 'job'],
                'reject_upgrade_attempts' => false,
            ],
            ['enabled' => true, 'prefix' => 'capabilities', 'health_public' => false],
            new HttpAuthGate(['health_public' => false]),
        );
    }

    /**
     * The directory this package's synced copy of contract/wire/v1 lives in.
     */
    public static function fixtureDir(): string
    {
        return dirname(__DIR__).'/wire/v1';
    }

    /**
     * @return array<string, stdClass> case file name => decoded case
     */
    public static function cases(?string $dir = null): array
    {
        $dir ??= self::fixtureDir().'/cases';
        $files = glob($dir.'/*.json') ?: [];
        sort($files);
        $cases = [];
        foreach ($files as $file) {
            $case = json_decode((string) file_get_contents($file), false, 512, JSON_THROW_ON_ERROR);
            if (! $case instanceof stdClass) {
                throw new RuntimeException("Case {$file} is not a JSON object.");
            }
            $cases[basename($file, '.json')] = $case;
        }

        return $cases;
    }

    /**
     * Run every step of a case and return the failures (empty when the case passes).
     *
     * @return list<string>
     */
    public function replay(stdClass $case): array
    {
        $failures = [];
        foreach ($this->run($case) as $i => [$step, $response]) {
            $expectedStatus = $step->expect->status ?? null;
            if ($expectedStatus !== null && $expectedStatus !== $response->status) {
                $failures[] = sprintf('step %d: status %d, expected %d', $i, $response->status, $expectedStatus);
            }
            if (property_exists($step->expect, 'body')) {
                foreach (WireMatcher::match($step->expect->body, self::wire($response->body)) as $problem) {
                    $failures[] = sprintf('step %d: %s', $i, $problem);
                }
            }
        }

        foreach ((array) ($case->runs ?? new stdClass) as $name => $count) {
            $actual = $this->catalog->runs[$name] ?? null;
            if ($actual !== $count) {
                $failures[] = sprintf('runs.%s: %s, expected %d', $name, var_export($actual, true), $count);
            }
        }

        return $failures;
    }

    /**
     * Run a case's requests and return the raw wire responses, for recording a case.
     *
     * @return list<array{status: int, body: mixed}>
     */
    public function record(stdClass $case): array
    {
        $out = [];
        foreach ($this->run($case) as [, $response]) {
            $out[] = ['status' => $response->status, 'body' => self::wire($response->body)];
        }

        return $out;
    }

    /**
     * The body as a client decodes it: objects stay objects, lists stay lists.
     */
    public static function wire(mixed $body): mixed
    {
        return json_decode((string) json_encode($body, JSON_THROW_ON_ERROR), false, 512, JSON_THROW_ON_ERROR);
    }

    /**
     * @return list<array{0: stdClass, 1: HttpResponse}>
     */
    private function run(stdClass $case): array
    {
        $tokens = $case->given->tokens ?? new stdClass;
        $requests = [];
        $out = [];
        foreach ($case->steps ?? [] as $i => $step) {
            foreach ($step->before->deny_authorize ?? [] as $name) {
                $this->catalog->deny((string) $name);
            }
            $request = $this->resolveRequest($step->request, $requests);
            $requests[$i] = $request;
            $out[] = [$step, $this->send($request, $tokens)];
        }

        return $out;
    }

    /**
     * @param  array<int, stdClass>  $previous
     */
    private function resolveRequest(stdClass $request, array $previous): stdClass
    {
        if (property_exists($request, 'same_as_step')) {
            $base = $previous[(int) $request->same_as_step] ?? throw new RuntimeException('same_as_step must name an earlier step.');
            $merged = clone $base;
            foreach ((array) $request as $field => $value) {
                if ($field !== 'same_as_step') {
                    $merged->{$field} = $this->expandKeys($value);
                }
            }

            return $merged;
        }

        $expanded = $this->expandKeys($request);
        assert($expanded instanceof stdClass);

        return $expanded;
    }

    private function expandKeys(mixed $value): mixed
    {
        if (is_string($value) && preg_match('/^\{\{key:([A-Za-z0-9_-]+)\}\}$/', $value, $m) === 1) {
            return $this->keys[$m[1]] ??= 'wire-'.$m[1].'-'.bin2hex(random_bytes(8));
        }
        if (is_array($value)) {
            return array_map(fn (mixed $v): mixed => $this->expandKeys($v), $value);
        }
        if ($value instanceof stdClass) {
            $copy = new stdClass;
            foreach ((array) $value as $k => $v) {
                $copy->{$k} = $this->expandKeys($v);
            }

            return $copy;
        }

        return $value;
    }

    private function send(stdClass $request, stdClass $tokens): HttpResponse
    {
        $method = strtoupper((string) ($request->method ?? 'GET'));
        $url = (string) ($request->path ?? self::PREFIX);
        $path = (string) parse_url($url, PHP_URL_PATH);
        parse_str((string) parse_url($url, PHP_URL_QUERY), $query);

        $headers = [];
        foreach ((array) ($request->headers ?? new stdClass) as $name => $value) {
            $headers[strtolower((string) $name)] = (string) $value;
        }

        $body = property_exists($request, 'body')
            ? json_decode((string) json_encode($request->body, JSON_THROW_ON_ERROR), true)
            : null;

        $context = new HttpRequestContext(...array_merge(
            $this->credentialFor($request->token ?? null, $tokens),
            [
                'headers' => $headers,
                'jsonBody' => is_array($body) ? $body : null,
                'query' => $query,
                'method' => $method,
                'path' => $path,
            ],
        ));

        $name = ltrim(substr($path, strlen(self::PREFIX)), '/');

        return match (true) {
            $method === 'GET' && $name === '' => $this->controller->list($context),
            $method === 'GET' && $name === 'health' => $this->controller->health($context),
            $method === 'GET' => $this->controller->describe($context, $name),
            $method === 'POST' => $this->controller->invoke($context, $name),
            default => throw new RuntimeException("Unsupported request {$method} {$path}."),
        };
    }

    /**
     * A token named in `given.tokens` authenticates as its user with its caller, and carries
     * its own token id, so two tokens of one user are two distinct credentials. Any other
     * token name, or none, is an unknown credential.
     *
     * @return array<string, mixed>
     */
    public function credentialFor(?string $token, stdClass $tokens): array
    {
        $grant = $token !== null ? ($tokens->{$token} ?? null) : null;
        if (! $grant instanceof stdClass) {
            return [
                'authenticated' => false,
                'user' => null,
                'authKind' => HttpAuthGate::AUTH_NONE,
                'credential' => [],
            ];
        }

        $user = new stdClass;
        $user->id = $grant->user;
        $cli = ($grant->caller ?? 'http') === 'cli';

        return [
            'authenticated' => true,
            'user' => $user,
            'authKind' => $cli ? HttpAuthGate::AUTH_CLI_TOKEN : HttpAuthGate::AUTH_API_TOKEN,
            'credential' => [
                'token_abilities' => [$cli ? 'capabilities:cli' : 'capabilities:http'],
                'token_id' => 'wire-token-'.$token,
            ],
        ];
    }

    /**
     * Record a named case from this package's synced copy and return the actual responses
     * as pretty JSON, to trim into the case's `expect` (README.md, "Adding a case").
     */
    public static function recordCase(string $name, ?string $dir = null): string
    {
        $case = self::cases($dir)[$name] ?? throw new RuntimeException(sprintf('No wire v1 case named "%s".', $name));

        return (string) json_encode((new self)->record($case), JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_THROW_ON_ERROR);
    }
}
