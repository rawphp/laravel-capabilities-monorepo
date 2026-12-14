package helpfmt

import (
	"encoding/json"
	"strings"
	"testing"
)

// wideTableWidth is a line width with room for the INPUT table's DESCRIPTION column
// after a 15-character flag.
const wideTableWidth = 120

// longAgentDescription is a host-written description of about 500 characters, the kind
// People Hub's capabilities carry for agents.
func longAgentDescription(t *testing.T) string {
	t.Helper()
	desc := "Update the column mapping of a people import that is still in review. " +
		"Pass the import id from people.import.list and one entry per source column; " +
		"a column you leave out keeps its current mapping. The server rejects a mapping " +
		"to a field the import type does not have with validation_failed, and an import " +
		"that has already been committed with conflict. Mapping two columns to the same " +
		"field is allowed only for multi-value fields such as tags. Ask the uploader " +
		"before you change a mapping set by hand."
	if n := len(desc); n < 480 || n > 520 {
		t.Fatalf("fixture length %d, want about 500", n)
	}
	return desc
}

// assertWrapped checks that lines are at most width characters, that every line after
// the first is indented by exactly col spaces, and that the text from col onward, joined
// with single spaces, is want: no word split, none dropped, the order kept.
func assertWrapped(t *testing.T, lines []string, col, width int, want string) {
	t.Helper()
	if len(lines) < 2 {
		t.Fatalf("expected the description to wrap onto following lines: %q", lines)
	}
	parts := make([]string, 0, len(lines))
	for i, l := range lines {
		if len(l) > width {
			t.Fatalf("line %d longer than %d (%d): %q", i, width, len(l), l)
		}
		if len(l) <= col || l[col] == ' ' {
			t.Fatalf("line %d does not carry text from column %d: %q", i, col, l)
		}
		if i > 0 && strings.TrimSpace(l[:col]) != "" {
			t.Fatalf("continuation not indented to column %d: %q", col, l)
		}
		parts = append(parts, l[col:])
	}
	if got := strings.Join(parts, " "); got != want {
		t.Fatalf("description not printed whole:\n got %q\nwant %q", got, want)
	}
}

// domainVerbRows returns the VERBS section lines of domain help.
func domainVerbRows(t *testing.T, text string) []string {
	t.Helper()
	start := strings.Index(text, "VERBS:\n")
	end := strings.Index(text, "\nUSAGE:\n")
	if start < 0 || end < start {
		t.Fatalf("no VERBS section:\n%s", text)
	}
	return strings.Split(strings.TrimRight(text[start+len("VERBS:\n"):end], "\n"), "\n")
}

func TestLineWidth_terminalColumnsElseDefault(t *testing.T) {
	cases := []struct {
		name     string
		columns  int
		terminal bool
		want     int
	}{
		{"pipe or file", 0, false, 100},
		{"not a terminal ignores columns", 200, false, 100},
		{"terminal", 80, true, 80},
		{"wide terminal", 180, true, 180},
		{"terminal at the floor", 60, true, 60},
		{"narrow terminal is treated as 60", 40, true, 60},
		{"zero columns floor at 60", 0, true, 60},
	}
	for _, c := range cases {
		if got := LineWidth(c.columns, c.terminal); got != c.want {
			t.Errorf("%s: LineWidth(%d, %v) = %d, want %d", c.name, c.columns, c.terminal, got, c.want)
		}
	}
	if DefaultLineWidth != 100 || MinLineWidth != 60 {
		t.Fatalf("DefaultLineWidth=%d MinLineWidth=%d", DefaultLineWidth, MinLineWidth)
	}
}

func TestFormatHumanDomain_shortDescriptionIsOneLineAsToday(t *testing.T) {
	text := FormatHumanDomain("invoices", []DomainVerb{
		{Verb: "void", Name: "void-invoice", Description: "Void an invoice."},
		{Verb: "create", Name: "create-invoice", Description: "Create an invoice for a customer."},
	}, DefaultLineWidth)
	want := []string{
		"  create           create-invoice           Create an invoice for a customer.",
		"  void             void-invoice             Void an invoice.",
	}
	if got := domainVerbRows(t, text); strings.Join(got, "\n") != strings.Join(want, "\n") {
		t.Fatalf("rows:\n%s\nwant:\n%s", strings.Join(got, "\n"), strings.Join(want, "\n"))
	}
}

