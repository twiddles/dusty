//go:build windows

package main

import (
	"os"
	"strings"
)

// diskSize returns the size to account for a scanned entry. On Windows the
// apparent size from the directory enumeration is used.
func diskSize(info os.FileInfo) int64 {
	return info.Size()
}

// deletePath converts an absolute path to \\?\ form so deletion bypasses
// Win32 normalization — otherwise a name with a trailing dot or space
// resolves to its stripped sibling and the wrong file gets deleted, and
// paths beyond MAX_PATH fail.
func deletePath(p string) string {
	if strings.HasPrefix(p, `\\?\`) {
		return p
	}
	if strings.HasPrefix(p, `\\`) {
		return `\\?\UNC\` + p[2:]
	}
	return `\\?\` + p
}
