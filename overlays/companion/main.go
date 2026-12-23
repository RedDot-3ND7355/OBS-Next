// AimTrainerKbmOverlay companion (v33.1).
// Reads the keyboard and mouse for the whole PC and feeds the keyboard & mouse stream overlays over a localhost-only
// HTTP + WebSocket server (default 127.0.0.1:17833). It also serves the two overlay pages itself, so OBS can load
// http://127.0.0.1:17833/overlaykbm without any browser permission prompt.
// Privacy: listens on 127.0.0.1 only, sends key CODES (e.g. "KeyW"), mouse buttons, wheel and movement deltas only,
// stores nothing and uploads nothing.
package main

import (
	"bufio"
	"crypto/sha1"
	"embed"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"os"
	"strings"
	"sync"
	"time"
)

//go:embed web
var webFS embed.FS

const version = "v33.1"

type state struct {
	mu   sync.Mutex
	keys map[string]bool
	btn  int
	mx   float64
	my   float64
	wh   float64
	n    int64
	dirty bool
}

var st = &state{keys: map[string]bool{}}
var sid = fmt.Sprintf("c%x", time.Now().UnixNano())
var verbose bool

func (s *state) key(code string, down bool) {
	if code == "" {
		return
	}
	s.mu.Lock()
	if down {
		if !s.keys[code] {
			s.keys[code] = true
			s.dirty = true
		}
	} else if s.keys[code] {
		delete(s.keys, code)
		s.dirty = true
	}
	s.mu.Unlock()
}
func (s *state) button(bit int, down bool) {
	s.mu.Lock()
	nb := s.btn
	if down {
		nb |= bit
	} else {
		nb &^= bit
	}
	if nb != s.btn {
		s.btn = nb
		s.dirty = true
	}
	s.mu.Unlock()
}
func (s *state) move(dx, dy float64) {
	if dx == 0 && dy == 0 {
		return
	}
	s.mu.Lock()
	s.mx += dx
	s.my += dy
	s.dirty = true
	s.mu.Unlock()
}
func (s *state) wheel(d float64) {
	s.mu.Lock()
	s.wh += d
	s.dirty = true
	s.mu.Unlock()
}
func (s *state) releaseAll() {
	s.mu.Lock()
	if len(s.keys) > 0 || s.btn != 0 {
		s.keys = map[string]bool{}
		s.btn = 0
		s.dirty = true
	}
	s.mu.Unlock()
}

type msg struct {
	Type  string            `json:"type"`
	Sid   string            `json:"sid"`
	N     int64             `json:"n"`
	Keys  []string          `json:"keys"`
	B     int               `json:"b"`
	Mx    float64           `json:"mx"`
	My    float64           `json:"my"`
	Wh    float64           `json:"wh"`
	Play  bool              `json:"play"`
	Binds map[string]string `json:"binds,omitempty"`
	Src   string            `json:"src"`
}

func snapshot(force bool) ([]byte, bool) {
	st.mu.Lock()
	defer st.mu.Unlock()
	if !st.dirty && !force {
		return nil, false
	}
	st.dirty = false
	st.n++
	ks := make([]string, 0, len(st.keys))
	for k := range st.keys {
		ks = append(ks, k)
	}
	m := msg{Type: "kbm", Sid: sid, N: st.n, Keys: ks, B: st.btn, Mx: st.mx, My: st.my, Wh: st.wh, Play: true, Src: "companion"}
	b, _ := json.Marshal(m)
	return b, true
}

// ---------------- WebSocket (server side, minimal RFC 6455) ----------------
type client struct {
	c  net.Conn
	mu sync.Mutex
}

func (cl *client) send(op byte, payload []byte) error {
	cl.mu.Lock()
	defer cl.mu.Unlock()
	var h []byte
	n := len(payload)
	switch {
	case n < 126:
		h = []byte{0x80 | op, byte(n)}
	case n < 65536:
		h = []byte{0x80 | op, 126, byte(n >> 8), byte(n)}
	default:
		h = make([]byte, 10)
		h[0] = 0x80 | op
		h[1] = 127
		binary.BigEndian.PutUint64(h[2:], uint64(n))
	}
	cl.c.SetWriteDeadline(time.Now().Add(5 * time.Second))
	if _, err := cl.c.Write(h); err != nil {
		return err
	}
	_, err := cl.c.Write(payload)
	return err
}

var (
	hubMu   sync.Mutex
	clients = map[*client]bool{}
)