func TestFormatHumanDomain_longDescriptionWrapsUnderItsColumn(t *testing.T) {
	desc := longAgentDescription(t)
	text := FormatHumanDomain("people", []DomainVerb{
		{Verb: "update", Name: "people.update", Description: desc},
	}, DefaultLineWidth)
	rows := domainVerbRows(t, text)
	col := len("  update           people.update            ")
	if !strings.HasPrefix(rows[0], "  update           people.update            Update ") {
		t.Fatalf("first row: %q", rows[0])
	}
	assertWrapped(t, rows, col, DefaultLineWidth, desc)
}

func TestFormatHumanDomain_wrapsToTheGivenWidth(t *testing.T) {
	desc := longAgentDescription(t)
	rows := domainVerbRows(t, FormatHumanDomain("people", []DomainVerb{
		{Verb: "update", Name: "people.update", Description: desc},
	}, 72))
	assertWrapped(t, rows, len("  update           people.update            "), 72, desc)
}

func TestFormatHumanDomain_longVerbAndNameKeepOneSpaceAndAStraightColumn(t *testing.T) {
	desc := longAgentDescription(t)
	text := FormatHumanDomain("people", []DomainVerb{
		{Verb: "update-import-columns", Name: "people.update_import.columns", Description: desc},
		{Verb: "add", Name: "people.add", Description: "Add a person."},
	}, DefaultLineWidth)
	rows := domainVerbRows(t, text)
	// Verb (21 > 16) and name (28 > 24) both overflow their default widths.
	if rows[0] != "  add                   people.add                   Add a person." {
		t.Fatalf("short row must line up with the long one: %q", rows[0])
	}
	long := "  update-import-columns people.update_import.columns "
	if !strings.HasPrefix(rows[1], long) {
		t.Fatalf("long verb and name must each get one space before the next column: %q", rows[1])
	}
	assertWrapped(t, rows[1:], len(long), DefaultLineWidth, desc)
}

func TestFormatHumanDomain_narrowLinePutsDescriptionsUnderTheirRow(t *testing.T) {
	desc := longAgentDescription(t)
	for _, c := range []struct {
		name  string
		verbs []DomainVerb
		head  []string
	}{
		{
			// Default columns put DESCRIPTION at 44, leaving 16 of 60.
			name:  "default columns",
			verbs: []DomainVerb{{Verb: "update", Name: "people.update", Description: desc}},
			head:  []string{"  update           people.update"},
		},
		{
			// A long verb and name put DESCRIPTION at 53, leaving 7 of 60.
			name: "long verb and name",
			verbs: []DomainVerb{
				{Verb: "update-import-columns", Name: "people.update_import.columns", Description: desc},
				{Verb: "add", Name: "people.add", Description: "Add a person."},
			},
			head: []string{
				"  add                   people.add",
				"      Add a person.",
				"  update-import-columns people.update_import.columns",
			},
		},
	} {
		rows := domainVerbRows(t, FormatHumanDomain("people", c.verbs, MinLineWidth))
		if len(rows) <= len(c.head) || strings.Join(rows[:len(c.head)], "\n") != strings.Join(c.head, "\n") {
			t.Fatalf("%s: rows:\n%s\nwant to start with:\n%s", c.name, strings.Join(rows, "\n"), strings.Join(c.head, "\n"))
		}
		assertWrapped(t, rows[len(c.head):], len("      "), MinLineWidth, desc)
	}
}

