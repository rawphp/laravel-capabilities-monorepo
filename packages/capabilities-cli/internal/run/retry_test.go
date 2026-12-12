package run

import (
	"context"
	"net/http"
	"os"
	"strings"
	"sync"
	"testing"
)

func TestRetrylastreusesidempotencykey(t *testing.T) {
	opts, rec := harness(t, nil)
	opts.IdempotencyKey = "same"
	_ = Run(context.Background(), opts)
	opts.RetryLast = true
	opts.IdempotencyKey = ""
	_ = Run(context.Background(), opts)
	if rec.Key != "same" {
		t.Fatal(rec.Key)
	}
}

func TestRetrylastfailsifnoprevious(t *testing.T) {
	opts, _ := harness(t, nil)
	opts.RetryLast = true
	// no prior last_run file content beyond empty path — delete
	opts.LastRunPath = opts.LastRunPath + ".missing"
	res := Run(context.Background(), opts)
	if res.ExitCode != ExitValidation {
		t.Fatal(res.ExitCode, res.Stderr)
	}
}

func TestManualkeyoverridesauto(t *testing.T) {
	opts, rec := harness(t, nil)
	opts.IdempotencyKey = "manual"
	_ = Run(context.Background(), opts)
	if rec.Key != "manual" {
		t.Fatal(rec.Key)
	}
}

func TestNetworkfaildoesnotrotatekeyonretrylast(t *testing.T) {
	opts, rec := harness(t, nil)
	opts.IdempotencyKey = "net-key"
	// First run succeeds and stores key
	_ = Run(context.Background(), opts)
	// Simulate retry-last reuse
	opts.RetryLast = true
	opts.IdempotencyKey = ""
	_ = Run(context.Background(), opts)
	if rec.Key != "net-key" {
		t.Fatal(rec.Key)
	}
}

func TestNewrunwithoutretrylastgetsnewkey(t *testing.T) {
	opts, rec := harness(t, nil)
	_ = Run(context.Background(), opts)
	k1 := rec.Key
	_ = Run(context.Background(), opts)
	k2 := rec.Key
	if k1 == "" || k2 == "" || k1 == k2 {
		t.Fatalf("keys should differ: %s %s", k1, k2)
	}
}

func TestRetrylastreplayslastinputwhennonegiven(t *testing.T) {
	opts, rec := harness(t, nil)
	opts.IdempotencyKey = "replay-key"
	first := Run(context.Background(), opts)
	if first.ExitCode != 0 {
		t.Fatal(first.Stderr)
	}
	sent := string(rec.Body)
	opts.RetryLast = true
	opts.IdempotencyKey = ""
	opts.InputJSON = nil
	res := Run(context.Background(), opts)
	if res.ExitCode != 0 {
		t.Fatal(res.ExitCode, res.Stderr)
	}
	if string(rec.Body) != sent || rec.Key != "replay-key" {
		t.Fatalf("retry body %s key %s, want %s replay-key", rec.Body, rec.Key, sent)
	}
}

func TestRetrylastexplicitinputwinsoverlastinput(t *testing.T) {
	opts, rec := harness(t, nil)
	_ = Run(context.Background(), opts)
	opts.RetryLast = true
	opts.InputJSON = []byte(`{"customer_id":7}`)
	res := Run(context.Background(), opts)
	if res.ExitCode != 0 {
		t.Fatal(res.ExitCode, res.Stderr)
	}
	if string(rec.Body) != `{"customer_id":7}` {
		t.Fatal(string(rec.Body))
	}
}

func TestRetrylastdoesnotrestoreotherCapabilityinput(t *testing.T) {
	opts, rec := harness(t, nil)
	_ = Run(context.Background(), opts)
	n := rec.N

	opts.Capability = "x"
	opts.RetryLast = true
	opts.InputJSON = nil
	res := Run(context.Background(), opts)
	// "x" requires customer_id; the create-invoice body must not leak in.
	if res.ExitCode != ExitValidation || rec.N != n {
		t.Fatal(res.ExitCode, res.Stderr, rec.N)
	}
}

func TestRunUsesStoreLastRunPath(t *testing.T) {
	opts, rec := harness(t, nil)
	opts.LastRunPath = "" // force store path
	opts.IdempotencyKey = "store-path-key"
	res := Run(context.Background(), opts)
	if res.ExitCode != 0 {
		t.Fatal(res)
	}
	opts.RetryLast = true
	opts.IdempotencyKey = ""
	res = Run(context.Background(), opts)
	if res.ExitCode != 0 {
		t.Fatal(res.Stderr)
	}
	if rec.Key != "store-path-key" {
		t.Fatal(rec.Key)
	}
}

func TestEnsureIdempotencyKeyKeepsManualAndGeneratesForBlank(t *testing.T) {
	if got := EnsureIdempotencyKey(" m "); got != "m" {
		t.Fatalf("manual key trimmed and kept: %q", got)
	}
	for _, blank := range []string{"", "   "} {
		if k := EnsureIdempotencyKey(blank); strings.TrimSpace(k) == "" {
			t.Fatalf("blank %q must generate a key", blank)
		}
	}
}