func originOK(r *http.Request, port int) bool {
	o := r.Header.Get("Origin")
	// No Origin: a program, not a web page (browsers always send one).
	// "null" is refused: any website can send it (from a sandboxed iframe),
	// and this socket carries every key pressed on the PC.
	if o == "" || strings.EqualFold(o, "file://") {
		return true
	}
	if strings.EqualFold(o, "https://aim.bnsbuddy.com") {
		return true
	}
	// pages served from this PC (the companion itself, or a local test server)
	if u, err := url.Parse(o); err == nil && (u.Scheme == "http" || u.Scheme == "https") {
		h := u.Hostname()
		if h == "127.0.0.1" || h == "localhost" || h == "::1" {
			return true
		}
	}
	_ = port
	if allowAnyOrigin {
		return true
	}
	return false
}

var allowAnyOrigin bool

func wsHandler(port int) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		if !strings.EqualFold(r.Header.Get("Upgrade"), "websocket") {
			http.Error(w, "expected websocket", 400)
			return
		}
		if !originOK(r, port) {
			http.Error(w, "origin not allowed", 403)
			return
		}
		key := r.Header.Get("Sec-WebSocket-Key")
		if key == "" {
			http.Error(w, "missing key", 400)
			return
		}
		hj, ok := w.(http.Hijacker)
		if !ok {
			http.Error(w, "hijack unsupported", 500)
			return
		}
		conn, rw, err := hj.Hijack()
		if err != nil {
			return
		}
		sum := sha1.Sum([]byte(key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"))
		rw.WriteString("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: " + base64.StdEncoding.EncodeToString(sum[:]) + "\r\n\r\n")
		rw.Flush()
		cl := &client{c: conn}
		hubMu.Lock()
		clients[cl] = true
		n := len(clients)
		hubMu.Unlock()
		fmt.Printf("overlay connected (%d connected)\n", n)
		if b, ok := snapshot(true); ok {
			cl.send(1, b)
		}
		go readLoop(cl, rw.Reader)
	}
}

func readLoop(cl *client, rd *bufio.Reader) {
	defer func() {
		cl.c.Close()
		hubMu.Lock()
		delete(clients, cl)
		n := len(clients)
		hubMu.Unlock()
		fmt.Printf("overlay disconnected (%d connected)\n", n)
	}()
	for {
		h := make([]byte, 2)
		if _, err := io.ReadFull(rd, h); err != nil {
			return
		}
		op := h[0] & 0x0f
		masked := h[1]&0x80 != 0
		ln := int(h[1] & 0x7f)
		if ln == 126 {
			b := make([]byte, 2)
			if _, err := io.ReadFull(rd, b); err != nil {
				return
			}
			ln = int(binary.BigEndian.Uint16(b))
		} else if ln == 127 {
			b := make([]byte, 8)
			if _, err := io.ReadFull(rd, b); err != nil {
				return
			}
			ln = int(binary.BigEndian.Uint64(b))
		}
		if ln > 1<<20 {
			return
		}
		var mask [4]byte
		if masked {
			if _, err := io.ReadFull(rd, mask[:]); err != nil {
				return
			}
		}
		p := make([]byte, ln)
		if _, err := io.ReadFull(rd, p); err != nil {
			return
		}
		if masked {
			for i := range p {
				p[i] ^= mask[i%4]
			}
		}
		switch op {
		case 8:
			cl.send(8, nil)
			return
		case 9:
			cl.send(10, p)
		}
	}
}

// broadcast aggregated state: at most one message every 8 ms (~120 Hz), so a 4 kHz mouse costs nothing extra
func broadcaster() {
	last := time.Now()
	for {
		time.Sleep(8 * time.Millisecond)
		hubMu.Lock()
		n := len(clients)
		hubMu.Unlock()
		if n == 0 {
			// still drain "dirty" so counters stay cumulative but nothing is queued
			continue
		}
		force := time.Since(last) > time.Second
		b, ok := snapshot(force)
		if !ok {
			continue
		}
		last = time.Now()
		hubMu.Lock()
		for cl := range clients {
			if err := cl.send(1, b); err != nil {
				cl.c.Close()
				delete(clients, cl)
			}
		}
		hubMu.Unlock()
	}
}

// ---------------- HTTP: overlay pages + assets ----------------
func serveEmbedded(w http.ResponseWriter, name, ctype string) {
	b, err := webFS.ReadFile("web/" + name)
	if err != nil {
		http.NotFound(w, nil)
		return
	}
	w.Header().Set("Content-Type", ctype)
	w.Header().Set("Cache-Control", "no-cache")
	w.Write(b)
}

