package api_test

// contract/wire/v1 (RS-012): the CLI decodes every shared wire case's expected body with its
// own envelope types, and its local validator never rejects a schema vector the server
// accepts. The fixtures are this package's synced copy (tools/sync_wire_fixtures.py).

import (
	"encoding/json"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"testing"

	"github.com/rawphp/capabilities-cli/internal/api"
	"github.com/rawphp/capabilities-cli/internal/catalog"
	"github.com/rawphp/capabilities-cli/internal/run"
)

const wireDir = "testdata/wire/v1"

type wireCase struct {
	Name   string `json:"name"`
	Reason string `json:"reason"`
	Steps  []struct {
		Expect struct {
			Status int             `json:"status"`
			Body   json.RawMessage `json:"body"`
		} `json:"expect"`
	} `json:"steps"`
}

type wireVector struct {
	Name  string          `json:"name"`
	Input json.RawMessage `json:"input"`
}

func readWire(t *testing.T, rel string) []byte {
	t.Helper()
	b, err := os.ReadFile(filepath.Join(wireDir, rel))
	if err != nil {
		t.Fatalf("read %s: %v", rel, err)
	}
	return b
}

func wireCases(t *testing.T) map[string]wireCase {
	t.Helper()
	files, err := filepath.Glob(filepath.Join(wireDir, "cases", "*.json"))
	if err != nil || len(files) == 0 {
		t.Fatalf("no wire cases under %s (run python3 tools/sync_wire_fixtures.py): %v", wireDir, err)
	}
	cases := map[string]wireCase{}
	for _, f := range files {
		b, err := os.ReadFile(f)
		if err != nil {
			t.Fatalf("read %s: %v", f, err)
		}
		var c wireCase
		if err := json.Unmarshal(b, &c); err != nil {
			t.Fatalf("decode %s: %v", f, err)
		}
		cases[strings.TrimSuffix(filepath.Base(f), ".json")] = c
	}
	return cases
}

// withoutSchemaPlaceholders turns every "{{schema}}" placeholder into an empty object, as a
// real schema object would decode.
func withoutSchemaPlaceholders(t *testing.T, raw json.RawMessage) []byte {
	t.Helper()
	var v any
	if err := json.Unmarshal(raw, &v); err != nil {
		t.Fatalf("decode body: %v", err)
	}
	out, err := json.Marshal(replaceSchema(v))
	if err != nil {
		t.Fatalf("encode body: %v", err)
	}
	return out
}

func replaceSchema(v any) any {
	switch x := v.(type) {
	case string:
		if x == "{{schema}}" {
			return map[string]any{}
		}
		return x
	case []any:
		for i := range x {
			x[i] = replaceSchema(x[i])
		}
		return x
	case map[string]any:
		for k := range x {
			x[k] = replaceSchema(x[k])
		}
		return x
	default:
		return v
	}
}

// pinned is the part of an expected body the contract pins, decoded loosely so the test can
// compare it with what the CLI's own types decoded.
type pinned struct {
	OK    *bool `json:"ok"`
	Error *struct {
		Code       string `json:"code"`
		HTTPStatus int    `json:"http_status"`
		CLIExit    *int   `json:"cli_exit"`
		Retryable  *bool  `json:"retryable"`
		Violations []struct {
			Field string `json:"field"`
		} `json:"violations"`
	} `json:"error"`
	Meta *struct {
		Caller           string `json:"caller"`
		Capability       string `json:"capability"`
		IdempotentReplay *bool  `json:"idempotent_replay"`
	} `json:"meta"`
	Data json.RawMessage `json:"data"`
}

func TestWireContractCasesDecodeWithCLIEnvelopeTypes(t *testing.T) {
	cases := wireCases(t)
	if len(cases) < 22 {
		t.Fatalf("wire v1 cases: got %d, want at least the 22 the PHP core pins", len(cases))
	}
	steps := 0
	for name, c := range cases {
		if c.Name != name || c.Reason == "" || len(c.Steps) == 0 {
			t.Errorf("%s: name %q, reason %q, %d steps", name, c.Name, c.Reason, len(c.Steps))
		}
		for i, s := range c.Steps {
			steps++
			body := withoutSchemaPlaceholders(t, s.Expect.Body)

			var env api.ErrorEnvelope
			if err := json.Unmarshal(body, &env); err != nil {
				t.Errorf("%s step %d: CLI envelope does not decode: %v", name, i, err)
				continue
			}
			var want pinned
			if err := json.Unmarshal(body, &want); err != nil {
				t.Fatalf("%s step %d: %v", name, i, err)
			}
			checkEnvelope(t, name, i, s.Expect.Status, env, want, body)
		}
	}
	if steps < len(cases) {
		t.Fatalf("decoded %d steps for %d cases", steps, len(cases))
	}
}