func TestEmptyProfileUsesDefaultProfileTokenAndLastRun(t *testing.T) {
	opts, rec := harness(t, nil)
	opts.Profile = ""
	opts.LastRunPath = ""
	opts.IdempotencyKey = "default-profile-key"
	if res := Run(context.Background(), opts); res.ExitCode != 0 {
		t.Fatal(res.Stderr)
	}
	opts.IdempotencyKey = ""
	opts.RetryLast = true
	if res := Run(context.Background(), opts); res.ExitCode != 0 {
		t.Fatal(res.Stderr)
	}
	if rec.Key != "default-profile-key" {
		t.Fatalf("retry used %q", rec.Key)
	}
}

func TestRetryLastWithoutAnywhereToPersistHasNothingToRetry(t *testing.T) {
	opts, _ := harness(t, nil)
	opts.Store = nil
	opts.LastRunPath = ""
	if res := Run(context.Background(), opts); res.ExitCode != 0 {
		t.Fatal(res.Stderr)
	}
	opts.RetryLast = true
	res := Run(context.Background(), opts)
	if res.ExitCode != ExitValidation || res.Stderr != "no previous run to retry" {
		t.Fatalf("%d %q", res.ExitCode, res.Stderr)
	}
}

func TestRetryLastWithCorruptRecordFailsClosed(t *testing.T) {
	opts, rec := harness(t, nil)
	if err := os.WriteFile(opts.LastRunPath, []byte("{"), 0o600); err != nil {
		t.Fatal(err)
	}
	opts.RetryLast = true
	res := Run(context.Background(), opts)
	if res.ExitCode != ExitValidation || rec.N != 0 {
		t.Fatalf("exit %d, posts %d", res.ExitCode, rec.N)
	}
}

// okInvoke is a success envelope for an invoke.
const okInvoke = `{"ok":true,"data":{"invoice_id":1},"meta":{"request_id":"r2","capability":"create-invoice"}}`

// retryOnce answers the first invoke with status and body, and every later invoke with success.
func retryOnce(status int, body string) http.HandlerFunc {
	n := 0
	return func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost {
			w.Write([]byte(okInvoke))
			return
		}
		n++
		if n == 1 {
			w.WriteHeader(status)
			w.Write([]byte(body))
			return
		}
		w.Write([]byte(okInvoke))
	}
}

// retryLastAfter runs once with key "first", then --retry-last with no key and no input, and
// returns the keys and bodies the server saw and both results.
func retryLastAfter(t *testing.T, handler http.HandlerFunc) (keys, bodies []string, first, retry *Result) {
	t.Helper()
	opts, rec := harness(t, handler)
	opts.IdempotencyKey = "first"
	first = Run(context.Background(), opts)
	if first.ExitCode == ExitOK {
		t.Fatal("the first run should fail", first.Stdout)
	}
	keys, bodies = append(keys, rec.Key), append(bodies, string(rec.Body))
	opts.RetryLast = true
	opts.IdempotencyKey = ""
	opts.InputJSON = nil
	retry = Run(context.Background(), opts)
	if retry.ExitCode != ExitOK {
		t.Fatal(retry.ExitCode, retry.Stderr)
	}
	keys, bodies = append(keys, rec.Key), append(bodies, string(rec.Body))
	return keys, bodies, first, retry
}

const storedInternal = `{"ok":false,"error":{"code":"internal","message":"The request could not be completed and may have partly run. Check before retrying with a new idempotency key.","retryable":true}}`

// A 500 does not prove nothing was written, so --retry-last never switches keys by itself:
// after a stored internal failure it reuses the key, and the server replays that failure.
func TestRetrylastkeepskeyafteranyfailure(t *testing.T) {
	cases := map[string]http.HandlerFunc{
		"stored retryable internal": retryOnce(http.StatusInternalServerError, storedInternal),
		"processing conflict": retryOnce(http.StatusConflict,
			`{"ok":false,"error":{"code":"conflict","message":"still processing","retryable":true}}`),
		"internal not retryable": retryOnce(http.StatusInternalServerError,
			`{"ok":false,"error":{"code":"internal","message":"x","retryable":false}}`),
		"internal envelope on another status": retryOnce(http.StatusBadGateway,
			`{"ok":false,"error":{"code":"internal","message":"x","retryable":true}}`),
		"non-envelope 500": retryOnce(http.StatusInternalServerError, `<html>oops</html>`),
		"malformed 200":    retryOnce(http.StatusOK, `not json`),
	}
	for name, handler := range cases {
		t.Run(name, func(t *testing.T) {
			keys, bodies, _, retry := retryLastAfter(t, handler)
			if keys[1] != "first" || retry.IdempotencyKey != "first" {
				t.Fatalf("the retry must reuse the key: %q", keys[1])
			}
			if bodies[1] != bodies[0] {
				t.Fatalf("%s vs %s", bodies[0], bodies[1])
			}
		})
	}
}

