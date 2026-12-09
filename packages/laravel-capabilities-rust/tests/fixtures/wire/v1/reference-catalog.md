# Reference catalog (wire contract v1)

Pure capabilities with fixed outputs that exist only in each implementation's replay registry,
never in its shipped code. Every implementation that replays `cases/` defines all six, with the
names, surfaces, inputs and behaviour below. Their emitted schemas are pinned per server in
`schemas/<server>.json`.

Only the `http` and `cli` surfaces are enabled in the replay registry.

| Name | Surfaces | Behaviour |
|---|---|---|
| `ref-echo` | http, cli | Read-only. Returns its input |
| `ref-create` | http, cli | Mutating. Typed input with required int, bounded string, nullable string, nested object, list and a `format: uuid` string. Returns a counter that increments per `run`, so a replay is visible |
| `ref-http-only` | http | Mutating. Used for surface filtering and surface deny |
| `ref-forbidden` | http, cli | Mutating. `authorize` always denies |
| `ref-domain-error` | http, cli | Mutating. `run` returns `domain_error` (422) |
| `ref-bad-output` | http, cli | Mutating. `run` returns output that fails its output schema |

Every capability's own `authorize` allows unless a case step switches it to deny
(`before.deny_authorize`), except `ref-forbidden`, which always denies. Every capability but
`ref-echo` is mutating and takes an optional idempotency key.

## Inputs and outputs

Every object is closed (`additionalProperties: false`). A property is required unless marked
optional.

### `ref-echo`

| Input | Type |
|---|---|
| `message` | string, `maxLength` 200 |

Output: `{ "message": string }`, the input's `message`.

### `ref-create`

| Input | Type |
|---|---|
| `quantity` | integer, `minimum` 1 |
| `title` | string, `minLength` 1, `maxLength` 40 |
| `address` | object: `city` (string, `minLength` 1, `maxLength` 80), `postcode` (string) |
| `lines` | list of objects: `sku` (string), `amount` (integer, `minimum` 1) |
| `reference` | string, `format: uuid` |
| `note` | optional, string or null, `maxLength` 200 |

Output: `{ "count": integer }`, the number of times `run` has been called in this case.

### `ref-http-only`

| Input | Type |
|---|---|
| `name` | string, `minLength` 1, `maxLength` 40 |

Output: `{ "count": integer }`, as `ref-create`.

### `ref-forbidden`, `ref-domain-error`, `ref-bad-output`

Input: as `ref-echo`. Declared output: `{ "count": integer }`.

- `ref-forbidden`'s `run` must never be called; each replay harness asserts its count is 0.
- `ref-domain-error`'s `run` fails with `domain_error`.
- `ref-bad-output`'s `run` returns `{ "count": "not-a-number" }`, which fails the output schema,
  so the server answers `output_invalid`.
