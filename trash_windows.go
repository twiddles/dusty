//go:build windows

package main

import (
	"errors"
	"fmt"
	"path/filepath"
	"strings"
	"syscall"
	"unsafe"
)

const trashName = "Recycle Bin"

var (
	shell32                = syscall.NewLazyDLL("shell32.dll")
	procSHFileOperationW   = shell32.NewProc("SHFileOperationW")
	procSHQueryRecycleBinW = shell32.NewProc("SHQueryRecycleBinW")
)

// shFileOpStructW mirrors SHFILEOPSTRUCTW with 64-bit natural alignment
// (matches the pack(8) layout used by the Windows headers on amd64/arm64).
type shFileOpStructW struct {
	hwnd                  uintptr
	wFunc                 uint32
	pFrom                 *uint16
	pTo                   *uint16
	fFlags                uint16
	fAnyOperationsAborted int32
	hNameMappings         uintptr
	lpszProgressTitle     *uint16
}

type shQueryRBInfo struct {
	cbSize      uint32
	_           uint32 // alignment padding (pack(8) on 64-bit)
	i64Size     int64
	i64NumItems int64
}

const (
	_FO_DELETE          = 3
	_FOF_NOCONFIRMATION = 0x0010
	_FOF_ALLOWUNDO      = 0x0040
	_FOF_SILENT         = 0x0004
	_FOF_NOERRORUI      = 0x0400
)

// hasRecycleBin reports whether the volume containing path has a usable
// Recycle Bin. Without this check, FOF_ALLOWUNDO silently falls back to a
// PERMANENT delete on volumes without one (mapped network drives, FAT32
// sticks), while the UI would report the item as recoverable.
func hasRecycleBin(path string) bool {
	vol := filepath.VolumeName(path)
	if vol == "" {
		return false
	}
	root, err := syscall.UTF16PtrFromString(vol + `\`)
	if err != nil {
		return false
	}
	info := shQueryRBInfo{cbSize: uint32(unsafe.Sizeof(shQueryRBInfo{}))}
	hr, _, _ := procSHQueryRecycleBinW.Call(
		uintptr(unsafe.Pointer(root)),
		uintptr(unsafe.Pointer(&info)),
	)
	return hr == 0 // S_OK
}

// moveToTrash sends path to the Windows Recycle Bin.
func moveToTrash(path string) error {
	base := filepath.Base(path)
	if strings.HasSuffix(base, ".") || strings.HasSuffix(base, " ") {
		// Win32 normalization strips trailing dots/spaces, so the shell
		// would recycle the stripped SIBLING name instead of this item.
		return errors.New("name ends with '.' or ' ' and cannot be recycled — use D to delete permanently")
	}
	abs, err := filepath.Abs(path)
	if err != nil {
		return err
	}
	if !hasRecycleBin(abs) {
		return errors.New("this volume has no Recycle Bin — use D to delete permanently")
	}
	// SHFileOperationW takes a double-NUL-terminated UTF-16 list.
	from, err := syscall.UTF16FromString(abs)
	if err != nil {
		return err
	}
	from = append(from, 0)

	op := shFileOpStructW{
		wFunc:  _FO_DELETE,
		pFrom:  &from[0],
		fFlags: _FOF_ALLOWUNDO | _FOF_NOCONFIRMATION | _FOF_SILENT | _FOF_NOERRORUI,
	}
	ret, _, _ := procSHFileOperationW.Call(uintptr(unsafe.Pointer(&op)))
	if ret != 0 {
		return fmt.Errorf("recycle bin operation failed (code 0x%x); try D for permanent delete", ret)
	}
	if op.fAnyOperationsAborted != 0 {
		return errors.New("recycle bin operation was aborted")
	}
	return nil
}