func TestFormatHumanDomain_narrowLineKeepsEveryLineInsideTheWidth(t *testing.T) {
	desc := longAgentDescription(t)
	verb, name := "update-import-columns-now", "people.update_import.columns.mapped"
	shortVerbName := "people.add_from_import.with_columns"
	// Verb (25) and name (35) with their two-space indent and one space come to 63.
	if n := len(verb) + len(name); n <= MinLineWidth-3 {
		t.Fatalf("fixture verb+name is %d, want more than %d", n, MinLineWidth-3)
	}
	rows := domainVerbRows(t, FormatHumanDomain("people", []DomainVerb{
		{Verb: verb, Name: name, Description: desc},
		{Verb: "add", Name: shortVerbName, Description: "Add a person."},
	}, MinLineWidth))
	for i, row := range rows {
		if len(row) > MinLineWidth {
			t.Errorf("row %d is %d wide, over %d: %q", i, len(row), MinLineWidth, row)
		}
	}
	// The columns cannot fit, so verb and name sit one space apart, and a pair still
	// wider than the line puts the name on its own line.
	head := []string{
		"  add " + shortVerbName,
		"      Add a person.",
		"  " + verb,
		"    " + name,
	}
	if len(rows) <= len(head) || strings.Join(rows[:len(head)], "\n") != strings.Join(head, "\n") {
		t.Fatalf("rows:\n%s\nwant to start with:\n%s", strings.Join(rows, "\n"), strings.Join(head, "\n"))
	}
	assertWrapped(t, rows[len(head):], len("      "), MinLineWidth, desc)
}

func TestFormatHumanDomain_narrowLineKeepsColumnsThatExactlyFit(t *testing.T) {
	// Verb (22) and name (35) with their indent and one space come to exactly 60.
	verb, name := "update-import-columns!", "people.update_import.columns.mapped"
	rows := domainVerbRows(t, FormatHumanDomain("people", []DomainVerb{
		{Verb: verb, Name: name, Description: "Update the mapping."},
		{Verb: "add", Name: "people.add", Description: "Add a person."},
	}, MinLineWidth))
	want := []string{
		"  add                    people.add",
		"      Add a person.",
		"  " + verb + " " + name,
		"      Update the mapping.",
	}
	if len(want[2]) != MinLineWidth || strings.Join(rows, "\n") != strings.Join(want, "\n") {
		t.Fatalf("rows:\n%s\nwant:\n%s", strings.Join(rows, "\n"), strings.Join(want, "\n"))
	}
}

func TestFormatHumanDomain_narrowLineKeepsDashOnItsOwnLine(t *testing.T) {
	rows := domainVerbRows(t, FormatHumanDomain("meal", []DomainVerb{
		{Verb: "skip", Name: "skip_meal"},
	}, MinLineWidth))
	want := []string{"  skip             skip_meal", "      -"}
	if strings.Join(rows, "\n") != strings.Join(want, "\n") {
		t.Fatalf("rows: %q", rows)
	}
}

func TestFormatHumanDomain_straightColumnWhileItHasMinimumRoom(t *testing.T) {
	// DESCRIPTION at 44 leaves exactly 24 of 68: still one straight column.
	rows := domainVerbRows(t, FormatHumanDomain("invoices", []DomainVerb{
		{Verb: "void", Name: "void-invoice", Description: "Void an invoice."},
	}, 68))
	if len(rows) != 1 || rows[0] != "  void             void-invoice             Void an invoice." {
		t.Fatalf("rows: %q", rows)
	}
}

func TestFormatHumanDomain_undescribedVerbKeepsDash(t *testing.T) {
	rows := domainVerbRows(t, FormatHumanDomain("meal", []DomainVerb{
		{Verb: "skip", Name: "skip_meal", Description: "  \n "},
	}, DefaultLineWidth))
	if len(rows) != 1 || rows[0] != "  skip             skip_meal                -" {
		t.Fatalf("rows: %q", rows)
	}
}

func TestFormatHumanCapability_titleAloneThenDescriptionParagraph(t *testing.T) {
	desc := longAgentDescription(t)
	h := BuildCapabilityHelp(CapabilityInfo{
		Domain:      "people",
		Verb:        "update-import-columns",
		Name:        "people.update_import.columns",
		Description: desc,
	})
	text := FormatHumanCapability(h, DefaultLineWidth)
	head, _, ok := strings.Cut(text, "\n\nUSAGE:\n")
	if !ok {
		t.Fatalf("no USAGE section:\n%s", text)
	}
	title, para, ok := strings.Cut(head, "\n\n")
	if !ok {
		t.Fatalf("no paragraph after the title:\n%s", text)
	}
	if title != "people update-import-columns" {
		t.Fatalf("title line = %q, want the domain and verb alone", title)
	}
	assertWrapped(t, strings.Split(para, "\n"), 0, DefaultLineWidth, desc)
}

