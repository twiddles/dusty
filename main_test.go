package main

import (
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	tea "github.com/charmbracelet/bubbletea"
)

// ---------------------------------------------------------------------------
// Formatting
// ---------------------------------------------------------------------------

func TestFormatSize(t *testing.T) {
	cases := []struct {
		in   int64
		want string
	}{
		{0, "0 B"},
		{1, "1 B"},
		{1023, "1023 B"},
		{1024, "1.0 KiB"},
		{1536, "1.5 KiB"},
		{1048570, "1.0 MiB"}, // top sliver of the KiB range must roll over, not print 1024.0 KiB
		{1048576, "1.0 MiB"},
		{1073741824, "1.0 GiB"},
		{1099511627776, "1.0 TiB"},
		{5<<30 + 200<<20, "5.2 GiB"},
	}
	for _, c := range cases {
		if got := formatSize(c.in); got != c.want {
			t.Errorf("formatSize(%d) = %q, want %q", c.in, got, c.want)
		}
	}
}

func TestFormatCount(t *testing.T) {
	cases := []struct {
		in   int
		want string
	}{
		{0, "0"},
		{999, "999"},
		{1000, "1,000"},
		{48211, "48,211"},
		{1234567, "1,234,567"},
		{-1234, "-1,234"},
	}
	for _, c := range cases {
		if got := formatCount(c.in); got != c.want {
			t.Errorf("formatCount(%d) = %q, want %q", c.in, got, c.want)
		}
	}
}

func TestTrunc(t *testing.T) {
	if got := truncRight("hello", 10); got != "hello" {
		t.Errorf("truncRight no-op = %q", got)
	}
	if got := truncRight("hello world", 8); got != "hello w…" {
		t.Errorf("truncRight = %q", got)
	}
	if got := truncLeft("C:\\very\\long\\path", 9); got != "…ong\\path" {
		t.Errorf("truncLeft = %q", got)
	}
	if got := truncLeft("short", 10); got != "short" {
		t.Errorf("truncLeft no-op = %q", got)
	}
	if got := truncRight("x", 0); got != "" {
		t.Errorf("truncRight width 0 = %q", got)
	}
}

func TestCmpFold(t *testing.T) {
	if cmpFold("abc", "ABC") != 0 {
		t.Error("case-insensitive equality failed")
	}
	if cmpFold("Alpha", "beta") >= 0 {
		t.Error("Alpha should sort before beta")
	}
	if cmpFold("b", "ab") <= 0 {
		t.Error("b should sort after ab")
	}
	if cmpFold("ab", "abc") >= 0 {
		t.Error("prefix should sort first")
	}
}

func TestRenderBar(t *testing.T) {
	full := renderBar(100, 100, 10)
	if full != "▕██████████▏" {
		t.Errorf("full bar = %q", full)
	}
	empty := renderBar(0, 100, 10)
	if empty != "▕          ▏" {
		t.Errorf("empty bar = %q", empty)
	}
	// A non-zero size must never render fully empty.
	tiny := renderBar(1, 1<<40, 10)
	if tiny == empty {
		t.Error("non-zero size rendered as empty bar")
	}
	if renderBar(50, 0, 10) != empty {
		t.Error("zero max should render empty")
	}
}

// ---------------------------------------------------------------------------
// Scanner
// ---------------------------------------------------------------------------

func writeFile(t *testing.T, path string, size int) {
	t.Helper()
	if err := os.WriteFile(path, make([]byte, size), 0o644); err != nil {
		t.Fatal(err)
	}
}

// fsize returns the size the scanner accounts for a path (diskSize is
// apparent size on Windows, allocated blocks on Unix).
func fsize(t *testing.T, path string) int64 {
	t.Helper()
	info, err := os.Lstat(path)
	if err != nil {
		t.Fatal(err)
	}
	return diskSize(info)
}

