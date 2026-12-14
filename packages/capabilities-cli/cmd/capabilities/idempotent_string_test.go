package main

import (
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"

	"github.com/rawphp/capabilities-cli/internal/api"
	"github.com/rawphp/capabilities-cli/internal/auth"
)

// optionalIdempotentHost serves one capability, people.search (cli: people search),
// whose describe answer declares idempotent as the string "optional", as a host
// with `idempotent: 'optional'` sends it. It records every invoke body.
func optionalIdempotentHost(t *testing.T) (*httptest.Server, func() []string) {
	t.Helper()
	var mu sync.Mutex
	var bodies []string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case r.Method == http.MethodGet && r.URL.Path == "/capabilities":
			w.Write([]byte(`{"ok":true,"data":{"capabilities":[{"name":"people.search","surfaces":["cli"],"cli":{"domain":"people","verb":"search"}}]}}`))
		case r.Method == http.MethodGet && r.URL.Path == "/capabilities/people.search":
			w.Write([]byte(`{"ok":true,"data":{"name":"people.search","description":"Search people","readOnly":true,"idempotent":"optional","schema_version":"1","input_schema":{"type":"object","properties":{"q":{"type":"string"}}}}}`))
		case r.Method == http.MethodPost && r.URL.Path == "/capabilities/people.search":
			b, _ := io.ReadAll(r.Body)
			mu.Lock()
			bodies = append(bodies, string(b))
			mu.Unlock()
			w.Write([]byte(`{"ok":true,"data":{"people":[]}}`))
		default:
			w.WriteHeader(http.StatusNotFound)
			w.Write([]byte(`{"ok":false,"error":{"code":"not_found","message":"no"}}`))
		}
	}))
	t.Cleanup(srv.Close)
	return srv, func() []string {
		mu.Lock()
		defer mu.Unlock()
		return append([]string{}, bodies...)
	}
}

func loggedInRoot(t *testing.T, base string) string {
	t.Helper()
	root := t.TempDir()
	seedLogin(t, auth.NewStore(root), "default", base, "tok")
	return root
}

func TestDomainVerbHelpReadsStringIdempotent(t *testing.T) {
	srv, _ := optionalIdempotentHost(t)
	code, out, errb := CaptureExecute([]string{"people", "search", "--help"}, loggedInRoot(t, srv.URL), newClientFactory(srv))
	if code != api.ExitOK {
		t.Fatalf("exit %d out=%s err=%s", code, out, errb)
	}
	if !strings.Contains(out, "INPUT") || !strings.Contains(out, "--q") {
		t.Fatalf("help must print the INPUT table with --q:\n%s", out)
	}
}

func TestDescribeReadsStringIdempotent(t *testing.T) {
	srv, _ := optionalIdempotentHost(t)
	code, out, errb := CaptureExecute([]string{"describe", "people.search"}, loggedInRoot(t, srv.URL), newClientFactory(srv))
	if code != api.ExitOK {
		t.Fatalf("exit %d out=%s err=%s", code, out, errb)
	}
	if !strings.Contains(out, `"q"`) || !strings.Contains(out, `"properties"`) {
		t.Fatalf("describe must print the input schema:\n%s", out)
	}
}

func TestDescribeJSONCarriesStringIdempotentAsSent(t *testing.T) {
	srv, _ := optionalIdempotentHost(t)
	code, out, errb := CaptureExecute([]string{"describe", "people.search", "--json"}, loggedInRoot(t, srv.URL), newClientFactory(srv))
	if code != api.ExitOK {
		t.Fatalf("exit %d out=%s err=%s", code, out, errb)
	}
	var got map[string]any
	if err := json.Unmarshal([]byte(out), &got); err != nil {
		t.Fatalf("describe --json: %v\n%s", err, out)
	}
	if got["idempotent"] != "optional" {
		t.Fatalf(`describe --json must carry "idempotent":"optional", got %v`, got["idempotent"])
	}
}

func TestDomainVerbFlagsComeFromStringIdempotentDescribe(t *testing.T) {
	srv, bodies := optionalIdempotentHost(t)
	code, out, errb := CaptureExecute([]string{"people", "search", "--q=x"}, loggedInRoot(t, srv.URL), newClientFactory(srv))
	if code != api.ExitOK {
		t.Fatalf("exit %d out=%s err=%s", code, out, errb)
	}
	sent := bodies()
	if len(sent) != 1 {
		t.Fatalf("want one invoke, got %d", len(sent))
	}
	var got map[string]any
	if err := json.Unmarshal([]byte(sent[0]), &got); err != nil {
		t.Fatalf("invoke body %q: %v", sent[0], err)
	}
	if len(got) != 1 || got["q"] != "x" {
		t.Fatalf(`invoke body must be {"q":"x"}, got %s`, sent[0])
	}
}
