//go:build !windows

package main

import (
	"os"
	"syscall"
)

// diskSize returns allocated disk usage (st_blocks × 512) like du/ncdu.
// This keeps totals honest for sparse files and zeroes out pseudo-files
// such as /proc/kcore, whose apparent size is ~128 TiB.
func diskSize(info os.FileInfo) int64 {
	if st, ok := info.Sys().(*syscall.Stat_t); ok {
		return st.Blocks * 512
	}
	return info.Size()
}

// deletePath is a no-op outside Windows.
func deletePath(p string) string {
	return p
}
