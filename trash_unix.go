//go:build !windows && !darwin

package main

import (
	"errors"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"syscall"
	"time"
)

const trashName = "Trash"

// moveToTrash implements the freedesktop.org trash specification for the
// home trash directory. Cross-device items are not moved (os.Rename fails)
// — the caller reports the error and the user can fall back to permanent
// deletion.
func moveToTrash(path string) error {
	abs, err := filepath.Abs(path)
	if err != nil {
		return err
	}
	dataHome := os.Getenv("XDG_DATA_HOME")
	if dataHome == "" {
		home, err := os.UserHomeDir()
		if err != nil {
			return err
		}
		dataHome = filepath.Join(home, ".local", "share")
	}
	filesDir := filepath.Join(dataHome, "Trash", "files")
	infoDir := filepath.Join(dataHome, "Trash", "info")
	if err := os.MkdirAll(filesDir, 0o700); err != nil {
		return err
	}
	if err := os.MkdirAll(infoDir, 0o700); err != nil {
		return err
	}

	base := filepath.Base(abs)
	name := base
	// The .trashinfo file is created exclusively, which also reserves the
	// name in files/ per the spec.
	var infoFile *os.File
	for i := 2; ; i++ {
		infoFile, err = os.OpenFile(filepath.Join(infoDir, name+".trashinfo"),
			os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
		if err == nil {
			break
		}
		if !os.IsExist(err) {
			return err
		}
		name = fmt.Sprintf("%s.%d", base, i)
	}

	escaped := (&url.URL{Path: abs}).EscapedPath()
	_, werr := fmt.Fprintf(infoFile, "[Trash Info]\nPath=%s\nDeletionDate=%s\n",
		escaped, time.Now().Format("2006-01-02T15:04:05"))
	cerr := infoFile.Close()
	if werr != nil || cerr != nil {
		os.Remove(infoFile.Name())
		if werr != nil {
			return werr
		}
		return cerr
	}

	if err := os.Rename(abs, filepath.Join(filesDir, name)); err != nil {
		os.Remove(infoFile.Name())
		if errors.Is(err, syscall.EXDEV) {
			return fmt.Errorf("%s is on a different filesystem than your home trash — use D to delete permanently", base)
		}
		return err
	}
	return nil
}
