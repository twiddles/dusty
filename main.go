package main

import (
	"cmp"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unicode"
	"unicode/utf8"

	tea "github.com/charmbracelet/bubbletea"
	"github.com/charmbracelet/lipgloss"
	"github.com/mattn/go-runewidth"
)

// version is injected at release time via -ldflags "-X main.version=...".
var version = "dev"

// DirInfo is one node of the scanned tree. Name holds only the base name
// (the root node holds the absolute path); full paths are reconstructed on
// demand via FullPath, which keeps memory flat on multi-million-file trees.
type DirInfo struct {
	Name       string
	Size       int64
	Children   []*DirInfo
	Parent     *DirInfo
	Items      int32 // cumulative number of descendants (dirs only)
	LastCursor int32 // remembered cursor position when re-entering
	IsDir      bool
	IsLink     bool
	Err        bool  // ReadDir/Info failed; contents excluded from totals
	ErrSub     bool  // this node or anything below it has Err set
	sorted     uint8 // sortMode this node's Children are currently in (0 = unsorted)
}

// FullPath rebuilds the absolute path by walking the parent chain.
func (d *DirInfo) FullPath() string {
	if d.Parent == nil {
		return d.Name
	}
	return filepath.Join(d.Parent.FullPath(), d.Name)
}

type sortMode uint8

const (
	sortSizeDesc sortMode = iota + 1
	sortSizeAsc
	sortNameAsc
	sortNameDesc
)

func (s sortMode) String() string {
	switch s {
	case sortSizeAsc:
		return "size ▲"
	case sortNameAsc:
		return "name ▲"
	case sortNameDesc:
		return "name ▼"
	default:
		return "size ▼"
	}
}

// ---------------------------------------------------------------------------
// Scanner
// ---------------------------------------------------------------------------

type scanOptions struct {
	threads  int
	noHidden bool
	excludes []string
}

type topItem struct {
	name  string
	size  int64
	isDir bool
}

// scanner walks a directory tree with a bounded pool of goroutines.
// Progress is published only through atomics and a mutex-guarded snapshot of
// completed top-level entries — the live tree is never shared with the UI.
type scanner struct {
	sem     chan struct{}
	opts    scanOptions
	root    *DirInfo
	files   atomic.Int64
	dirs    atomic.Int64
	bytes   atomic.Int64
	errs    atomic.Int64
	curPath atomic.Value // string: directory currently being read
	mu      sync.Mutex
	done    []topItem // completed direct children of the root
}

func newScanner(opts scanOptions) *scanner {
	n := opts.threads
	if n <= 0 {
		// Default: 4×CPU, floored at 4.
		n = min(max(runtime.GOMAXPROCS(0)*4, 4), 128)
	} else {
		// Honor explicit values — 1-3 matter on spinning disks.
		n = min(n, 128)
	}
	return &scanner{sem: make(chan struct{}, n), opts: opts}
}

func (s *scanner) skip(name string) bool {
	if s.opts.noHidden && strings.HasPrefix(name, ".") {
		return true
	}
	for _, pat := range s.opts.excludes {
		if ok, _ := filepath.Match(pat, name); ok {
			return true
		}
	}
	return false
}

func (s *scanner) noteTop(name string, size int64, isDir bool) {
	s.mu.Lock()
	s.done = append(s.done, topItem{name, size, isDir})
	s.mu.Unlock()
}

// topSnapshot returns the largest completed top-level entries so far.
func (s *scanner) topSnapshot(n int) []topItem {
	s.mu.Lock()
	items := make([]topItem, len(s.done))
	copy(items, s.done)
	s.mu.Unlock()
	slices.SortFunc(items, func(a, b topItem) int { return cmp.Compare(b.size, a.size) })
	if len(items) > n {
		items = items[:n]
	}
	return items
}

// scanDir populates node from the directory at path. Each directory's
// Children slice is written by exactly one goroutine; a parent only reads a
// child's totals after WaitGroup synchronization, so the tree needs no locks.
func (s *scanner) scanDir(node *DirInfo, path string) {
	s.curPath.Store(path)
	entries, err := os.ReadDir(path)
	if err != nil {
		node.Err = true
		node.ErrSub = true
		s.errs.Add(1)
		return
	}
	s.dirs.Add(1)

	var wg sync.WaitGroup
	for _, e := range entries {
		name := e.Name()
		if s.skip(name) {
			continue
		}
		child := &DirInfo{Name: name, Parent: node}
		typ := e.Type()
		switch {
		case typ&(os.ModeSymlink|os.ModeIrregular) != 0:
			// Symlinks, junctions and other reparse points are recorded as
			// leaves and never followed: no cycles, no double counting, and
			// deletes can never reach outside the scanned tree.
			child.IsLink = true
			if info, ierr := e.Info(); ierr == nil {
				child.Size = diskSize(info)
			}
			s.files.Add(1)
			s.bytes.Add(child.Size)
			if node == s.root {
				s.noteTop(child.Name, child.Size, false)
			}
		case e.IsDir():
			child.IsDir = true
			childPath := filepath.Join(path, name)
			select {
			case s.sem <- struct{}{}:
				wg.Add(1)
				go func(c *DirInfo, p string) {
					defer wg.Done()
					defer func() { <-s.sem }()
					s.scanDir(c, p)
				}(child, childPath)
			default:
				// Pool saturated: recurse inline so we never deadlock and
				// never spawn unbounded goroutines.
				s.scanDir(child, childPath)
			}
		default:
			// entry.Info() reuses metadata from the directory read where the
			// OS provides it (free on Windows) and has lstat semantics.
			if info, ierr := e.Info(); ierr == nil {
				child.Size = diskSize(info)
				s.files.Add(1)
				s.bytes.Add(child.Size)
			} else {
				child.Err = true
				child.ErrSub = true
				s.errs.Add(1)
			}
			if node == s.root {
				s.noteTop(child.Name, child.Size, false)
			}
		}
		node.Children = append(node.Children, child)
	}
	wg.Wait()

	var total int64
	var items int32
	errSub := node.Err
	for _, c := range node.Children {
		total += c.Size
		items += 1 + c.Items
		errSub = errSub || c.ErrSub
	}
	node.Size = total
	node.Items = items
	node.ErrSub = errSub
	if node.Parent != nil && node.Parent == s.root {
		s.noteTop(node.Name, node.Size, true)
	}
}