func main() {
	port := flag.Int("port", 17833, "localhost port (17833-17835 are tried by the overlays)")
	sim := flag.Bool("simulate", false, "read test input from stdin instead of the real keyboard/mouse (testing)")
	v := flag.Bool("v", false, "verbose")
	any := flag.Bool("any-origin", false, "accept overlay pages from any origin (default: aim.bnsbuddy.com and this companion only)")
	flag.Usage = func() {
		fmt.Fprintf(os.Stderr, "AimTrainerKbmOverlay %s - feeds the keyboard & mouse overlays with global input.\n\nOptions:\n", version)
		flag.PrintDefaults()
		fmt.Fprintf(os.Stderr, "\nOBS Browser Source URL: http://127.0.0.1:%d/overlaykbm  (3D: /overlaykbm3d)\n", *port)
	}
	flag.Parse()
	verbose = *v
	allowAnyOrigin = *any

	mux := http.NewServeMux()
	page := func(name string) http.HandlerFunc {
		return func(w http.ResponseWriter, r *http.Request) { serveEmbedded(w, name, "text/html; charset=utf-8") }
	}
	mux.HandleFunc("/", func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/" {
			http.NotFound(w, r)
			return
		}
		serveEmbedded(w, "overlaykbm.html", "text/html; charset=utf-8")
	})
	mux.HandleFunc("/overlaykbm", page("overlaykbm.html"))
	mux.HandleFunc("/overlaykbm.html", page("overlaykbm.html"))
	mux.HandleFunc("/overlaykbm3d", page("overlaykbm3d.html"))
	mux.HandleFunc("/overlaykbm3d.html", page("overlaykbm3d.html"))
	mux.HandleFunc("/vendor/three.module.min.js", func(w http.ResponseWriter, r *http.Request) { serveEmbedded(w, "three.module.min.js", "text/javascript; charset=utf-8") })
	mux.HandleFunc("/favicon.svg", func(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) })
	mux.HandleFunc("/status", func(w http.ResponseWriter, r *http.Request) {
		hubMu.Lock()
		n := len(clients)
		hubMu.Unlock()
		w.Header().Set("Content-Type", "application/json")
		fmt.Fprintf(w, `{"app":"AimTrainerKbmOverlay","version":"%s","clients":%d}`, version, n)
	})

	ln, err := net.Listen("tcp", fmt.Sprintf("127.0.0.1:%d", *port))
	if err != nil {
		fmt.Printf("Could not listen on 127.0.0.1:%d (%v).\nIs another copy already running? Use -port 17834 to pick another port.\n", *port, err)
		waitExit()
		os.Exit(1)
	}
	p := ln.Addr().(*net.TCPAddr).Port
	mux.HandleFunc("/ws", wsHandler(p))
	go broadcaster()

	if *sim {
		go simulateStdin()
	} else {
		go startCapture()
	}
	fmt.Printf("AimTrainerKbmOverlay %s is running.\n", version)
	fmt.Printf("OBS Browser Source URL:  http://127.0.0.1:%d/overlaykbm   (3D: http://127.0.0.1:%d/overlaykbm3d)\n", p, p)
	fmt.Printf("Listening on 127.0.0.1 only. Nothing is stored or uploaded. Close this window to stop.\n")
	http.Serve(ln, mux)
}

// test input: lines like "kd KeyW", "ku KeyW", "bd 0", "bu 0" (button index), "mv dx dy", "wh d", "clear"
func simulateStdin() {
	sc := bufio.NewScanner(os.Stdin)
	for sc.Scan() {
		f := strings.Fields(sc.Text())
		if len(f) == 0 {
			continue
		}
		switch f[0] {
		case "kd":
			if len(f) > 1 {
				st.key(f[1], true)
			}
		case "ku":
			if len(f) > 1 {
				st.key(f[1], false)
			}
		case "bd", "bu":
			if len(f) > 1 {
				var i int
				fmt.Sscan(f[1], &i)
				bit := map[int]int{0: 1, 1: 4, 2: 2, 3: 8, 4: 16}[i]
				st.button(bit, f[0] == "bd")
			}
		case "mv":
			var dx, dy float64
			if len(f) > 2 {
				fmt.Sscan(f[1], &dx)
				fmt.Sscan(f[2], &dy)
				st.move(dx, dy)
			}
		case "wh":
			var d float64
			if len(f) > 1 {
				fmt.Sscan(f[1], &d)
				st.wheel(d)
			}
		case "clear":
			st.releaseAll()
		}
	}
}
