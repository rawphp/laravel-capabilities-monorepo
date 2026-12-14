package main

import (
	"bytes"
	"io"
	"os"
	"strings"
	"testing"

	"github.com/rawphp/capabilities-cli/internal/api"
	"github.com/rawphp/capabilities-cli/internal/catalog"
	"github.com/rawphp/capabilities-cli/internal/helpfmt"
	"github.com/rawphp/capabilities-cli/internal/synth"
)

const longPeopleDescription = "Update the column mapping of a people import that is still in review. " +
	"Pass the import id from people.import.list and one entry per source column; " +
	"a column you leave out keeps its current mapping. The server rejects a mapping " +
	"to a field the import type does not have with validation_failed, and an import " +
	"that has already been committed with conflict. Mapping two columns to the same " +
	"field is allowed only for multi-value fields such as tags."

func peopleHelpEnv(t *testing.T, args []string, size func(io.Writer) (int, bool)) (int, string) {
	t.Helper()
	var out, errb bytes.Buffer
	idx := fakeIndex(synth.Entry{Name: "people.update", CLI: &synth.CLI{Domain: "people", Verb: "update"}})
	code := Execute(Env{
		Args:          args,
		Stdout:        &out,
		Stderr:        &errb,
		ConfigRoot:    t.TempDir(),
		Index:         idx,
		Summaries:     []catalog.CapabilitySummary{{Name: "people.update", Description: longPeopleDescription}},
		TerminalWidth: size,
		SchemaFor: func(string) (string, string, map[string]any, map[string]any) {
			return longPeopleDescription, "1", map[string]any{"type": "object"}, nil
		},
	})
	if code != api.ExitOK {
		t.Fatalf("exit=%d stderr=%s", code, errb.String())
	}
	return code, out.String()
}

func longestLine(text string) int {
	n := 0
	for _, l := range strings.Split(text, "\n") {
		n = max(n, len(l))
	}
	return n
}

func TestHelpWidth_terminalColumnsElse100(t *testing.T) {
	cases := []struct {
		name string
		size func(io.Writer) (int, bool)
		want int
	}{
		{"terminal", func(io.Writer) (int, bool) { return 88, true }, 88},
		{"narrow terminal", func(io.Writer) (int, bool) { return 30, true }, helpfmt.MinLineWidth},
		{"not a terminal", func(io.Writer) (int, bool) { return 0, false }, helpfmt.DefaultLineWidth},
		{"default probe on a buffer", nil, helpfmt.DefaultLineWidth},
	}
	for _, c := range cases {
		if got := helpWidth(Env{Stdout: &bytes.Buffer{}, TerminalWidth: c.size}); got != c.want {
			t.Errorf("%s: helpWidth = %d, want %d", c.name, got, c.want)
		}
	}
}

func TestHelpWidth_probesStdout(t *testing.T) {
	var seen io.Writer
	out := &bytes.Buffer{}
	helpWidth(Env{Stdout: out, TerminalWidth: func(w io.Writer) (int, bool) { seen = w; return 0, false }})
	if seen != out {
		t.Fatalf("probed %v, want stdout", seen)
	}
}

func TestDomainHelp_wrapsToTheTerminalWidth(t *testing.T) {
	_, out := peopleHelpEnv(t, []string{"people", "--help"}, func(io.Writer) (int, bool) { return 70, true })
	if n := longestLine(out); n > 70 {
		t.Fatalf("longest line %d > 70:\n%s", n, out)
	}
	if !strings.Contains(out, "\n                                            ") {
		t.Fatalf("expected continuation lines under the description column:\n%s", out)
	}
}

func TestDomainHelp_fitsTheNarrowestTerminal(t *testing.T) {
	_, out := peopleHelpEnv(t, []string{"people", "--help"}, func(io.Writer) (int, bool) { return 40, true })
	if n := longestLine(out); n > helpfmt.MinLineWidth {
		t.Fatalf("longest line %d > %d:\n%s", n, helpfmt.MinLineWidth, out)
	}
	if !strings.Contains(out, "  update           people.update\n      Update the column mapping") {
		t.Fatalf("expected the description under its row:\n%s", out)
	}
}

func TestDomainHelp_wrapsTo100WhenStdoutIsNotATerminal(t *testing.T) {
	_, out := peopleHelpEnv(t, []string{"people", "--help"}, nil)
	if n := longestLine(out); n > helpfmt.DefaultLineWidth || n <= 70 {
		t.Fatalf("longest line %d, want in (70, 100]:\n%s", n, out)
	}
}

func TestCapabilityHelp_titleAloneAndParagraphAtTheTerminalWidth(t *testing.T) {
	_, out := peopleHelpEnv(t, []string{"people", "update", "--help"}, func(io.Writer) (int, bool) { return 64, true })
	if !strings.HasPrefix(out, "people update\n\nUpdate the column mapping") {
		t.Fatalf("title then paragraph:\n%s", out)
	}
	head, _, _ := strings.Cut(out, "\n\nUSAGE:\n")
	if n := longestLine(head); n > 64 {
		t.Fatalf("paragraph line %d > 64:\n%s", n, head)
	}
}

func TestHelpJSON_ignoresTheWidth(t *testing.T) {
	narrow := func(io.Writer) (int, bool) { return 60, true }
	for _, args := range [][]string{{"people", "--help", "--json"}, {"people", "update", "--help", "--json"}} {
		_, out := peopleHelpEnv(t, args, narrow)
		if !strings.Contains(out, `"description": "`+longPeopleDescription+`"`) {
			t.Fatalf("%v: description must stay one whole string:\n%s", args, out)
		}
	}
}

func TestTerminalWidth_notATerminal(t *testing.T) {
	if cols, ok := terminalWidth(&bytes.Buffer{}); ok || cols != 0 {
		t.Fatalf("buffer: %d %v", cols, ok)
	}
	r, w, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	defer r.Close()
	defer w.Close()
	if cols, ok := terminalWidth(w); ok || cols != 0 {
		t.Fatalf("pipe: %d %v", cols, ok)
	}
	f, err := os.Create(t.TempDir() + "/out.txt")
	if err != nil {
		t.Fatal(err)
	}
	defer f.Close()
	if cols, ok := terminalWidth(f); ok || cols != 0 {
		t.Fatalf("file: %d %v", cols, ok)
	}
}
