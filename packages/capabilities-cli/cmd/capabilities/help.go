package main

import (
	"strings"

	"github.com/rawphp/capabilities-cli/internal/helpfmt"
	"github.com/rawphp/capabilities-cli/internal/run"
)

// RootHelp is the top-level help text.
// Lists reserved meta-commands and a short discovery pointer — not full schemas.
func RootHelp() string {
	return `capabilities — product capability CLI (HTTP client, D-016)

USAGE:
  capabilities <command> [flags]
  capabilities <domain> <verb> [flags]

RESERVED COMMANDS:
  auth         Login / logout / status (token file, mode 0600)
  catalog      List capabilities from the remote HTTP API
  describe     Show JSON Schema for a capability
  run          Validate locally, send Idempotency-Key, POST invoke
  approvals    Accept or reject pending approvals
  version      Print version
  self-update  Install the latest release of this binary (no auth)
  help         Show help

DISCOVERY:
  capabilities catalog                       domain index (human default)
  capabilities catalog --flat                 name → domain verb list
  capabilities catalog --json                 agent machine map (full rows)
  capabilities <domain> --help                list verbs under a domain
  capabilities <domain> <verb> --help         schema-first capability help (fields + pass mode)
  capabilities run <name>                     always works for unmapped / canonical names

FLAGS (common):
  --profile=NAME     Auth profile (default: default)
  --base-url=URL     Override deployment base URL
  --json             Print D-018 JSON envelopes
  --human            Short ok/fail summary on stderr (stdout stays the envelope)
  (globals may appear before or after the command: capabilities --profile=P --json catalog)

` + run.DocsExitCodes + `
` + `
NOTES:
  - Binary name is capabilities (not artisan / php artisan).
  - Single static Go binary; no Node or PHP required on the user machine.
  - No multi-language CLI matrix in v0.2 (Go only).
  - Local schema validation is UX only; server always re-validates.
  - Caller is server-derived from credentials — never spoof X-Capabilities-Caller.
  - Examples never embed domain business logic; they only call the HTTP API.
  - Root help does not dump full input/output schemas for the catalog.

EXAMPLES:
  capabilities auth login --base-url=https://app.example.com
  capabilities catalog                       # domains available on this deployment
  capabilities catalog --json                # agents: full capability map
  capabilities <domain> --help
  capabilities <domain> <verb> --help
  capabilities describe <name>
  capabilities run <name> --input='{...}' --json
  capabilities <domain> <verb> --human       # one-line success on stderr
`
}