// countErrs walks the tree counting unreadable nodes.
func countErrs(d *DirInfo) int {
	if d == nil {
		return 0
	}
	n := 0
	if d.Err {
		n++
	}
	for _, c := range d.Children {
		n += countErrs(c)
	}
	return n
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

type scanCompleteMsg struct {
	gen  int
	root *DirInfo
	err  error
}

type rescanCompleteMsg struct {
	gen    int
	target *DirInfo
	fresh  *DirInfo
}

type scanTickMsg struct{ gen int }

type deleteCompleteMsg struct {
	target    *DirInfo
	err       error
	freed     int64
	items     int32
	permanent bool
}

type deleteTickMsg struct{ gen int }

type statusClearMsg struct{ id int }

// ---------------------------------------------------------------------------
// Styles
// ---------------------------------------------------------------------------

var spinnerFrames = []string{"⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"}

var (
	titleStyle = lipgloss.NewStyle().
			Bold(true).
			Foreground(lipgloss.Color("#FAFAFA")).
			Background(lipgloss.Color("#7D56F4")).
			Padding(0, 1)

	dirStyle = lipgloss.NewStyle().
			Foreground(lipgloss.AdaptiveColor{Light: "#027A48", Dark: "#04B575"}).
			Bold(true)

	linkStyle = lipgloss.NewStyle().
			Foreground(lipgloss.AdaptiveColor{Light: "#175CD3", Dark: "#53B1FD"})

	sizeStyle = lipgloss.NewStyle().
			Foreground(lipgloss.AdaptiveColor{Light: "#B54708", Dark: "#FFA500"}).
			Bold(true)

	barStyle = lipgloss.NewStyle().
			Foreground(lipgloss.AdaptiveColor{Light: "#7D56F4", Dark: "#9D7CFF"})

	selectedStyle = lipgloss.NewStyle().
			Background(lipgloss.AdaptiveColor{Light: "#D9D9D9", Dark: "#3A3A3A"}).
			Foreground(lipgloss.AdaptiveColor{Light: "#000000", Dark: "#FFFFFF"})

	errorStyle = lipgloss.NewStyle().
			Foreground(lipgloss.AdaptiveColor{Light: "#B42318", Dark: "#FF5555"}).
			Bold(true)

	okStyle = lipgloss.NewStyle().
		Foreground(lipgloss.AdaptiveColor{Light: "#027A48", Dark: "#04B575"})

	helpStyle = lipgloss.NewStyle().
			Foreground(lipgloss.AdaptiveColor{Light: "#6E6E6E", Dark: "#8A8A8A"})

	dimStyle = lipgloss.NewStyle().
			Foreground(lipgloss.AdaptiveColor{Light: "#6E6E6E", Dark: "#8A8A8A"})

	modalStyle = lipgloss.NewStyle().
			Border(lipgloss.RoundedBorder()).
			BorderForeground(lipgloss.AdaptiveColor{Light: "#7D56F4", Dark: "#9D7CFF"}).
			Padding(1, 2)
)

// fullBlocks is sliced by byte offset (each █ is 3 bytes) to build bars
// without per-frame strings.Repeat allocations.
var fullBlocks = strings.Repeat("█", 64)

// eighthBlocks[i] is the partial cell for i/8 fill (index 0 unused).
var eighthBlocks = []string{"", "▏", "▎", "▍", "▌", "▋", "▊", "▉"}

// renderBar draws size relative to the largest sibling with 1/8-cell
// resolution, so relative magnitudes stay readable even in flat directories.
func renderBar(size, maxSize int64, width int) string {
	if width < 1 {
		return ""
	}
	filled8 := 0
	if maxSize > 0 && size > 0 {
		filled8 = int(float64(size) / float64(maxSize) * float64(width*8))
		filled8 = min(max(filled8, 1), width*8) // never render a >0 item as empty
	}
	full := filled8 / 8
	rem := filled8 % 8
	var b strings.Builder
	b.Grow(width*3 + 6)
	b.WriteString("▕")
	b.WriteString(fullBlocks[:3*min(full, width)])
	used := full
	if rem > 0 && full < width {
		b.WriteString(eighthBlocks[rem])
		used++
	}
	for i := used; i < width; i++ {
		b.WriteByte(' ')
	}
	b.WriteString("▏")
	return b.String()
}

// ---------------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------------

type confirmState struct {
	target    *DirInfo
	permanent bool
	needType  bool // large permanent deletes require typing the name
	typed     string
}

type model struct {
	rootPath string
	opts     scanOptions

	rootDir    *DirInfo
	currentDir *DirInfo
	cursor     int
	scroll     int

	scanning     bool
	rescanTarget *DirInfo // non-nil while a subtree rescan is running
	rescanSel    string   // selected name to restore after rescan
	scanGen      int
	sc           *scanner
	scanError    error
	startTime    time.Time
	spinnerIdx   int
	errCount     int

	width  int
	height int

	sortBy sortMode

	statusMsg string
	statusErr bool
	statusID  int

	confirm  *confirmState
	deleting bool
	delName  string
	delSpin  int
	delGen   int

	showHelp bool
}

func initialModel(absPath string, opts scanOptions) model {
	return model{
		rootPath:  absPath,
		opts:      opts,
		scanning:  true,
		scanGen:   1,
		sc:        newScanner(opts),
		startTime: time.Now(),
		sortBy:    sortSizeDesc,
	}
}

func (m model) Init() tea.Cmd {
	return tea.Batch(scanCmd(m.sc, m.rootPath, m.scanGen), tickScan(m.scanGen))
}

func tickScan(gen int) tea.Cmd {
	return tea.Tick(100*time.Millisecond, func(time.Time) tea.Msg {
		return scanTickMsg{gen}
	})
}

func tickDelete(gen int) tea.Cmd {
	return tea.Tick(100*time.Millisecond, func(time.Time) tea.Msg {
		return deleteTickMsg{gen}
	})
}

func scanCmd(sc *scanner, path string, gen int) tea.Cmd {
	return func() tea.Msg {
		info, err := os.Stat(path)
		if err != nil {
			return scanCompleteMsg{gen: gen, err: err}
		}
		root := &DirInfo{Name: path, IsDir: info.IsDir()}
		sc.root = root
		if root.IsDir {
			sc.scanDir(root, path)
		} else {
			root.Size = info.Size()
		}
		return scanCompleteMsg{gen: gen, root: root}
	}
}

func rescanCmd(sc *scanner, target *DirInfo, gen int) tea.Cmd {
	path := target.FullPath()
	return func() tea.Msg {
		fresh := &DirInfo{Name: target.Name, IsDir: true}
		sc.root = fresh
		sc.scanDir(fresh, path)
		return rescanCompleteMsg{gen: gen, target: target, fresh: fresh}
	}
}

func deleteCmd(target *DirInfo, permanent bool) tea.Cmd {
	path := target.FullPath()
	freed := target.Size
	items := target.Items
	if items == 0 {
		items = 1
	}
	return func() tea.Msg {
		err := validateDeletePath(target)
		if err == nil {
			if permanent {
				err = removeAllForce(path)
			} else {
				err = moveToTrash(path)
			}
		}
		return deleteCompleteMsg{target: target, err: err, freed: freed, items: items, permanent: permanent}
	}
}

// validateDeletePath re-checks the on-disk path against the scanned tree
// before deleting. The scan may be arbitrarily stale: if an intermediate
// directory has been replaced by a symlink (or the target itself changed
// type), deleting the remembered path string could reach outside the
// scanned tree.
func validateDeletePath(target *DirInfo) error {
	var chain []*DirInfo
	for n := target; n != nil; n = n.Parent {
		chain = append(chain, n)
	}
	p := chain[len(chain)-1].Name // scan root (absolute path)
	for i := len(chain) - 2; i >= 0; i-- {
		n := chain[i]
		p = filepath.Join(p, n.Name)
		info, err := os.Lstat(p)
		if err != nil {
			return fmt.Errorf("%s no longer exists — press r to rescan", n.Name)
		}
		isLink := info.Mode()&(os.ModeSymlink|os.ModeIrregular) != 0
		if i > 0 {
			// Intermediate components must still be real directories.
			if isLink || !info.IsDir() {
				return fmt.Errorf("path changed on disk at %s — press r to rescan", n.Name)
			}
		} else if isLink != n.IsLink || (!isLink && info.IsDir() != n.IsDir) {
			return fmt.Errorf("%s changed on disk — press r to rescan", n.Name)
		}
	}
	return nil
}

func (m *model) setStatus(msg string, isErr bool) tea.Cmd {
	m.statusMsg = msg
	m.statusErr = isErr
	m.statusID++
	id := m.statusID
	return tea.Tick(4*time.Second, func(time.Time) tea.Msg {
		return statusClearMsg{id}
	})
}

// listHeight is the number of item rows that fit in the current terminal.
func (m model) listHeight() int {
	h := m.height
	if h == 0 {
		h = 24
	}
	return max(h-7, 3)
}

// clampScroll keeps the cursor valid and visible with a small scroll margin.
func (m *model) clampScroll() {
	n := 0
	if m.currentDir != nil {
		n = len(m.currentDir.Children)
	}
	m.cursor = min(max(m.cursor, 0), max(n-1, 0))
	lh := m.listHeight()
	margin := 3
	if lh < 8 {
		margin = 0
	}
	if m.cursor-margin < m.scroll {
		m.scroll = m.cursor - margin
	}
	if m.cursor+margin > m.scroll+lh-1 {
		m.scroll = m.cursor + margin - lh + 1
	}
	m.scroll = min(m.scroll, max(n-lh, 0))
	m.scroll = max(m.scroll, 0)
}

func ensureSorted(d *DirInfo, mode sortMode) {
	if d == nil || d.sorted == uint8(mode) {
		return
	}
	switch mode {
	case sortSizeAsc:
		slices.SortStableFunc(d.Children, func(a, b *DirInfo) int { return cmp.Compare(a.Size, b.Size) })
	case sortNameAsc:
		slices.SortStableFunc(d.Children, func(a, b *DirInfo) int { return cmpFold(a.Name, b.Name) })
	case sortNameDesc:
		slices.SortStableFunc(d.Children, func(a, b *DirInfo) int { return cmpFold(b.Name, a.Name) })
	default:
		slices.SortStableFunc(d.Children, func(a, b *DirInfo) int { return cmp.Compare(b.Size, a.Size) })
	}
	d.sorted = uint8(mode)
}

// cmpFold compares case-insensitively without allocating.
func cmpFold(a, b string) int {
	for len(a) > 0 && len(b) > 0 {
		ra, sa := utf8.DecodeRuneInString(a)
		rb, sb := utf8.DecodeRuneInString(b)
		la, lb := unicode.ToLower(ra), unicode.ToLower(rb)
		if la != lb {
			return cmp.Compare(la, lb)
		}
		a, b = a[sa:], b[sb:]
	}
	return cmp.Compare(len(a), len(b))
}

// recalcUp recomputes Size, Items and ErrSub from children at each ancestor.
// Ancestors' sort stamps are invalidated because a child's size change can
// reorder them under size sort.
func recalcUp(d *DirInfo) {
	for ; d != nil; d = d.Parent {
		var total int64
		var items int32
		errSub := d.Err
		for _, c := range d.Children {
			total += c.Size
			items += 1 + c.Items
			errSub = errSub || c.ErrSub
		}
		d.Size = total
		d.Items = items
		d.ErrSub = errSub
		if d.Parent != nil {
			d.Parent.sorted = 0
		}
	}
}

// applySort re-sorts the current directory while keeping the selection.
func (m *model) applySort(mode sortMode) {
	m.sortBy = mode
	if m.currentDir == nil || len(m.currentDir.Children) == 0 {
		return
	}
	sel := m.currentDir.Children[m.cursor]
	ensureSorted(m.currentDir, mode)
	for i, c := range m.currentDir.Children {
		if c == sel {
			m.cursor = i
			break
		}
	}
	m.clampScroll()
}

func (m *model) enterDir(d *DirInfo) {
	if m.currentDir != nil {
		m.currentDir.LastCursor = int32(m.cursor)
	}
	m.currentDir = d
	m.cursor = int(d.LastCursor)
	m.scroll = 0
	m.clampScroll()
}

// ---------------------------------------------------------------------------
// Update
// ---------------------------------------------------------------------------

func (m model) Update(msg tea.Msg) (tea.Model, tea.Cmd) {
	switch msg := msg.(type) {
	case tea.WindowSizeMsg:
		m.width = msg.Width
		m.height = msg.Height
		m.clampScroll()
		return m, nil

	case scanCompleteMsg:
		if msg.gen != m.scanGen {
			return m, nil
		}
		m.scanning = false
		m.rootDir = msg.root
		m.currentDir = msg.root
		m.scanError = msg.err
		m.cursor = 0
		m.scroll = 0
		m.errCount = countErrs(msg.root)
		return m, nil

	case rescanCompleteMsg:
		if msg.gen != m.scanGen {
			return m, nil
		}
		m.scanning = false
		m.rescanTarget = nil
		t := msg.target
		t.Children = msg.fresh.Children
		for _, c := range t.Children {
			c.Parent = t
		}
		t.Err = msg.fresh.Err
		t.sorted = 0
		recalcUp(t)
		m.errCount = countErrs(m.rootDir)
		ensureSorted(t, m.sortBy)
		m.cursor = 0
		for i, c := range t.Children {
			if c.Name == m.rescanSel {
				m.cursor = i
				break
			}
		}
		m.scroll = 0
		m.clampScroll()
		return m, nil

	case scanTickMsg:
		if m.scanning && msg.gen == m.scanGen {
			m.spinnerIdx = (m.spinnerIdx + 1) % len(spinnerFrames)
			return m, tickScan(msg.gen)
		}
		return m, nil

	case deleteTickMsg:
		if m.deleting && msg.gen == m.delGen {
			m.delSpin = (m.delSpin + 1) % len(spinnerFrames)
			return m, tickDelete(msg.gen)
		}
		return m, nil

	case statusClearMsg:
		if msg.id == m.statusID {
			m.statusMsg = ""
		}
		return m, nil

	case deleteCompleteMsg:
		m.deleting = false
		if msg.err != nil {
			cmds := []tea.Cmd{m.setStatus(fmt.Sprintf("✗ Delete failed: %v", msg.err), true)}
			// Permanent deletes (and Windows shell operations) can partially
			// complete before failing, so rescan the parent to reflect
			// reality. A failed Unix/macOS trash move is a single atomic
			// rename — nothing changed on disk, skip the rescan.
			if parent := msg.target.Parent; parent != nil && (msg.permanent || runtime.GOOS == "windows") {
				m.scanGen++
				m.scanning = true
				m.rescanTarget = parent
				m.rescanSel = msg.target.Name
				m.startTime = time.Now()
				m.sc = newScanner(m.opts)
				m.currentDir = parent
				cmds = append(cmds, rescanCmd(m.sc, parent, m.scanGen), tickScan(m.scanGen))
			}
			return m, tea.Batch(cmds...)
		}
		verb := "Moved to " + trashName
		if msg.permanent {
			verb = "Deleted"
		}
		cmd := m.setStatus(fmt.Sprintf("✓ %s: %s — %s freed (%s items)",
			verb, msg.target.Name, formatSize(msg.freed), formatCount(int(msg.items))), false)
		if parent := msg.target.Parent; parent != nil {
			for i, c := range parent.Children {
				if c == msg.target {
					parent.Children = slices.Delete(parent.Children, i, i+1)
					break
				}
			}
			recalcUp(parent)
			m.errCount = countErrs(m.rootDir)
			if m.currentDir == parent {
				m.clampScroll()
			}
		}
		return m, cmd

	case tea.MouseMsg:
		if m.scanning || m.deleting || m.confirm != nil || m.showHelp {
			return m, nil
		}
		switch msg.Button {
		case tea.MouseButtonWheelUp:
			m.cursor -= 3
			m.clampScroll()
		case tea.MouseButtonWheelDown:
			m.cursor += 3
			m.clampScroll()
		}
		return m, nil

	case tea.KeyMsg:
		return m.handleKey(msg)
	}

	return m, nil
}

func (m model) handleKey(msg tea.KeyMsg) (tea.Model, tea.Cmd) {
	key := msg.String()

	if m.showHelp {
		m.showHelp = false
		return m, nil
	}

	if m.scanning || m.deleting {
		if key == "ctrl+c" || key == "q" {
			return m, tea.Quit
		}
		return m, nil
	}

	if m.confirm != nil {
		return m.handleConfirmKey(msg)
	}

	switch key {
	case "ctrl+c", "q":
		return m, tea.Quit

	case "up", "k":
		m.cursor--
		m.clampScroll()

	case "down", "j":
		m.cursor++
		m.clampScroll()

	case "pgup", "ctrl+b":
		m.cursor -= m.listHeight()
		m.clampScroll()

	case "pgdown", "ctrl+f":
		m.cursor += m.listHeight()
		m.clampScroll()

	case "g", "home":
		m.cursor = 0
		m.clampScroll()

	case "G", "end":
		if m.currentDir != nil {
			m.cursor = len(m.currentDir.Children) - 1
			m.clampScroll()
		}

	case "enter", "right", "l":
		if m.currentDir != nil && m.cursor < len(m.currentDir.Children) {
			if sel := m.currentDir.Children[m.cursor]; sel.IsDir {
				m.enterDir(sel)
			}
		}

	case "left", "h", "backspace":
		if m.currentDir != nil && m.currentDir.Parent != nil {
			child := m.currentDir
			child.LastCursor = int32(m.cursor)
			parent := child.Parent
			m.currentDir = parent
			m.cursor = int(parent.LastCursor)
			for i, c := range parent.Children {
				if c == child {
					m.cursor = i
					break
				}
			}
			m.scroll = 0
			m.clampScroll()
		}

	case "~", "alt+~": // AltGr layouts (e.g. Swiss/German) deliver "alt+~" on Windows
		if m.rootDir != nil && m.currentDir != m.rootDir {
			if m.currentDir != nil {
				m.currentDir.LastCursor = int32(m.cursor)
			}
			m.currentDir = m.rootDir
			m.cursor = int(m.rootDir.LastCursor)
			m.scroll = 0
			m.clampScroll()
		}

	case "s":
		if m.sortBy == sortSizeDesc {
			m.applySort(sortSizeAsc)
		} else {
			m.applySort(sortSizeDesc)
		}

	case "n":
		if m.sortBy == sortNameAsc {
			m.applySort(sortNameDesc)
		} else {
			m.applySort(sortNameAsc)
		}

	case "r":
		if m.currentDir != nil && m.currentDir.IsDir {
			m.scanGen++
			m.scanning = true
			m.rescanTarget = m.currentDir
			m.rescanSel = ""
			if m.cursor < len(m.currentDir.Children) {
				m.rescanSel = m.currentDir.Children[m.cursor].Name
			}
			m.startTime = time.Now()
			m.sc = newScanner(m.opts)
			return m, tea.Batch(rescanCmd(m.sc, m.currentDir, m.scanGen), tickScan(m.scanGen))
		}

	case "d", "D":
		if m.currentDir != nil && m.cursor < len(m.currentDir.Children) {
			target := m.currentDir.Children[m.cursor]
			permanent := key == "D"
			m.confirm = &confirmState{
				target:    target,
				permanent: permanent,
				needType:  permanent && (target.Size > 1<<30 || target.Items > 5000),
			}
		}

	case "?":
		m.showHelp = true
	}

	return m, nil
}

func (m model) handleConfirmKey(msg tea.KeyMsg) (tea.Model, tea.Cmd) {
	c := m.confirm
	if c.needType {
		switch msg.String() {
		case "esc", "ctrl+c":
			m.confirm = nil
		case "enter":
			if c.typed == c.target.Name {
				return m.startDelete()
			}
		case "backspace":
			if len(c.typed) > 0 {
				r := []rune(c.typed)
				c.typed = string(r[:len(r)-1])
			}
		default:
			// KeySpace must be accepted too: the ANSI input path on
			// macOS/Linux delivers a plain space as KeySpace, not KeyRunes.
			if msg.Type == tea.KeyRunes || msg.Type == tea.KeySpace {
				c.typed += string(msg.Runes)
			}
		}
		return m, nil
	}

	switch msg.String() {
	case "y", "Y":
		return m.startDelete()
	case "n", "N", "esc", "q", "ctrl+c":
		m.confirm = nil
	}
	return m, nil
}

func (m model) startDelete() (tea.Model, tea.Cmd) {
	c := m.confirm
	m.confirm = nil
	m.deleting = true
	m.delSpin = 0
	m.delGen++
	m.delName = c.target.Name
	return m, tea.Batch(deleteCmd(c.target, c.permanent), tickDelete(m.delGen))
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

func (m model) View() string {
	w := m.width
	if w == 0 {
		w = 80
	}

	if m.showHelp {
		return m.viewHelp(w)
	}
	if m.scanning {
		return m.viewScanning(w)
	}
	if m.scanError != nil {
		return errorStyle.Render(fmt.Sprintf("\n  Error: %v\n\n", m.scanError)) +
			helpStyle.Render("  q quit\n")
	}
	if m.rootDir == nil {
		return "\n  No data available\n"
	}
	if m.confirm != nil {
		return m.viewConfirm(w)
	}
	return m.viewBrowse(w)
}

func (m model) viewScanning(w int) string {
	var b strings.Builder
	verb := "Scanning"
	title := m.rootPath
	if m.rescanTarget != nil {
		verb = "Rescanning"
		title = m.rescanTarget.FullPath()
	}
	b.WriteString(titleStyle.Render(truncRight(" Dusty — "+title+" ", w)))
	b.WriteString("\n\n")

	elapsed := time.Since(m.startTime).Seconds()
	spinner := spinnerFrames[m.spinnerIdx]
	b.WriteString(fmt.Sprintf("  %s %s… %.1fs\n", spinner, verb, elapsed))
	b.WriteString(fmt.Sprintf("  %s files · %s dirs · %s\n",
		formatCount(int(m.sc.files.Load())),
		formatCount(int(m.sc.dirs.Load())),
		sizeStyle.Render(formatSize(m.sc.bytes.Load()))))
	if errs := m.sc.errs.Load(); errs > 0 {
		b.WriteString(errorStyle.Render(fmt.Sprintf("  ⚠ %s unreadable\n", formatCount(int(errs)))))
	}
	if cur, ok := m.sc.curPath.Load().(string); ok && cur != "" {
		b.WriteString(dimStyle.Render(truncLeft("  → "+cur, w-2)))
		b.WriteString("\n")
	}

	top := m.sc.topSnapshot(5)
	if len(top) > 0 {
		b.WriteString("\n  Largest so far:\n")
		for _, t := range top {
			name := t.name
			if t.isDir {
				name += "/"
			}
			b.WriteString(fmt.Sprintf("    %s  %s\n",
				sizeStyle.Render(fmt.Sprintf("%10s", formatSize(t.size))),
				truncRight(name, w-20)))
		}
	}

	b.WriteString("\n")
	b.WriteString(helpStyle.Render("  q quit"))
	b.WriteString("\n")
	return b.String()
}

func (m model) viewBrowse(w int) string {
	ensureSorted(m.currentDir, m.sortBy)
	children := m.currentDir.Children

	var b strings.Builder

	// Title + header
	b.WriteString(titleStyle.Render(truncRight(" Dusty — "+m.currentDir.FullPath()+" ", w)))
	b.WriteString("\n")
	header := fmt.Sprintf("Total %s · %s items · [%d/%d] · sort: %s",
		formatSize(m.currentDir.Size), formatCount(int(m.currentDir.Items)),
		min(m.cursor+1, len(children)), len(children), m.sortBy)
	if m.errCount > 0 {
		header += fmt.Sprintf(" · ⚠ %d unreadable", m.errCount)
	}
	b.WriteString(truncRight(header, w))
	b.WriteString("\n\n")

	lh := m.listHeight()

	if len(children) == 0 {
		body := "(empty directory)"
		if m.currentDir.Err {
			body = "(unreadable — access denied)"
		}
		b.WriteString(dimStyle.Render("  " + body))
		b.WriteString(strings.Repeat("\n", lh))
	} else {
		// Column budget: marker(2) size(10) sp pct(6) sp [bar(barW+2) sp] [items(9) 2sp] name.
		// Narrow terminals drop the bar and items columns before the name,
		// so file names stay visible even in small split panes.
		showBar := w >= 48
		showItems := w >= 64
		barW := 0
		fixed := 2 + 10 + 1 + 6 + 1
		if showBar {
			barW = min(max(w-60, 10), 28)
			fixed += barW + 2 + 1
		}
		if showItems {
			fixed += 9 + 2
		}
		nameBudget := max(w-fixed, 8)

		var maxSize int64
		for _, c := range children {
			maxSize = max(maxSize, c.Size)
		}

		end := min(len(children), m.scroll+lh)
		for i := m.scroll; i < end; i++ {
			c := children[i]
			pct := 0.0
			if m.currentDir.Size > 0 {
				pct = float64(c.Size) / float64(m.currentDir.Size) * 100
			}

			name := c.Name
			switch {
			case c.IsDir:
				name += "/"
			case c.IsLink:
				name += "@"
			}
			errMark := ""
			if c.ErrSub || c.Err {
				errMark = "! "
			}
			name = truncRight(errMark+name, nameBudget)

			items := ""
			if c.IsDir {
				items = formatCount(int(c.Items))
			}

			sizeCell := fmt.Sprintf("%10s", formatSize(c.Size))
			pctCell := fmt.Sprintf("%5.1f%%", pct)
			itemsCell := fmt.Sprintf("%9s", items)
			bar := ""
			if showBar {
				bar = renderBar(c.Size, maxSize, barW)
			}

			if i == m.cursor {
				line := "▸ " + sizeCell + " " + pctCell + " "
				if showBar {
					line += bar + " "
				}
				if showItems {
					line += itemsCell + "  "
				}
				line += name
				pad := w - runewidth.StringWidth(line)
				if pad > 0 {
					line += strings.Repeat(" ", pad)
				}
				b.WriteString(selectedStyle.Render(line))
			} else {
				nameStr := name
				switch {
				case c.Err:
					nameStr = errorStyle.Render(name)
				case c.IsDir:
					nameStr = dirStyle.Render(name)
				case c.IsLink:
					nameStr = linkStyle.Render(name)
				}
				b.WriteString("  " + sizeStyle.Render(sizeCell) + " " + pctCell + " ")
				if showBar {
					b.WriteString(barStyle.Render(bar) + " ")
				}
				if showItems {
					b.WriteString(dimStyle.Render(itemsCell) + "  ")
				}
				b.WriteString(nameStr)
			}
			b.WriteString("\n")
		}
		for i := end - m.scroll; i < lh; i++ {
			b.WriteString("\n")
		}
	}

	// Footer: selected path, then status or help.
	b.WriteString("\n")
	selPath := ""
	if m.cursor < len(children) {
		selPath = children[m.cursor].FullPath()
	}
	b.WriteString(dimStyle.Render(truncLeft(" "+selPath, w-1)))
	b.WriteString("\n")

	switch {
	case m.deleting:
		b.WriteString(sizeStyle.Render(truncRight(fmt.Sprintf(" %s Deleting %s…", spinnerFrames[m.delSpin], m.delName), w-1)))
	case m.statusMsg != "" && m.statusErr:
		b.WriteString(errorStyle.Render(" " + truncRight(m.statusMsg, w-2)))
	case m.statusMsg != "":
		b.WriteString(okStyle.Render(" " + truncRight(m.statusMsg, w-2)))
	default:
		b.WriteString(helpStyle.Render(truncRight(" ↑↓ move · ↵ open · ⌫ up · d trash · D delete · s/n sort · r rescan · ? help · q quit", w-1)))
	}
	b.WriteString("\n")

	return b.String()
}

func (m model) viewConfirm(w int) string {
	c := m.confirm
	t := c.target
	kind := "file"
	switch {
	case t.IsDir:
		kind = "directory"
	case t.IsLink:
		kind = "symlink"
	}

	var b strings.Builder
	if c.permanent {
		b.WriteString(errorStyle.Render("Delete permanently?"))
	} else {
		b.WriteString("Move to " + trashName + "?")
	}
	b.WriteString("\n\n")
	b.WriteString(fmt.Sprintf("%s %s\n", kind, dirStyle.Render(t.Name)))
	b.WriteString(truncLeft(t.FullPath(), min(w-12, 70)) + "\n")
	items := ""
	if t.IsDir {
		items = fmt.Sprintf(" · %s items", formatCount(int(t.Items)))
	}
	b.WriteString(sizeStyle.Render(formatSize(t.Size)) + items + "\n\n")

	if c.needType {
		b.WriteString(errorStyle.Render("This cannot be undone.") + "\n")
		b.WriteString(fmt.Sprintf("Type %q to confirm, Esc to cancel:\n", t.Name))
		input := c.typed
		if input == t.Name {
			input = okStyle.Render(input)
		}
		b.WriteString("> " + input + "█")
	} else {
		if c.permanent {
			b.WriteString(errorStyle.Render("This cannot be undone.") + "\n")
		}
		b.WriteString(helpStyle.Render("y confirm · n/Esc cancel"))
	}

	box := modalStyle.Render(b.String())
	h := m.height
	if h == 0 {
		h = 24
	}
	return lipgloss.Place(w, h, lipgloss.Center, lipgloss.Center, box)
}

func (m model) viewHelp(w int) string {
	help := `Navigate                      Actions
  ↑/k        up                  d    move to ` + trashName + `
  ↓/j        down                D    delete permanently
  →/l/Enter  open directory      r    rescan current directory
  ←/h/Bksp   parent directory    q    quit
  PgUp/PgDn  page up/down
  g / G      top / bottom      Display
  ~          back to scan root   s    sort by size (again: reverse)
  Mouse      wheel scrolls       n    sort by name (again: reverse)
                                 ?    this help

Columns: size · % of parent · bar (relative to largest) · items · name
Marks:   /  directory   @  symlink (not followed)   !  unreadable

Press any key to close`

	box := modalStyle.Render(help)
	h := m.height
	if h == 0 {
		h = 24
	}
	return lipgloss.Place(w, h, lipgloss.Center, lipgloss.Center, box)
}

// ---------------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------------

// formatSize renders bytes in IEC units (the math is base-1024, so the
// labels say so).
func formatSize(bytes int64) string {
	if bytes < 1024 {
		return fmt.Sprintf("%d B", bytes)
	}
	v := float64(bytes) / 1024
	units := "KMGTPE"
	i := 0
	for v >= 1023.95 && i < len(units)-1 {
		v /= 1024
		i++
	}
	return fmt.Sprintf("%.1f %ciB", v, units[i])
}

// formatCount adds thousands separators: 48211 -> "48,211".
func formatCount(n int) string {
	s := strconv.Itoa(n)
	neg := false
	if strings.HasPrefix(s, "-") {
		neg = true
		s = s[1:]
	}
	if len(s) > 3 {
		var b strings.Builder
		lead := len(s) % 3
		if lead > 0 {
			b.WriteString(s[:lead])
		}
		for i := lead; i < len(s); i += 3 {
			if b.Len() > 0 {
				b.WriteByte(',')
			}
			b.WriteString(s[i : i+3])
		}
		s = b.String()
	}
	if neg {
		s = "-" + s
	}
	return s
}

// truncRight truncates s to the given display width, ending with an ellipsis.
func truncRight(s string, width int) string {
	if width <= 0 {
		return ""
	}
	if runewidth.StringWidth(s) <= width {
		return s
	}
	return runewidth.Truncate(s, width, "…")
}

// truncLeft truncates from the left, keeping the tail (used for paths).
func truncLeft(s string, width int) string {
	if width <= 0 {
		return ""
	}
	if runewidth.StringWidth(s) <= width {
		return s
	}
	r := []rune(s)
	for len(r) > 0 && runewidth.StringWidth(string(r))+1 > width {
		r = r[1:]
	}
	return "…" + string(r)
}

// ---------------------------------------------------------------------------
// Deletion helpers
// ---------------------------------------------------------------------------

// removeAllForce removes path recursively; if that fails (typically read-only
// files on Windows, e.g. .git pack files), it clears permissions/attributes
// and retries once. On Windows the path is used in \\?\ form so names with
// trailing dots/spaces and paths beyond MAX_PATH resolve to the intended
// target rather than a normalized sibling.
func removeAllForce(path string) error {
	path = deletePath(path)
	err := os.RemoveAll(path)
	if err == nil {
		return nil
	}
	_ = filepath.WalkDir(path, func(p string, d os.DirEntry, werr error) error {
		if werr != nil {
			return nil
		}
		if d.IsDir() {
			_ = os.Chmod(p, 0o700)
		} else {
			_ = os.Chmod(p, 0o600)
		}
		return nil
	})
	return os.RemoveAll(path)
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

type multiFlag []string

func (m *multiFlag) String() string     { return strings.Join(*m, ",") }
func (m *multiFlag) Set(v string) error { *m = append(*m, v); return nil }

func main() {
	flag.Usage = func() {
		fmt.Fprintf(os.Stderr, `Dusty %s — interactive disk usage analyzer

Usage: dusty [flags] [path]

Flags:
`, version)
		flag.PrintDefaults()
		fmt.Fprint(os.Stderr, `
Keys: ↑↓/jk move · →/↵ open · ←/⌫ up · d trash · D delete · s/n sort
      r rescan · g/G top/bottom · ~ root · ? help · q quit
`)
	}
	showVersion := flag.Bool("version", false, "print version and exit")
	threads := flag.Int("threads", 0, "max concurrent directory reads (0 = 4×CPU)")
	noHidden := flag.Bool("no-hidden", false, "skip hidden (dot-prefixed) files and directories")
	var excludes multiFlag
	flag.Var(&excludes, "exclude", "glob of names to skip, repeatable (e.g. --exclude node_modules)")
	flag.Parse()

	if *showVersion {
		fmt.Println("dusty " + version)
		return
	}

	for _, pat := range excludes {
		if _, err := filepath.Match(pat, "x"); err != nil {
			fmt.Fprintf(os.Stderr, "Error: invalid --exclude pattern %q: %v\n", pat, err)
			os.Exit(2)
		}
	}

	args := flag.Args()
	if len(args) > 1 {
		fmt.Fprintf(os.Stderr, "Error: expected at most one path argument, got %d\n\n", len(args))
		flag.Usage()
		os.Exit(2)
	}
	path := "."
	if len(args) == 1 {
		path = args[0]
	}
	abs, err := filepath.Abs(path)
	if err != nil {
		fmt.Fprintf(os.Stderr, "Error: %v\n", err)
		os.Exit(1)
	}
	info, err := os.Stat(abs)
	if err != nil {
		fmt.Fprintf(os.Stderr, "Error: %v\n", err)
		os.Exit(1)
	}
	if !info.IsDir() {
		fmt.Fprintf(os.Stderr, "Error: %s is not a directory\n", abs)
		os.Exit(1)
	}

	opts := scanOptions{threads: *threads, noHidden: *noHidden, excludes: excludes}
	p := tea.NewProgram(initialModel(abs, opts), tea.WithAltScreen(), tea.WithMouseCellMotion())
	if _, err := p.Run(); err != nil {
		fmt.Fprintf(os.Stderr, "Error: %v\n", err)
		os.Exit(1)
	}
}