func checkEnvelope(t *testing.T, name string, i, status int, env api.ErrorEnvelope, want pinned, body []byte) {
	t.Helper()
	if want.OK != nil && env.OK != *want.OK {
		t.Errorf("%s step %d: ok %v, want %v", name, i, env.OK, *want.OK)
	}
	if want.Meta != nil {
		if env.Meta == nil {
			t.Errorf("%s step %d: meta did not decode", name, i)
		} else {
			if env.Meta.Caller != want.Meta.Caller || env.Meta.Capability != want.Meta.Capability {
				t.Errorf("%s step %d: meta %+v, want %+v", name, i, *env.Meta, *want.Meta)
			}
			if want.Meta.IdempotentReplay != nil && env.Meta.IdempotentReplay != *want.Meta.IdempotentReplay {
				t.Errorf("%s step %d: idempotent_replay %v, want %v", name, i, env.Meta.IdempotentReplay, *want.Meta.IdempotentReplay)
			}
		}
	}

	if want.Error != nil {
		se := api.ParseErrorEnvelope(env, status, body)
		if se == nil {
			t.Errorf("%s step %d: failure envelope did not map to a StructuredError", name, i)
			return
		}
		if se.Code != want.Error.Code || se.HTTPStatus != want.Error.HTTPStatus {
			t.Errorf("%s step %d: %s/%d, want %s/%d", name, i, se.Code, se.HTTPStatus, want.Error.Code, want.Error.HTTPStatus)
		}
		if want.Error.CLIExit != nil && se.ExitCode != *want.Error.CLIExit {
			t.Errorf("%s step %d: exit %d, want %d", name, i, se.ExitCode, *want.Error.CLIExit)
		}
		if want.Error.CLIExit != nil && api.ExitCode(se.Code) != *want.Error.CLIExit {
			t.Errorf("%s step %d: CLI table exit for %s is %d, server says %d", name, i, se.Code, api.ExitCode(se.Code), *want.Error.CLIExit)
		}
		if want.Error.Retryable != nil && se.Retryable != *want.Error.Retryable {
			t.Errorf("%s step %d: retryable %v, want %v", name, i, se.Retryable, *want.Error.Retryable)
		}
		got := make([]string, 0, len(se.Violations))
		for _, v := range se.Violations {
			got = append(got, v.Field)
		}
		wantFields := make([]string, 0, len(want.Error.Violations))
		for _, v := range want.Error.Violations {
			wantFields = append(wantFields, v.Field)
		}
		sort.Strings(got)
		sort.Strings(wantFields)
		if strings.Join(got, ",") != strings.Join(wantFields, ",") {
			t.Errorf("%s step %d: violations %v, want %v", name, i, got, wantFields)
		}
		return
	}

	if status != 200 {
		t.Errorf("%s step %d: success body with status %d", name, i, status)
	}
	checkData(t, name, i, want.Data)
}

// checkData decodes the success data the CLI reads with its own types: the catalog list, a
// describe row and the health report's api_version.
func checkData(t *testing.T, name string, i int, data json.RawMessage) {
	t.Helper()
	var shape map[string]json.RawMessage
	if len(data) == 0 || json.Unmarshal(data, &shape) != nil {
		return
	}
	if _, ok := shape["capabilities"]; ok {
		var list struct {
			Capabilities []catalog.CapabilitySummary `json:"capabilities"`
		}
		if err := json.Unmarshal(data, &list); err != nil {
			t.Errorf("%s step %d: catalog list does not decode: %v", name, i, err)
		}
		var listed struct {
			Capabilities []map[string]json.RawMessage `json:"capabilities"`
		}
		_ = json.Unmarshal(data, &listed)
		for j, row := range list.Capabilities {
			if row.Name == "" {
				t.Errorf("%s step %d: catalog row without a name", name, i)
			}
			if j < len(listed.Capabilities) {
				if _, ok := listed.Capabilities[j]["input_schema"]; ok && len(row.InputSchema) == 0 {
					t.Errorf("%s step %d: row %s lists input_schema but the CLI decoded none", name, i, row.Name)
				}
				if _, ok := listed.Capabilities[j]["output_schema"]; ok && len(row.OutputSchema) == 0 {
					t.Errorf("%s step %d: row %s lists output_schema but the CLI decoded none", name, i, row.Name)
				}
			}
		}
	}
	if _, ok := shape["input_schema"]; ok {
		var row catalog.CapabilitySummary
		if err := json.Unmarshal(data, &row); err != nil || row.Name == "" || len(row.InputSchema) == 0 {
			t.Errorf("%s step %d: describe row does not decode (%v): %+v", name, i, err, row)
		}
	}
	if raw, ok := shape["api_version"]; ok {
		var v int
		if err := json.Unmarshal(raw, &v); err != nil || v != api.APIVersion {
			t.Errorf("%s step %d: api_version %s, CLI speaks %d", name, i, raw, api.APIVersion)
		}
	}
}