// CommandHelp returns help for a top-level command.
func CommandHelp(cmd string) string {
	cmd = strings.TrimSpace(cmd)
	switch cmd {
	case "auth", "auth login", "auth logout", "auth status":
		return `auth — authenticate the CLI against a deployment

USAGE:
  capabilities auth login --base-url=URL [--token=PAT] [--code=OAUTH] [--profile=NAME] [--json]
  capabilities auth logout [--profile=NAME]
  capabilities auth status [--profile=NAME] [--json]
  capabilities auth list [--json]            list profiles (never prints tokens)

Tokens are stored in a file (mode 0600) under ~/.config/capabilities — never printed to stdout by default.
  --json   D-018 envelope (login: result or {ok:false,error}; status: one profile; list: {profiles:[…]}) — never includes tokens
`
	case "catalog":
		return `catalog — discover capabilities from GET /capabilities

USAGE:
  capabilities catalog [--json|--flat] [--include-schemas] [--no-cache] [--refresh] [--profile=NAME]

MODES:
  (default)   Human domain index — domains + verb counts + next steps
  --flat      Name → domain verb lines (previous human default)
  --json      Agent machine envelope (mapped_command; compact unless --include-schemas)
  --include-schemas  With list/JSON: include input_schema/output_schema (one round-trip for agents)

Unauthenticated or empty synthesis:
  No synthesizable domains yet — use auth status, catalog --json, or run <name>.
`
	case "describe":
		return `describe — fetch JSON Schema for one capability

USAGE:
  capabilities describe <name> [--json] [--no-cache] [--profile=NAME]
`
	case "run":
		return `run — local JSON Schema validate, ensure Idempotency-Key, POST /capabilities/{name}

USAGE:
  capabilities run <name> --input=JSON|--input-file=PATH [flags]

FLAGS:
  --input=JSON
  --input-file=PATH
  --idempotency-key=KEY   manual key (default: new UUID)
  --retry-last            reuse last Idempotency-Key (and input, if none given) after network failure;
                          with --idempotency-key, the last input under that key instead
  --no-cache              re-fetch schema
  --json                  print D-018 envelope (stdout always envelope; flag kept for agents)
  --human                 short ok/fail summary on stderr (stdout stays the envelope)
  --profile=NAME
  --base-url=URL

` + run.DocsExitCodes
	case "approvals":
		return `approvals — accept or reject pending approvals via HTTP

USAGE:
  capabilities approvals accept <id>
  capabilities approvals reject <id>
`
	case "version":
		return `version — print CLI version

USAGE:
  capabilities version
`
	case "self-update":
		return `self-update — download and replace this binary from GitHub Releases

USAGE:
  capabilities self-update [--json]

FLAGS:
  --json    Print a D-018 envelope on stdout: {"ok":true,"data":{"outcome",...}}
            or {"ok":false,"error":{"code":"internal","message",...}}

BEHAVIOUR:
  - Fetches the latest release of rawphp/capabilities-cli (darwin/linux only)
  - Verifies checksums.txt before replace (fail closed on missing/mismatch)
  - Atomic replace of this executable when the install path is writable
  - Already up-to-date → exit 0 with a short message
  - Non-interactive; does not touch auth/session stores

If the install path is not writable, reinstall via scripts/install.sh into a
directory you own (CAPABILITIES_INSTALL_DIR, default ~/.local/bin).
`
	case "help":
		return RootHelp()
	default:
		return RootHelp()
	}
}

// KnownCommands lists first-class commands for discovery tests.
// Note: "mcp" is a reserved synth domain token forever but is not a runnable command
// (CLI MCP stdio was hard-removed; product MCP is server-side via laravel/mcp).
var KnownCommands = []string{
	"auth", "auth login", "auth logout", "auth status",
	"catalog", "describe", "run", "approvals", "version", "self-update", "help",
}

// CommandExists reports whether a command is registered.
func CommandExists(name string) bool {
	for _, c := range KnownCommands {
		if c == name {
			return true
		}
	}
	return false
}

// CapabilityHelpHuman formats schema-driven human capability help (INPUT table, OUTPUT, examples).
// Domain/Verb empty → run <name> usage (domain/verb null in machine form).
// Descriptions wrap to width (see helpWidth).
func CapabilityHelpHuman(info helpfmt.CapabilityInfo, width int) string {
	return helpfmt.FormatHumanCapability(helpfmt.BuildCapabilityHelp(info), width)
}

// CapabilityHelpJSON returns the machine capability_help envelope for --help --json (stdout; no invoke).
func CapabilityHelpJSON(info helpfmt.CapabilityInfo) []byte {
	return helpfmt.FormatMachineCapability(helpfmt.BuildCapabilityHelp(info))
}

// DomainHelpHuman lists domain verbs with their canonical names and descriptions,
// wrapped to width (see helpWidth).
func DomainHelpHuman(domain string, verbs []helpfmt.DomainVerb, width int) string {
	return helpfmt.FormatHumanDomain(domain, verbs, width)
}

// DomainHelpJSON returns the machine domain_help list envelope (--json).
func DomainHelpJSON(domain string, verbs []helpfmt.DomainVerb) []byte {
	return helpfmt.FormatMachineDomain(domain, verbs)
}