// After a retryable internal 500 the CLI says how --retry-last treats the key and names a ready
// new key, without sending it. The CLI cannot tell whether the server stored the failure (a
// failed claim stores nothing and says "Retry later."), so the hint claims nothing about that;
// the server's own message says whether to check first.
func TestRetryableinternalfailureoffersanewkey(t *testing.T) {
	cases := map[string]string{
		"stored":   storedInternal,
		"unstored": `{"ok":false,"error":{"code":"internal","message":"The request could not be completed. Retry later.","retryable":true}}`,
	}
	for name, body := range cases {
		t.Run(name, func(t *testing.T) {
			_, _, first, retry := retryLastAfter(t, retryOnce(http.StatusInternalServerError, body))
			for _, want := range []string{"--retry-last alone reuses Idempotency-Key first", "--retry-last --idempotency-key="} {
				if !strings.Contains(first.Stderr, want) {
					t.Fatalf("missing %q in %q", want, first.Stderr)
				}
			}
			if strings.Contains(first.Stderr, "stored") {
				t.Fatal("the CLI cannot know the failure was stored:", first.Stderr)
			}
			offered := first.Stderr[strings.Index(first.Stderr, "--idempotency-key=")+len("--idempotency-key="):]
			offered = strings.Fields(offered)[0]
			if offered == "" || offered == "first" {
				t.Fatalf("offered key %q", offered)
			}
			if strings.Contains(retry.Stderr, "--idempotency-key=") {
				t.Fatal("a successful retry offers nothing:", retry.Stderr)
			}
		})
	}
}

func TestOnlyaretryableinternal500offersanewkey(t *testing.T) {
	cases := map[string]http.HandlerFunc{
		"processing conflict": retryOnce(http.StatusConflict,
			`{"ok":false,"error":{"code":"conflict","message":"still processing","retryable":true}}`),
		"internal not retryable": retryOnce(http.StatusInternalServerError,
			`{"ok":false,"error":{"code":"internal","message":"x","retryable":false}}`),
		"internal envelope on another status": retryOnce(http.StatusBadGateway,
			`{"ok":false,"error":{"code":"internal","message":"x","retryable":true}}`),
		"another retryable code on a 500": retryOnce(http.StatusInternalServerError,
			`{"ok":false,"error":{"code":"conflict","message":"x","retryable":true}}`),
		"non-envelope 500": retryOnce(http.StatusInternalServerError, `<html>oops</html>`),
	}
	for name, handler := range cases {
		t.Run(name, func(t *testing.T) {
			_, _, first, _ := retryLastAfter(t, handler)
			if strings.Contains(first.Stderr, "--idempotency-key=") {
				t.Fatal(first.Stderr)
			}
		})
	}
}

func TestRetrylastkeepskeyafteranetworkfailure(t *testing.T) {
	// The handler takes mu before it drops a connection, and the test takes it before reading
	// rec: a hijacked close gives the race detector no other happens-before edge.
	var mu sync.Mutex
	down := true
	opts, rec := harness(t, func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		drop := r.Method == http.MethodPost && down
		mu.Unlock()
		if drop {
			conn, _, err := w.(http.Hijacker).Hijack()
			if err != nil {
				t.Error(err)
				return
			}
			conn.Close()
			return
		}
		w.Write([]byte(okInvoke))
	})
	opts.IdempotencyKey = "first"
	if first := Run(context.Background(), opts); first.ExitCode != ExitInternal {
		t.Fatal(first.ExitCode, first.Stdout)
	}
	mu.Lock()
	sent := string(rec.Body)
	down = false
	mu.Unlock()
	opts.RetryLast = true
	opts.IdempotencyKey = ""
	opts.InputJSON = nil
	retry := Run(context.Background(), opts)
	mu.Lock()
	key, body := rec.Key, string(rec.Body)
	mu.Unlock()
	if retry.ExitCode != ExitOK || key != "first" || body != sent {
		t.Fatalf("exit %d, key %q, body %s: %s", retry.ExitCode, key, body, retry.Stderr)
	}
}

// A key the user passes wins over the one --retry-last stored, which is how a user who has
// checked the operation did not happen runs it again; the stored input is still replayed.
func TestRetrylastafterstoredfailureusesamanualkeyandthenreusesthenewkey(t *testing.T) {
	opts, rec := harness(t, retryOnce(http.StatusInternalServerError,
		`{"ok":false,"error":{"code":"internal","message":"x","retryable":true}}`))
	opts.IdempotencyKey = "first"
	_ = Run(context.Background(), opts)
	sent := string(rec.Body)
	opts.RetryLast = true
	opts.IdempotencyKey = "manual"
	opts.InputJSON = nil
	if res := Run(context.Background(), opts); res.ExitCode != ExitOK || rec.Key != "manual" || string(rec.Body) != sent {
		t.Fatalf("exit %d, key %q, body %s", res.ExitCode, rec.Key, rec.Body)
	}
	opts.IdempotencyKey = ""
	if res := Run(context.Background(), opts); res.ExitCode != ExitOK || rec.Key != "manual" {
		t.Fatalf("after a success the next retry reuses the key: exit %d, key %q", res.ExitCode, rec.Key)
	}
}