// buildFixture creates:
//
//	root/
//	  a.txt        (100 B)
//	  big/
//	    b1.bin     (5000 B)
//	    b2.bin     (3000 B)
//	    nested/
//	      c.bin    (2000 B)
//	  empty/
//	  .hidden/
//	    h.bin      (700 B)
func buildFixture(t *testing.T) string {
	t.Helper()
	root := t.TempDir()
	writeFile(t, filepath.Join(root, "a.txt"), 100)
	for _, d := range []string{"big", filepath.Join("big", "nested"), "empty", ".hidden"} {
		if err := os.MkdirAll(filepath.Join(root, d), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	writeFile(t, filepath.Join(root, "big", "b1.bin"), 5000)
	writeFile(t, filepath.Join(root, "big", "b2.bin"), 3000)
	writeFile(t, filepath.Join(root, "big", "nested", "c.bin"), 2000)
	writeFile(t, filepath.Join(root, ".hidden", "h.bin"), 700)
	return root
}

func scanFixture(t *testing.T, root string, opts scanOptions) (*scanner, *DirInfo) {
	t.Helper()
	sc := newScanner(opts)
	node := &DirInfo{Name: root, IsDir: true}
	sc.root = node
	sc.scanDir(node, root)
	return sc, node
}

func findChild(d *DirInfo, name string) *DirInfo {
	for _, c := range d.Children {
		if c.Name == name {
			return c
		}
	}
	return nil
}

func TestScannerSizesAndCounts(t *testing.T) {
	root := buildFixture(t)
	aTxt := fsize(t, filepath.Join(root, "a.txt"))
	b1 := fsize(t, filepath.Join(root, "big", "b1.bin"))
	b2 := fsize(t, filepath.Join(root, "big", "b2.bin"))
	c := fsize(t, filepath.Join(root, "big", "nested", "c.bin"))
	h := fsize(t, filepath.Join(root, ".hidden", "h.bin"))
	want := aTxt + b1 + b2 + c + h

	sc, node := scanFixture(t, root, scanOptions{})

	if node.Size != want {
		t.Errorf("root size = %d, want %d", node.Size, want)
	}
	// 5 files + 4 dirs (big, nested, empty, .hidden)
	if node.Items != 9 {
		t.Errorf("root items = %d, want 9", node.Items)
	}
	if got := sc.files.Load(); got != 5 {
		t.Errorf("files counter = %d, want 5", got)
	}
	// root + big + nested + empty + .hidden
	if got := sc.dirs.Load(); got != 5 {
		t.Errorf("dirs counter = %d, want 5", got)
	}
	if got := sc.bytes.Load(); got != want {
		t.Errorf("bytes counter = %d, want %d", got, want)
	}

	big := findChild(node, "big")
	if big == nil || big.Size != b1+b2+c || big.Items != 4 {
		t.Fatalf("big = %+v, want size %d items 4", big, b1+b2+c)
	}
	nested := findChild(big, "nested")
	if nested == nil || nested.Size != c || nested.Items != 1 {
		t.Fatalf("nested = %+v, want size %d items 1", nested, c)
	}
	empty := findChild(node, "empty")
	if empty == nil || empty.Size != 0 || len(empty.Children) != 0 {
		t.Fatalf("empty dir not scanned correctly: %+v", empty)
	}
	if findChild(node, "a.txt").FullPath() != filepath.Join(root, "a.txt") {
		t.Error("FullPath reconstruction failed")
	}
}

func TestScannerNoHidden(t *testing.T) {
	root := buildFixture(t)
	h := fsize(t, filepath.Join(root, ".hidden", "h.bin"))
	sc, node := scanFixture(t, root, scanOptions{})
	fullSize := node.Size
	_ = sc

	_, node = scanFixture(t, root, scanOptions{noHidden: true})
	if findChild(node, ".hidden") != nil {
		t.Error(".hidden should be skipped with noHidden")
	}
	if node.Size != fullSize-h {
		t.Errorf("size with noHidden = %d, want %d", node.Size, fullSize-h)
	}
}

func TestScannerExclude(t *testing.T) {
	root := buildFixture(t)
	aTxt := fsize(t, filepath.Join(root, "a.txt"))
	h := fsize(t, filepath.Join(root, ".hidden", "h.bin"))
	_, node := scanFixture(t, root, scanOptions{excludes: []string{"big"}})
	if findChild(node, "big") != nil {
		t.Error("big should be excluded")
	}
	if node.Size != aTxt+h {
		t.Errorf("size with exclude = %d, want %d", node.Size, aTxt+h)
	}
}

func TestScannerThreadsClamp(t *testing.T) {
	// Explicit low values must be honored (spinning-disk advice in README).
	for _, tc := range []struct{ in, want int }{{1, 1}, {2, 2}, {3, 3}, {5, 5}, {200, 128}} {
		sc := newScanner(scanOptions{threads: tc.in})
		if got := cap(sc.sem); got != tc.want {
			t.Errorf("threads=%d -> pool %d, want %d", tc.in, got, tc.want)
		}
	}
	if got := cap(newScanner(scanOptions{}).sem); got < 4 {
		t.Errorf("default pool %d, want >= 4", got)
	}
}

func TestScannerSymlinkNotFollowed(t *testing.T) {
	root := buildFixture(t)
	// Create a cycle: root/big/loop -> root. Following it would recurse forever.
	link := filepath.Join(root, "big", "loop")
	if err := os.Symlink(root, link); err != nil {
		t.Skipf("cannot create symlinks on this system: %v", err)
	}
	_, node := scanFixture(t, root, scanOptions{})
	big := findChild(node, "big")
	loop := findChild(big, "loop")
	if loop == nil {
		t.Fatal("symlink entry missing")
	}
	if !loop.IsLink {
		t.Error("symlink not flagged IsLink")
	}
	if loop.IsDir || len(loop.Children) != 0 {
		t.Error("symlink was followed")
	}
}

func TestScannerUnreadableDir(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("chmod-based permission denial is not enforced on Windows")
	}
	root := buildFixture(t)
	locked := filepath.Join(root, "locked")
	if err := os.Mkdir(locked, 0o000); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { os.Chmod(locked, 0o755) })
	sc, node := scanFixture(t, root, scanOptions{})
	l := findChild(node, "locked")
	if l == nil || !l.Err {
		t.Error("unreadable dir should be flagged Err")
	}
	if sc.errs.Load() != 1 {
		t.Errorf("errs counter = %d, want 1", sc.errs.Load())
	}
	if countErrs(node) != 1 {
		t.Errorf("countErrs = %d, want 1", countErrs(node))
	}
}

