//go:build darwin

package main

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"syscall"

	"golang.org/x/sys/unix"
)

const trashName = "Trash"

// moveToTrash moves path into the user's ~/.Trash using an exclusive rename
// (RENAME_EXCL), so a concurrent same-named trash entry is never silently
// overwritten. Cross-volume items are not moved — the caller reports the
// error and the user can fall back to permanent deletion.
func moveToTrash(path string) error {
	home, err := os.UserHomeDir()
	if err != nil {
		return err
	}
	trash := filepath.Join(home, ".Trash")
	if _, err := os.Stat(trash); err != nil {
		return fmt.Errorf("trash unavailable: %w", err)
	}
	base := filepath.Base(path)
	for i := 1; i <= 10000; i++ {
		name := base
		if i > 1 {
			name = fmt.Sprintf("%s %d", base, i)
		}
		dest := filepath.Join(trash, name)
		err := unix.RenameatxNp(unix.AT_FDCWD, path, unix.AT_FDCWD, dest, unix.RENAME_EXCL)
		switch {
		case err == nil:
			return nil
		case errors.Is(err, unix.EEXIST), errors.Is(err, unix.ENOTEMPTY):
			continue // name taken, try the next suffix
		case errors.Is(err, unix.ENOTSUP):
			// Filesystem without RENAME_EXCL support: fall back to a
			// probe-then-rename (tiny race window, unavoidable there).
			if _, lerr := os.Lstat(dest); lerr == nil {
				continue
			} else if !os.IsNotExist(lerr) {
				return fmt.Errorf("trash unavailable: %w", lerr)
			}
			return renameWithExdevHint(path, dest)
		case errors.Is(err, unix.EXDEV):
			return exdevError(path)
		default:
			return err
		}
	}
	return errors.New("could not find a free name in the trash")
}

func renameWithExdevHint(path, dest string) error {
	if err := os.Rename(path, dest); err != nil {
		if errors.Is(err, syscall.EXDEV) {
			return exdevError(path)
		}
		return err
	}
	return nil
}

func exdevError(path string) error {
	return fmt.Errorf("%s is on a different volume than your Trash — use D to delete permanently", filepath.Base(path))
}
