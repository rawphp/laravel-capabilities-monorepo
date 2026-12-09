<?php

declare(strict_types=1);

namespace Rawphp\Capabilities\Tests\Fixtures\WireContract;

use stdClass;

/**
 * The contract/wire/v1 matcher rules (README.md, "Matcher rules"):
 *
 * - objects in `expect.body` are subsets: listed keys must match, others are ignored;
 * - `data.capabilities` is the exact set of `name` values, and each listed row is a subset of
 *   the actual row with the same `name`;
 * - `violations` compare as a set keyed on `field`, each listed row a subset of its match;
 * - every other array matches element for element;
 * - `{{string}}` is any non-empty string, `{{schema}}` is any JSON object.
 */
final class WireMatcher
{
    /**
     * @return list<string> problems, empty on a match
     */
    public static function match(mixed $expected, mixed $actual, string $path = 'body'): array
    {
        if ($expected === '{{string}}') {
            return is_string($actual) && $actual !== '' ? [] : ["{$path}: expected a non-empty string"];
        }
        if ($expected === '{{schema}}') {
            return $actual instanceof stdClass ? [] : ["{$path}: expected a JSON object"];
        }

        if ($expected instanceof stdClass) {
            if (! $actual instanceof stdClass) {
                return ["{$path}: expected an object"];
            }
            $problems = [];
            foreach ((array) $expected as $key => $value) {
                $child = "{$path}.{$key}";
                if (! property_exists($actual, (string) $key)) {
                    $problems[] = "{$child}: missing";

                    continue;
                }
                $problems = array_merge($problems, match (true) {
                    $child === 'body.data.capabilities' => self::nameSet($value, $actual->{$key}, $child),
                    $key === 'violations' => self::fieldSet($value, $actual->{$key}, $child),
                    default => self::match($value, $actual->{$key}, $child),
                });
            }

            return $problems;
        }

        if (is_array($expected)) {
            if (! is_array($actual) || count($actual) !== count($expected)) {
                return ["{$path}: expected a list of ".count($expected)];
            }
            $problems = [];
            foreach ($expected as $i => $value) {
                $problems = array_merge($problems, self::match($value, $actual[$i], "{$path}.{$i}"));
            }

            return $problems;
        }

        return $expected === $actual
            ? []
            : ["{$path}: ".json_encode($actual).', expected '.json_encode($expected)];
    }

    /**
     * @return list<string>
     */
    private static function nameSet(mixed $expected, mixed $actual, string $path): array
    {
        if (! is_array($expected) || ! is_array($actual)) {
            return ["{$path}: expected a list"];
        }
        $want = self::column($expected, 'name');
        $got = self::column($actual, 'name');
        if ($want !== $got) {
            return ["{$path}: names ".json_encode($got).', expected '.json_encode($want)];
        }

        return self::rowsByKey($expected, $actual, 'name', $path);
    }

    /**
     * Once the key sets match, match each expected row as a subset of the actual row with the
     * same key value.
     *
     * @param  array<int, mixed>  $expected
     * @param  array<int, mixed>  $actual
     * @return list<string>
     */
    private static function rowsByKey(array $expected, array $actual, string $key, string $path): array
    {
        $byKey = [];
        foreach ($actual as $row) {
            $byKey[(string) ($row->{$key} ?? '')] = $row;
        }
        $problems = [];
        foreach ($expected as $row) {
            $value = (string) ($row->{$key} ?? '');
            $problems = array_merge($problems, self::match($row, $byKey[$value], "{$path}[{$value}]"));
        }

        return $problems;
    }

    /**
     * @return list<string>
     */
    private static function fieldSet(mixed $expected, mixed $actual, string $path): array
    {
        if (! is_array($expected) || ! is_array($actual)) {
            return ["{$path}: expected a list"];
        }
        $want = self::column($expected, 'field');
        $got = self::column($actual, 'field');
        if ($want !== $got) {
            return ["{$path}: fields ".json_encode($got).', expected '.json_encode($want)];
        }

        return self::rowsByKey($expected, $actual, 'field', $path);
    }

    /**
     * @param  array<int, mixed>  $rows
     * @return list<string> sorted
     */
    private static function column(array $rows, string $key): array
    {
        $values = [];
        foreach ($rows as $row) {
            $values[] = $row instanceof stdClass ? (string) ($row->{$key} ?? '') : '';
        }
        sort($values);

        return $values;
    }
}
