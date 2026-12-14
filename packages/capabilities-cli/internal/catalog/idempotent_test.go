package catalog

import (
	"context"
	"encoding/json"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/rawphp/capabilities-cli/internal/api"
)

// The server sends Capability::$idempotent as declared: true|'required'|'optional'|false|'none',
// or null / absent when undeclared.
var idempotentWireValues = []struct {
	name  string
	field string // JSON fragment inserted into the describe answer ("" = key absent)
	want  string // fragment the cached/--json form must carry ("" = key absent)
}{
	{"optional", `"idempotent":"optional",`, `"idempotent":"optional"`},
	{"required", `"idempotent":"required",`, `"idempotent":"required"`},
	{"none", `"idempotent":"none",`, `"idempotent":"none"`},
	{"true", `"idempotent":true,`, `"idempotent":true`},
	{"false", `"idempotent":false,`, `"idempotent":false`},
	{"null", `"idempotent":null,`, ""},
	{"missing", ``, ""},
}

func describeAnswer(field string) []byte {
	return []byte(`{"ok":true,"data":{"name":"people.search",` + field + `"schema_version":"1","input_schema":{"type":"object","properties":{"q":{"type":"string"}}}}}`)
}

func TestParseDescribeAcceptsEveryIdempotentForm(t *testing.T) {
	for _, tc := range idempotentWireValues {
		t.Run(tc.name, func(t *testing.T) {
			e, err := parseDescribe(&api.Response{Body: describeAnswer(tc.field), Header: http.Header{}})
			if err != nil {
				t.Fatalf("describe with %s must parse: %v", tc.name, err)
			}
			if e.Name != "people.search" || !strings.Contains(string(e.InputSchema), `"q"`) {
				t.Fatalf("describe with %s lost the entry: %+v", tc.name, e)
			}
		})
	}
}

func TestCacheKeepsTheIdempotentValueItWasGiven(t *testing.T) {
	for _, tc := range idempotentWireValues {
		t.Run(tc.name, func(t *testing.T) {
			c, _ := clientServer(t, func(w http.ResponseWriter, r *http.Request) {
				w.Write(describeAnswer(tc.field))
			})
			cache := PrincipalCache(t.TempDir(), c)
			svc := &Service{Client: c, Cache: cache}
			if _, _, err := svc.Describe(context.Background(), "people.search"); err != nil {
				t.Fatal(err)
			}
			got, ok := cache.Get("people.search", "")
			if !ok {
				t.Fatal("describe must store the entry")
			}
			b, _ := json.Marshal(got)
			if tc.want == "" {
				if strings.Contains(string(b), `"idempotent"`) {
					t.Fatalf("no declared value must stay absent: %s", b)
				}
				return
			}
			if !strings.Contains(string(b), tc.want) {
				t.Fatalf("cache must read back %s: %s", tc.want, b)
			}
		})
	}
}

// A CLI built before idempotent could be a string wrote bool-or-absent entries
// under the same cache key; they must still read without an error.
func TestCacheReadsEntriesWrittenByTheBoolIdempotentCLI(t *testing.T) {
	c := principalClient("https://a", "tok")
	cache := PrincipalCache(t.TempDir(), c)
	if err := os.MkdirAll(cache.Dir, 0o700); err != nil {
		t.Fatal(err)
	}
	old := map[string]string{
		"flagged":   `{"name":"flagged","description":"d","readOnly":true,"idempotent":true,"schema_version":"1","input_schema":{"type":"object"}}`,
		"unflagged": `{"name":"unflagged","schema_version":"1","input_schema":{"type":"object"}}`,
	}
	for name, body := range old {
		if err := os.WriteFile(filepath.Join(cache.Dir, name+".json"), []byte(body), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	for name := range old {
		e, ok := cache.Get(name, "")
		if !ok || e.Name != name {
			t.Fatalf("%s: an entry from the previous CLI must still read: %+v", name, e)
		}
	}
	e, _ := cache.Get("flagged", "")
	if b, _ := json.Marshal(e); !strings.Contains(string(b), `"idempotent":true`) {
		t.Fatalf("old idempotent flag lost: %s", b)
	}
}