func TestWireContractErrorCodesMatchCLIExitAndStatusTables(t *testing.T) {
	var codes map[string]struct {
		HTTPStatus int  `json:"http_status"`
		CLIExit    int  `json:"cli_exit"`
		Retryable  bool `json:"retryable"`
	}
	if err := json.Unmarshal(readWire(t, "error-codes.json"), &codes); err != nil {
		t.Fatal(err)
	}
	known := []string{
		api.CodeValidationFailed, api.CodeUnauthenticated, api.CodeForbidden, api.CodeApprovalRequired,
		api.CodeDomainError, api.CodeRateLimited, api.CodeConflict, api.CodeNotFound,
		api.CodeOutputInvalid, api.CodeInternal, api.CodeGone,
	}
	named := map[string]bool{}
	for _, code := range known {
		named[code] = true
		def, ok := codes[code]
		if !ok {
			t.Errorf("%s: the CLI names a code error-codes.json does not have", code)
			continue
		}
		if api.ExitCode(code) != def.CLIExit || api.HTTPStatus(code) != def.HTTPStatus {
			t.Errorf("%s: CLI %d/%d, contract %d/%d", code, api.HTTPStatus(code), api.ExitCode(code), def.HTTPStatus, def.CLIExit)
		}
	}
	// A code the CLI does not name has no local table row: the CLI must take the server's
	// cli_exit and retryable from the envelope instead of its exit-1 fallback.
	for code, def := range codes {
		if named[code] {
			continue
		}
		exit := def.CLIExit
		env := api.ErrorEnvelope{Error: &api.ErrorBody{Code: code, CLIExit: &exit, Retryable: def.Retryable}}
		se := api.ParseErrorEnvelope(env, def.HTTPStatus, nil)
		if se == nil || se.ExitCode != def.CLIExit || se.HTTPStatus != def.HTTPStatus || se.Retryable != def.Retryable {
			t.Errorf("%s: CLI maps the server envelope to %+v, contract %+v", code, se, def)
		}
	}
}

func TestWireContractSchemaVectorsAgainstPHPSnapshot(t *testing.T) {
	checkSchemaVectors(t, "schemas/php.json")
}

func TestWireContractSchemaVectorsAgainstRustSnapshot(t *testing.T) {
	checkSchemaVectors(t, "schemas/rust.json")
}

// checkSchemaVectors runs every schema vector through the CLI's local validator against the
// input schemas one server emits: every accept vector must pass; reject vectors are counted.
func checkSchemaVectors(t *testing.T, snapshot string) {
	t.Helper()
	var schemas map[string]struct {
		InputSchema json.RawMessage `json:"input_schema"`
	}
	if err := json.Unmarshal(readWire(t, snapshot), &schemas); err != nil {
		t.Fatal(err)
	}
	var vectors map[string]map[string][]wireVector
	if err := json.Unmarshal(readWire(t, "schema-vectors.json"), &vectors); err != nil {
		t.Fatal(err)
	}

	names := make([]string, 0, len(vectors))
	for n := range vectors {
		names = append(names, n)
	}
	sort.Strings(names)

	accepted, caught, missed := 0, 0, 0
	for _, capability := range names {
		schema, ok := schemas[capability]
		if !ok || len(schema.InputSchema) == 0 {
			t.Errorf("%s: no input_schema in %s", capability, snapshot)
			continue
		}
		for _, v := range vectors[capability]["accept"] {
			accepted++
			if err := run.ValidateLocal(schema.InputSchema, v.Input); err != nil {
				t.Errorf("%s accept %q: the CLI rejects an input the server accepts: %v", capability, v.Name, err)
			}
		}
		for _, v := range vectors[capability]["reject"] {
			if err := run.ValidateLocal(schema.InputSchema, v.Input); err != nil {
				caught++
				t.Logf("%s reject %q: caught by the CLI (%v)", capability, v.Name, err)
			} else {
				missed++
				t.Logf("%s reject %q: passes locally; the server catches it", capability, v.Name)
			}
		}
	}
	if accepted == 0 || caught+missed == 0 {
		t.Fatalf("no schema vectors checked (accept %d, reject %d)", accepted, caught+missed)
	}
	t.Logf("%s: %d accept vectors pass locally; the CLI catches %d of %d reject vectors", snapshot, accepted, caught, caught+missed)
}