// ---------------------------------------------------------------------------
// Tree operations
// ---------------------------------------------------------------------------

// makeTree builds a synthetic tree without touching the filesystem:
//
//	/root (dir)
//	  docs/  -> two files (300, 100)
//	  src/   -> one file (500)
//	  readme (50)
func makeTree() *DirInfo {
	root := &DirInfo{Name: string(filepath.Separator) + "root", IsDir: true}
	docs := &DirInfo{Name: "docs", IsDir: true, Parent: root}
	src := &DirInfo{Name: "src", IsDir: true, Parent: root}
	readme := &DirInfo{Name: "readme", Parent: root, Size: 50}
	d1 := &DirInfo{Name: "d1", Parent: docs, Size: 300}
	d2 := &DirInfo{Name: "d2", Parent: docs, Size: 100}
	s1 := &DirInfo{Name: "s1", Parent: src, Size: 500}
	docs.Children = []*DirInfo{d1, d2}
	src.Children = []*DirInfo{s1}
	root.Children = []*DirInfo{docs, src, readme}
	recalcUp(src)
	recalcUp(docs)
	return root
}

func TestRecalcUp(t *testing.T) {
	root := makeTree()
	if root.Size != 950 {
		t.Errorf("root size = %d, want 950", root.Size)
	}
	if root.Items != 6 {
		t.Errorf("root items = %d, want 6", root.Items)
	}
	docs := findChild(root, "docs")
	docs.Children = docs.Children[:1] // drop d2 (100 B)
	recalcUp(docs)
	if docs.Size != 300 || root.Size != 850 || root.Items != 5 {
		t.Errorf("after removal: docs=%d root=%d items=%d", docs.Size, root.Size, root.Items)
	}
}

