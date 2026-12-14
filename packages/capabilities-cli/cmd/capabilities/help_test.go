package main

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/rawphp/capabilities-cli/internal/helpfmt"
)

func TestHelpauth(t *testing.T) {
	if !strings.Contains(CommandHelp("auth"), "login") {
		t.Fatal()
	}
}
func TestHelpcatalog(t *testing.T) {
	if !strings.Contains(CommandHelp("catalog"), "catalog") {
		t.Fatal()
	}
}
func TestHelpdescribe(t *testing.T) {
	if !strings.Contains(CommandHelp("describe"), "Schema") {
		t.Fatal()
	}
}
func TestHelprun(t *testing.T) {
	h := CommandHelp("run")
	if !strings.Contains(h, "Idempotency") || !strings.Contains(h, "Exit codes") {
		t.Fatal(h)
	}
}
func TestHelpmcpNotStdioBridge(t *testing.T) {
	// CLI MCP stdio hard-removed (ORI-791); help must not advertise a working bridge.
	if strings.Contains(CommandHelp("mcp"), "stdio") {
		t.Fatal(CommandHelp("mcp"))
	}
}
func TestHelpapprovals(t *testing.T) {
	if !strings.Contains(CommandHelp("approvals"), "accept") {
		t.Fatal()
	}
}
func TestHelpexitcodestable(t *testing.T) {
	if !strings.Contains(RootHelp(), "Exit codes") {
		t.Fatal()
	}
}
func TestHelpTokenStoreIsAFileNotAKeychain(t *testing.T) {
	root := RootHelp()
	auth := CommandHelp("auth")
	for _, h := range []string{root, auth} {
		if strings.Contains(strings.ToLower(h), "keychain") {
			t.Fatalf("help still claims a keychain:\n%s", h)
		}
	}
	if !strings.Contains(auth, "0600") || !strings.Contains(auth, ".config/capabilities") {
		t.Fatalf("auth help must describe the 0600 file under ~/.config/capabilities:\n%s", auth)
	}
}

func TestHelpexamplesdonotshowdomainlogic(t *testing.T) {
	h := RootHelp()
	if strings.Contains(h, "Eloquent") || strings.Contains(h, "DB::") {
		t.Fatal()
	}
	if !strings.Contains(h, "never embed domain") {
		t.Fatal(h)
	}
}

func TestCapabilityHelpHumanWiring(t *testing.T) {
	info := helpfmt.CapabilityInfo{
		Domain: "invoices",
		Verb:   "create",
		Name:   "create-invoice",
		InputSchema: map[string]any{
			"type":     "object",
			"required": []any{"customer_id"},
			"properties": map[string]any{
				"customer_id": map[string]any{"type": "integer"},
				"line_items":  map[string]any{"type": "array"},
			},
		},
	}
	text := CapabilityHelpHuman(info, helpfmt.DefaultLineWidth)
	if !strings.Contains(text, "INPUT") || !strings.Contains(text, "--customer-id") || !strings.Contains(text, "json-only") {
		t.Fatal(text)
	}
	raw := CapabilityHelpJSON(info)
	var env map[string]any
	if err := json.Unmarshal(raw, &env); err != nil {
		t.Fatal(err)
	}
	if env["ok"] != true {
		t.Fatal(env)
	}
	data := env["data"].(map[string]any)
	if data["kind"] != helpfmt.KindCapabilityHelp {
		t.Fatal(data["kind"])
	}
}

func TestDomainHelpWiring(t *testing.T) {
	verbs := []helpfmt.DomainVerb{{Verb: "create", Name: "create-invoice", Description: "Create"}}
	if !strings.Contains(DomainHelpHuman("invoices", verbs, helpfmt.DefaultLineWidth), "create-invoice") {
		t.Fatal()
	}
	raw := DomainHelpJSON("invoices", verbs)
	var env map[string]any
	if err := json.Unmarshal(raw, &env); err != nil {
		t.Fatal(err)
	}
	if env["ok"] != true {
		t.Fatal(env)
	}
}

func TestCommandHelpFallsBackToRootAndUnknownCommandsDoNotExist(t *testing.T) {
	if CommandHelp("unknown-cmd") != RootHelp() {
		t.Fatal("unknown command help must fall back to root help")
	}
	if CommandExists("not-a-real-command") {
		t.Fatal("unknown command must not exist")
	}
}
