//go:build linux

package main

import (
	"os"
	"testing"

	"golang.org/x/sys/unix"
)

// openPty opens a pseudo-terminal master whose window is cols columns wide.
func openPty(t *testing.T, cols uint16) *os.File {
	t.Helper()
	f, err := os.OpenFile("/dev/ptmx", os.O_RDWR|unix.O_NOCTTY, 0)
	if err != nil {
		t.Skipf("no pseudo-terminal: %v", err)
	}
	t.Cleanup(func() { f.Close() })
	if err := unix.IoctlSetWinsize(int(f.Fd()), unix.TIOCSWINSZ, &unix.Winsize{Row: 24, Col: cols}); err != nil {
		t.Skipf("cannot size the pseudo-terminal: %v", err)
	}
	return f
}

func TestTerminalWidth_readsTheTerminalColumns(t *testing.T) {
	if cols, ok := terminalWidth(openPty(t, 87)); !ok || cols != 87 {
		t.Fatalf("pty of 87 columns: %d %v", cols, ok)
	}
}

func TestTerminalWidth_terminalOfUnknownSizeIsNotUsed(t *testing.T) {
	if cols, ok := terminalWidth(openPty(t, 0)); ok || cols != 0 {
		t.Fatalf("pty of 0 columns: %d %v", cols, ok)
	}
}

func TestHelpWidth_realTerminalProbe(t *testing.T) {
	if got := helpWidth(Env{Stdout: openPty(t, 45)}); got != 60 {
		t.Fatalf("pty of 45 columns: width %d, want 60", got)
	}
	if got := helpWidth(Env{Stdout: openPty(t, 132)}); got != 132 {
		t.Fatalf("pty of 132 columns: width %d, want 132", got)
	}
}