func TestEnsureSorted(t *testing.T) {
	root := makeTree()
	ensureSorted(root, sortSizeDesc)
	if root.Children[0].Name != "src" || root.Children[2].Name != "readme" {
		t.Errorf("size desc order wrong: %s,%s,%s",
			root.Children[0].Name, root.Children[1].Name, root.Children[2].Name)
	}
	ensureSorted(root, sortNameAsc)
	if root.Children[0].Name != "docs" || root.Children[2].Name != "src" {
		t.Error("name asc order wrong")
	}
	// Stamp prevents redundant work: mutate order manually, same mode is a no-op.
	root.Children[0], root.Children[1] = root.Children[1], root.Children[0]
	ensureSorted(root, sortNameAsc)
	if root.Children[0].Name != "readme" {
		t.Error("ensureSorted should be a no-op when stamp matches")
	}
	root.sorted = 0
	ensureSorted(root, sortNameAsc)
	if root.Children[0].Name != "docs" {
		t.Error("re-sort after stamp reset failed")
	}
}

// ---------------------------------------------------------------------------
// Update loop
// ---------------------------------------------------------------------------

func browseModel() model {
	root := makeTree()
	m := model{
		rootPath:   root.Name,
		rootDir:    root,
		currentDir: root,
		sortBy:     sortSizeDesc,
		width:      80,
		height:     24,
	}
	ensureSorted(root, sortSizeDesc)
	return m
}

func key(s string) tea.KeyMsg {
	switch s {
	case "enter":
		return tea.KeyMsg{Type: tea.KeyEnter}
	case "left":
		return tea.KeyMsg{Type: tea.KeyLeft}
	case "esc":
		return tea.KeyMsg{Type: tea.KeyEsc}
	default:
		return tea.KeyMsg{Type: tea.KeyRunes, Runes: []rune(s)}
	}
}

func update(t *testing.T, m model, msgs ...tea.Msg) model {
	t.Helper()
	var next tea.Model = m
	for _, msg := range msgs {
		next, _ = next.Update(msg)
	}
	return next.(model)
}

func TestNavigation(t *testing.T) {
	m := browseModel()
	// sorted by size desc: src(500) docs(400) readme(50)
	m = update(t, m, key("j"))
	if m.cursor != 1 {
		t.Fatalf("cursor = %d, want 1", m.cursor)
	}
	m = update(t, m, key("enter")) // enter docs
	if m.currentDir.Name != "docs" || m.cursor != 0 {
		t.Fatalf("enter failed: dir=%s cursor=%d", m.currentDir.Name, m.cursor)
	}
	m = update(t, m, key("j"), key("left")) // back to root
	if m.currentDir.Name != string(filepath.Separator)+"root" {
		t.Fatalf("left failed: %s", m.currentDir.Name)
	}
	if m.cursor != 1 {
		t.Fatalf("cursor should restore to docs position, got %d", m.cursor)
	}
	// Cursor memory: re-entering docs should restore cursor 1.
	m = update(t, m, key("enter"))
	if m.currentDir.Name != "docs" || m.cursor != 1 {
		t.Fatalf("cursor memory failed: dir=%s cursor=%d", m.currentDir.Name, m.cursor)
	}
	// Entering a file must do nothing.
	m = update(t, m, key("left"), key("G"), key("enter"))
	if m.currentDir.Name != string(filepath.Separator)+"root" || m.cursor != 2 {
		t.Fatalf("enter on file changed state: dir=%s cursor=%d", m.currentDir.Name, m.cursor)
	}
	// g jumps back to top.
	m = update(t, m, key("g"))
	if m.cursor != 0 {
		t.Fatalf("g failed: cursor=%d", m.cursor)
	}
}

func TestCursorBounds(t *testing.T) {
	m := browseModel()
	m = update(t, m, key("k"), key("k"))
	if m.cursor != 0 {
		t.Errorf("cursor underflow: %d", m.cursor)
	}
	m = update(t, m, key("j"), key("j"), key("j"), key("j"))
	if m.cursor != 2 {
		t.Errorf("cursor overflow: %d", m.cursor)
	}
}