func TestFormatHumanCapability_descriptionParagraphWrapsToTheGivenWidth(t *testing.T) {
	desc := longAgentDescription(t)
	h := BuildCapabilityHelp(CapabilityInfo{Name: "people.update_import.columns", Description: desc})
	text := FormatHumanCapability(h, MinLineWidth)
	if !strings.HasPrefix(text, "people.update_import.columns\n\n") {
		t.Fatalf("run-path title must be the canonical name alone:\n%s", text)
	}
	head, _, _ := strings.Cut(text, "\n\nUSAGE:\n")
	_, para, _ := strings.Cut(head, "\n\n")
	assertWrapped(t, strings.Split(para, "\n"), 0, MinLineWidth, desc)
}

func TestFormatHumanCapability_shortOrNoDescription(t *testing.T) {
	h := BuildCapabilityHelp(CapabilityInfo{Domain: "invoices", Verb: "void", Name: "void-invoice", Description: "Void an invoice."})
	if text := FormatHumanCapability(h, DefaultLineWidth); !strings.HasPrefix(text, "invoices void\n\nVoid an invoice.\n\nUSAGE:\n") {
		t.Fatalf("short description:\n%s", text)
	}
	for _, desc := range []string{"", " \n\t "} {
		h := BuildCapabilityHelp(CapabilityInfo{Domain: "invoices", Verb: "void", Name: "void-invoice", Description: desc})
		if text := FormatHumanCapability(h, DefaultLineWidth); !strings.HasPrefix(text, "invoices void\n\nUSAGE:\n") {
			t.Fatalf("blank description %q must print the title alone:\n%s", desc, text)
		}
	}
}

func TestFormatHumanCapability_inputTableWrapsToTheGivenWidth(t *testing.T) {
	desc := longAgentDescription(t)
	schema := `{"type":"object","properties":{"id":{"type":"integer","description":` + mustJSON(t, desc) + `}}}`
	h := describedCapability(t, schema)
	narrow := inputTableLines(t, FormatHumanCapability(h, wideTableWidth))
	wide := inputTableLines(t, FormatHumanCapability(h, 160))
	col := strings.Index(narrow[0], "DESCRIPTION")
	assertWrapped(t, narrow[1:], col, wideTableWidth, desc)
	assertWrapped(t, wide[1:], col, 160, desc)
	if len(wide) >= len(narrow) {
		t.Fatalf("a wider line must take fewer rows: %d at 160, %d at %d", len(wide), len(narrow), wideTableWidth)
	}
}

func TestMachineHelp_descriptionsStayWholeStrings(t *testing.T) {
	desc := longAgentDescription(t)
	var dom struct {
		Data struct {
			Verbs []DomainVerb `json:"verbs"`
		} `json:"data"`
	}
	if err := json.Unmarshal(FormatMachineDomain("people", []DomainVerb{{Verb: "update", Name: "people.update", Description: desc}}), &dom); err != nil {
		t.Fatal(err)
	}
	if len(dom.Data.Verbs) != 1 || dom.Data.Verbs[0].Description != desc {
		t.Fatalf("domain --json description changed: %+v", dom.Data.Verbs)
	}
	var capb struct {
		Data struct {
			Description string `json:"description"`
		} `json:"data"`
	}
	h := BuildCapabilityHelp(CapabilityInfo{Domain: "people", Verb: "update", Name: "people.update", Description: desc})
	if err := json.Unmarshal(FormatMachineCapability(h), &capb); err != nil {
		t.Fatal(err)
	}
	if capb.Data.Description != desc {
		t.Fatalf("capability --json description changed: %q", capb.Data.Description)
	}
}
