package main

import (
	"io"
	"os"

	"github.com/rawphp/capabilities-cli/internal/helpfmt"
	"golang.org/x/term"
)

// helpWidth is the line width human help wraps descriptions to: the terminal's columns
// (never fewer than helpfmt.MinLineWidth) when Stdout is a terminal, else
// helpfmt.DefaultLineWidth.
func helpWidth(env Env) int {
	size := env.TerminalWidth
	if size == nil {
		size = terminalWidth
	}
	cols, ok := size(env.Stdout)
	return helpfmt.LineWidth(cols, ok)
}

// terminalWidth reports the columns of the terminal w writes to. ok is false when w is
// not a terminal, or is one whose size is unknown.
func terminalWidth(w io.Writer) (columns int, ok bool) {
	f, isFile := w.(*os.File)
	if !isFile || !term.IsTerminal(int(f.Fd())) {
		return 0, false
	}
	cols, _, err := term.GetSize(int(f.Fd()))
	if err != nil || cols <= 0 {
		return 0, false
	}
	return cols, true
}