func TestSortTogglePreservesSelection(t *testing.T) {
	m := browseModel()
	m = update(t, m, key("j")) // select docs (400)
	sel := m.currentDir.Children[m.cursor]
	m = update(t, m, key("n")) // name asc: docs readme src
	if m.currentDir.Children[m.cursor] != sel {
		t.Error("selection lost after sort by name")
	}
	if m.sortBy != sortNameAsc {
		t.Errorf("sortBy = %v", m.sortBy)
	}
	m = update(t, m, key("n")) // reverse
	if m.sortBy != sortNameDesc {
		t.Errorf("sortBy after second n = %v", m.sortBy)
	}
	if m.currentDir.Children[m.cursor] != sel {
		t.Error("selection lost after name desc")
	}
	m = update(t, m, key("s"))
	if m.sortBy != sortSizeDesc {
		t.Errorf("sortBy after s = %v", m.sortBy)
	}
}

func TestDeleteFlow(t *testing.T) {
	m := browseModel()
	// Select docs (index 1 in size desc), request trash delete.
	m = update(t, m, key("j"), key("d"))
	if m.confirm == nil || m.confirm.permanent {
		t.Fatal("expected trash confirm state")
	}
	target := m.confirm.target
	if target.Name != "docs" {
		t.Fatalf("confirm target = %s", target.Name)
	}
	// Cancel.
	m = update(t, m, key("n"))
	if m.confirm != nil {
		t.Fatal("confirm should be cancelled")
	}
	// Confirm this time.
	m = update(t, m, key("d"), key("y"))
	if !m.deleting {
		t.Fatal("should be deleting after y")
	}
	// Simulate successful completion.
	m = update(t, m, deleteCompleteMsg{target: target, freed: 400, items: 3})
	if m.deleting {
		t.Fatal("deleting flag not cleared")
	}
	if findChild(m.currentDir, "docs") != nil {
		t.Fatal("docs not removed from tree")
	}
	if m.rootDir.Size != 550 {
		t.Errorf("root size after delete = %d, want 550", m.rootDir.Size)
	}
	if m.statusMsg == "" || m.statusErr {
		t.Errorf("expected success status, got %q err=%v", m.statusMsg, m.statusErr)
	}
	if m.cursor >= len(m.currentDir.Children) {
		t.Errorf("cursor out of bounds after delete: %d", m.cursor)
	}
}

func TestDeleteLargePermanentRequiresTypedName(t *testing.T) {
	m := browseModel()
	docs := findChild(m.rootDir, "docs")
	docs.Children[0].Size = 2 << 30 // make docs ~2 GiB
	recalcUp(docs)
	m.rootDir.sorted = 0
	ensureSorted(m.rootDir, sortSizeDesc)
	m = update(t, m, key("g"), key("D")) // docs is now largest -> index 0
	if m.confirm == nil || !m.confirm.needType {
		t.Fatal("large permanent delete must require typed confirmation")
	}
	// 'y' alone must NOT trigger it.
	m = update(t, m, key("y"))
	if m.deleting {
		t.Fatal("y must not confirm a typed-name delete")
	}
	// Wrong name + enter: still confirming.
	m = update(t, m, key("x"), key("enter"))
	if m.deleting || m.confirm == nil {
		t.Fatal("wrong typed name must not confirm")
	}
	// Esc cancels.
	m = update(t, m, key("esc"))
	if m.confirm != nil {
		t.Fatal("esc should cancel")
	}
}

func TestScanCompleteGenGuard(t *testing.T) {
	m := browseModel()
	m.scanGen = 2
	stale := &DirInfo{Name: "stale", IsDir: true}
	m = update(t, m, scanCompleteMsg{gen: 1, root: stale})
	if m.rootDir.Name == "stale" {
		t.Fatal("stale scan result must be ignored")
	}
	fresh := &DirInfo{Name: "fresh", IsDir: true}
	m.scanning = true
	m = update(t, m, scanCompleteMsg{gen: 2, root: fresh})
	if m.scanning || m.rootDir != fresh {
		t.Fatal("matching-gen scan result must be applied")
	}
}

