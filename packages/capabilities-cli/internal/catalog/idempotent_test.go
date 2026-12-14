package catalog

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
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

// A CLI built before idempotent could be a string cached under the v2 key and
// dropped a declared false (bool + omitempty). After upgrade those entries must
// miss, so describe refetches and reports the value the server declares.
func TestDescribeRefetchesEntriesCachedByTheBoolIdempotentCLI(t *testing.T) {
	hits := 0
	c, _ := clientServer(t, func(w http.ResponseWriter, r *http.Request) {
		hits++
		w.Write(describeAnswer(`"idempotent":false,`))
	})
	root := t.TempDir()
	sum := sha256.Sum256([]byte("v2\x00" + c.BaseURL + "\x00" + c.Token))
	v2 := NewCache(filepath.Join(root, hex.EncodeToString(sum[:8])))
	if err := os.MkdirAll(v2.Dir, 0o700); err != nil {
		t.Fatal(err)
	}
	old := `{"name":"people.search","schema_version":"1","input_schema":{"type":"object"}}`
	if err := os.WriteFile(filepath.Join(v2.Dir, "people.search.json"), []byte(old), 0o600); err != nil {
		t.Fatal(err)
	}

	svc := &Service{Client: c, Cache: PrincipalCache(root, c)}
	e, _, err := svc.Describe(context.Background(), "people.search")
	if err != nil {
		t.Fatal(err)
	}
	if hits != 1 {
		t.Fatalf("an entry cached by the bool-idempotent CLI must be refetched, hits=%d", hits)
	}
	if b, _ := json.Marshal(e); !strings.Contains(string(b), `"idempotent":false`) {
		t.Fatalf("refetched entry must carry the declared false: %s", b)
	}
}