func TestRescanComplete(t *testing.T) {
	m := browseModel()
	docs := findChild(m.rootDir, "docs")
	m.currentDir = docs
	m.scanning = true
	m.scanGen = 2
	m.rescanTarget = docs
	m.rescanSel = "n2"

	fresh := &DirInfo{Name: "docs", IsDir: true}
	n1 := &DirInfo{Name: "n1", Parent: fresh, Size: 10}
	n2 := &DirInfo{Name: "n2", Parent: fresh, Size: 20}
	fresh.Children = []*DirInfo{n1, n2}

	m = update(t, m, rescanCompleteMsg{gen: 2, target: docs, fresh: fresh})
	if m.scanning {
		t.Fatal("scanning flag not cleared")
	}
	if len(docs.Children) != 2 || docs.Children[0].Parent != docs {
		t.Fatal("children not spliced/re-parented")
	}
	if docs.Size != 30 {
		t.Errorf("docs size = %d, want 30", docs.Size)
	}
	if m.rootDir.Size != 580 {
		t.Errorf("root size = %d, want 580", m.rootDir.Size)
	}
	if m.currentDir.Children[m.cursor].Name != "n2" {
		t.Errorf("cursor should restore to n2, got %s", m.currentDir.Children[m.cursor].Name)
	}
}

func TestStatusClear(t *testing.T) {
	m := browseModel()
	_ = (&m).setStatus("hello", false)
	if m.statusMsg != "hello" {
		t.Fatal("status not set")
	}
	// Stale clear (older id) must not wipe a newer message.
	oldID := m.statusID
	_ = (&m).setStatus("newer", false)
	m = update(t, m, statusClearMsg{id: oldID})
	if m.statusMsg != "newer" {
		t.Fatal("stale clear removed newer status")
	}
	m = update(t, m, statusClearMsg{id: m.statusID})
	if m.statusMsg != "" {
		t.Fatal("status not cleared")
	}
}

func TestViewRenders(t *testing.T) {
	m := browseModel()
	m = update(t, m, tea.WindowSizeMsg{Width: 100, Height: 30})
	out := m.View()
	if out == "" {
		t.Fatal("empty view")
	}
	for _, want := range []string{"src", "docs", "readme", "Total"} {
		if !contains(out, want) {
			t.Errorf("view missing %q", want)
		}
	}
	// Help overlay renders and any key closes it.
	m = update(t, m, key("?"))
	if !m.showHelp || !contains(m.View(), "Navigate") {
		t.Fatal("help overlay missing")
	}
	m = update(t, m, key("j"))
	if m.showHelp {
		t.Fatal("help overlay should close on any key")
	}
	// Confirm modal renders.
	m = update(t, m, key("d"))
	if !contains(m.View(), trashName) {
		t.Error("confirm modal missing trash name")
	}
}

func contains(s, sub string) bool {
	return strings.Contains(s, sub)
}

func TestTypedConfirmAcceptsSpace(t *testing.T) {
	m := browseModel()
	docs := findChild(m.rootDir, "docs")
	docs.Name = "My Docs"
	docs.Children[0].Size = 2 << 30
	recalcUp(docs)
	m.rootDir.sorted = 0
	ensureSorted(m.rootDir, sortSizeDesc)
	m = update(t, m, key("g"), key("D"))
	if m.confirm == nil || !m.confirm.needType {
		t.Fatal("expected typed-name confirm")
	}
	// The ANSI input path delivers a plain space as KeySpace, not KeyRunes.
	m = update(t, m,
		tea.KeyMsg{Type: tea.KeyRunes, Runes: []rune("My")},
		tea.KeyMsg{Type: tea.KeySpace, Runes: []rune{' '}},
		tea.KeyMsg{Type: tea.KeyRunes, Runes: []rune("Docs")},
	)
	if m.confirm.typed != "My Docs" {
		t.Fatalf("typed = %q, want %q", m.confirm.typed, "My Docs")
	}
	m = update(t, m, key("enter"))
	if !m.deleting {
		t.Fatal("matching typed name with space must confirm the delete")
	}
}

func TestErrCountRefreshedAfterDelete(t *testing.T) {
	m := browseModel()
	bad := &DirInfo{Name: "locked", IsDir: true, Err: true, ErrSub: true, Parent: m.rootDir}
	m.rootDir.Children = append(m.rootDir.Children, bad)
	m.rootDir.sorted = 0
	recalcUp(m.rootDir)
	m.errCount = countErrs(m.rootDir)
	if m.errCount != 1 {
		t.Fatalf("setup: errCount = %d", m.errCount)
	}
	m = update(t, m, deleteCompleteMsg{target: bad, freed: 0, items: 1})
	if m.errCount != 0 {
		t.Errorf("errCount after deleting the Err node = %d, want 0", m.errCount)
	}
}

func TestRecalcUpInvalidatesAncestorSort(t *testing.T) {
	m := browseModel()
	// Root is stamped size-desc: src(500) docs(400) readme(50).
	if m.rootDir.Children[0].Name != "src" {
		t.Fatal("setup: expected src first")
	}
	// Delete the 500B file inside src; src drops to 0.
	src := findChild(m.rootDir, "src")
	s1 := src.Children[0]
	m = update(t, m, deleteCompleteMsg{target: s1, freed: 500, items: 1})
	if m.rootDir.sorted != 0 {
		t.Fatal("ancestor sort stamp should be invalidated after delete")
	}
	ensureSorted(m.rootDir, sortSizeDesc)
	if m.rootDir.Children[0].Name != "docs" || m.rootDir.Children[2].Name != "src" {
		t.Errorf("root order after re-sort: %s,%s,%s",
			m.rootDir.Children[0].Name, m.rootDir.Children[1].Name, m.rootDir.Children[2].Name)
	}
}

func TestErrSubMarkPropagatesDeep(t *testing.T) {
	root := buildFixture(t)
	if runtime.GOOS == "windows" {
		t.Skip("chmod-based permission denial is not enforced on Windows")
	}
	deep := filepath.Join(root, "big", "nested", "deeplocked")
	if err := os.Mkdir(deep, 0o000); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { os.Chmod(deep, 0o755) })
	_, node := scanFixture(t, root, scanOptions{})
	big := findChild(node, "big")
	if !big.ErrSub {
		t.Error("ErrSub should propagate from a deep unreadable dir to top-level ancestor")
	}
	if findChild(node, "empty").ErrSub {
		t.Error("ErrSub must not leak to unrelated siblings")
	}
}

func TestNarrowViewShowsNames(t *testing.T) {
	m := browseModel()
	m = update(t, m, tea.WindowSizeMsg{Width: 40, Height: 20})
	out := m.View()
	for _, want := range []string{"src", "docs", "readme"} {
		if !contains(out, want) {
			t.Errorf("40-col view missing name %q", want)
		}
	}
}

func TestDeleteSpinnerRendered(t *testing.T) {
	m := browseModel()
	m = update(t, m, key("d"), key("y"))
	if !m.deleting {
		t.Fatal("setup: expected deleting state")
	}
	if !contains(m.View(), "Deleting") {
		t.Error("view must show delete progress while deleting")
	}
}

// ---------------------------------------------------------------------------
// Force delete
// ---------------------------------------------------------------------------

func TestRemoveAllForceReadOnly(t *testing.T) {
	dir := t.TempDir()
	target := filepath.Join(dir, "victim")
	if err := os.MkdirAll(filepath.Join(target, "sub"), 0o755); err != nil {
		t.Fatal(err)
	}
	ro := filepath.Join(target, "sub", "readonly.pack")
	writeFile(t, ro, 10)
	if err := os.Chmod(ro, 0o444); err != nil {
		t.Fatal(err)
	}
	if err := removeAllForce(target); err != nil {
		t.Fatalf("removeAllForce failed: %v", err)
	}
	if _, err := os.Stat(target); !os.IsNotExist(err) {
		t.Fatal("target still exists")
	}
}
