//go:build windows

package main

import (
	"fmt"
	"os"
	"runtime"
	"syscall"
	"unsafe"
)

// Global input via Raw Input with RIDEV_INPUTSINK: the companion gets every keyboard and mouse event even when another
// app (a game) is focused, and it never blocks or changes the input for other apps. Mouse movement comes as raw deltas
// (works for 4 kHz / 8 kHz mice: events are summed and sent at most every 8 ms).
var (
	user32   = syscall.NewLazyDLL("user32.dll")
	kernel32 = syscall.NewLazyDLL("kernel32.dll")

	pRegisterClassExW        = user32.NewProc("RegisterClassExW")
	pCreateWindowExW         = user32.NewProc("CreateWindowExW")
	pDefWindowProcW          = user32.NewProc("DefWindowProcW")
	pGetMessageW             = user32.NewProc("GetMessageW")
	pTranslateMessage        = user32.NewProc("TranslateMessage")
	pDispatchMessageW        = user32.NewProc("DispatchMessageW")
	pRegisterRawInputDevices = user32.NewProc("RegisterRawInputDevices")
	pGetRawInputData         = user32.NewProc("GetRawInputData")
	pGetAsyncKeyState        = user32.NewProc("GetAsyncKeyState")
	pGetModuleHandleW        = kernel32.NewProc("GetModuleHandleW")
)

const (
	wmInput            = 0x00FF
	wmInputDeviceChange = 0x00FE
	ridInput           = 0x10000003
	ridevInputSink     = 0x00000100
	ridevDevNotify     = 0x00002000
	hwndMessage        = ^uintptr(2) // (HWND)-3
	rimTypeMouse       = 0
	rimTypeKeyboard    = 1
	riKeyBreak         = 0x01
	riKeyE0            = 0x02
	mouseMoveAbsolute  = 0x01
)

type wndClassEx struct {
	cbSize        uint32
	style         uint32
	lpfnWndProc   uintptr
	cbClsExtra    int32
	cbWndExtra    int32
	hInstance     uintptr
	hIcon         uintptr
	hCursor       uintptr
	hbrBackground uintptr
	lpszMenuName  *uint16
	lpszClassName *uint16
	hIconSm       uintptr
}

type rawInputDevice struct {
	usUsagePage uint16
	usUsage     uint16
	dwFlags     uint32
	hwndTarget  uintptr
}

type rawInputHeader struct {
	dwType  uint32
	dwSize  uint32
	hDevice uintptr
	wParam  uintptr
}

type rawMouse struct {
	usFlags            uint16
	_                  uint16
	usButtonFlags      uint16
	usButtonData       uint16
	ulRawButtons       uint32
	lLastX             int32
	lLastY             int32
	ulExtraInformation uint32
}

type rawKeyboard struct {
	makeCode         uint16
	flags            uint16
	reserved         uint16
	vKey             uint16
	message          uint32
	extraInformation uint32
}

type msgT struct {
	hwnd    uintptr
	message uint32
	wParam  uintptr
	lParam  uintptr
	time    uint32
	pt      struct{ x, y int32 }
}

var lastAbs = [2]int32{-1, -1}

func wndProc(hwnd uintptr, m uint32, wParam, lParam uintptr) uintptr {
	if m == wmInput {
		handleRaw(lParam)
		r, _, _ := pDefWindowProcW.Call(hwnd, uintptr(m), wParam, lParam)
		return r
	}
	r, _, _ := pDefWindowProcW.Call(hwnd, uintptr(m), wParam, lParam)
	return r
}

var buf = make([]byte, 256)

func handleRaw(h uintptr) {
	size := uint32(len(buf))
	hdr := uint32(unsafe.Sizeof(rawInputHeader{}))
	n, _, _ := pGetRawInputData.Call(h, ridInput, uintptr(unsafe.Pointer(&buf[0])), uintptr(unsafe.Pointer(&size)), uintptr(hdr))
	if int32(n) <= 0 || int(n) > len(buf) {
		return
	}
	hd := (*rawInputHeader)(unsafe.Pointer(&buf[0]))
	switch hd.dwType {
	case rimTypeKeyboard:
		k := (*rawKeyboard)(unsafe.Pointer(&buf[hdr]))
		if k.vKey == 0xFF {
			return // fake keys (e.g. shift generated around Pause)
		}
		down := k.flags&riKeyBreak == 0
		st.key(keyCode(k.vKey, k.makeCode, k.flags&riKeyE0 != 0), down)
	case rimTypeMouse:
		mo := (*rawMouse)(unsafe.Pointer(&buf[hdr]))
		if mo.usFlags&mouseMoveAbsolute != 0 {
			// absolute devices (tablets, remote desktop): turn positions into deltas
			if lastAbs[0] >= 0 {
				st.move(float64(mo.lLastX-lastAbs[0]), float64(mo.lLastY-lastAbs[1]))
			}
			lastAbs[0], lastAbs[1] = mo.lLastX, mo.lLastY
		} else {
			st.move(float64(mo.lLastX), float64(mo.lLastY))
		}
		bf := mo.usButtonFlags
		if bf&0x0001 != 0 {
			st.button(1, true)
		}
		if bf&0x0002 != 0 {
			st.button(1, false)
		}
		if bf&0x0004 != 0 {
			st.button(2, true)
		}
		if bf&0x0008 != 0 {
			st.button(2, false)
		}
		if bf&0x0010 != 0 {
			st.button(4, true)
		}
		if bf&0x0020 != 0 {
			st.button(4, false)
		}
		if bf&0x0040 != 0 {
			st.button(8, true)
		}
		if bf&0x0080 != 0 {
			st.button(8, false)
		}
		if bf&0x0100 != 0 {
			st.button(16, true)
		}
		if bf&0x0200 != 0 {
			st.button(16, false)
		}
		if bf&0x0400 != 0 {
			d := int16(mo.usButtonData)
			st.wheel(-float64(d) / 120) // one notch down = +1, like the trainer's wheel counts
		}
	}
}

// pressed: is the (virtual) key physically down right now? used to resync after a missed key-up
func pressed(vk int) bool {
	r, _, _ := pGetAsyncKeyState.Call(uintptr(vk))
	return r&0x8000 != 0
}

func startCapture() {
	runtime.LockOSThread()
	hInst, _, _ := pGetModuleHandleW.Call(0)
	cls, _ := syscall.UTF16PtrFromString("AimTrainerKbmOverlayRawInput")
	cb := syscall.NewCallback(wndProc)
	wc := wndClassEx{lpfnWndProc: cb, hInstance: hInst, lpszClassName: cls}
	wc.cbSize = uint32(unsafe.Sizeof(wc))
	if r, _, e := pRegisterClassExW.Call(uintptr(unsafe.Pointer(&wc))); r == 0 {
		fmt.Println("RegisterClassEx failed:", e)
		os.Exit(1)
	}
	hwnd, _, e := pCreateWindowExW.Call(0, uintptr(unsafe.Pointer(cls)), uintptr(unsafe.Pointer(cls)), 0, 0, 0, 0, 0, hwndMessage, 0, hInst, 0)
	if hwnd == 0 {
		fmt.Println("CreateWindow failed:", e)
		os.Exit(1)
	}
	devs := []rawInputDevice{
		{usUsagePage: 0x01, usUsage: 0x06, dwFlags: ridevInputSink, hwndTarget: hwnd}, // keyboard
		{usUsagePage: 0x01, usUsage: 0x02, dwFlags: ridevInputSink, hwndTarget: hwnd}, // mouse
	}
	if r, _, e := pRegisterRawInputDevices.Call(uintptr(unsafe.Pointer(&devs[0])), uintptr(len(devs)), unsafe.Sizeof(devs[0])); r == 0 {
		fmt.Println("RegisterRawInputDevices failed:", e)
		os.Exit(1)
	}
	fmt.Println("Keyboard and mouse capture started (global, read-only).")
	var m msgT
	for {
		r, _, _ := pGetMessageW.Call(uintptr(unsafe.Pointer(&m)), 0, 0, 0)
		if int32(r) <= 0 {
			return
		}
		pTranslateMessage.Call(uintptr(unsafe.Pointer(&m)))
		pDispatchMessageW.Call(uintptr(unsafe.Pointer(&m)))
	}
}

func waitExit() {
	fmt.Println("Press Enter to close.")
	var b [1]byte
	os.Stdin.Read(b[:])
}

// keyCode maps a Windows virtual key (+ scan code / E0 flag) to the DOM KeyboardEvent.code the overlays use.
func keyCode(vk, scan uint16, e0 bool) string {
	switch vk {
	case 0x10: // Shift: left/right by scan code
		if scan == 0x36 {
			return "ShiftRight"
		}
		return "ShiftLeft"
	case 0x11:
		if e0 {
			return "ControlRight"
		}
		return "ControlLeft"
	case 0x12:
		if e0 {
			return "AltRight"
		}
		return "AltLeft"
	case 0x0D:
		if e0 {
			return "NumpadEnter"
		}
		return "Enter"
	}
	if c, ok := vkCodes[vk]; ok {
		return c
	}
	return fmt.Sprintf("VK%02X", vk)
}

var vkCodes = func() map[uint16]string {
	m := map[uint16]string{
		0x08: "Backspace", 0x09: "Tab", 0x13: "Pause", 0x14: "CapsLock", 0x1B: "Escape", 0x20: "Space",
		0x21: "PageUp", 0x22: "PageDown", 0x23: "End", 0x24: "Home", 0x25: "ArrowLeft", 0x26: "ArrowUp", 0x27: "ArrowRight", 0x28: "ArrowDown",
		0x2C: "PrintScreen", 0x2D: "Insert", 0x2E: "Delete",
		0x5B: "MetaLeft", 0x5C: "MetaRight", 0x5D: "ContextMenu",
		0x6A: "NumpadMultiply", 0x6B: "NumpadAdd", 0x6D: "NumpadSubtract", 0x6E: "NumpadDecimal", 0x6F: "NumpadDivide", 0x90: "NumLock", 0x91: "ScrollLock",
		0xBA: "Semicolon", 0xBB: "Equal", 0xBC: "Comma", 0xBD: "Minus", 0xBE: "Period", 0xBF: "Slash", 0xC0: "Backquote",
		0xDB: "BracketLeft", 0xDC: "Backslash", 0xDD: "BracketRight", 0xDE: "Quote", 0xE2: "IntlBackslash",
	}
	for i := uint16(0); i < 26; i++ {
		m[0x41+i] = "Key" + string(rune('A'+i))
	}
	for i := uint16(0); i < 10; i++ {
		m[0x30+i] = "Digit" + string(rune('0'+i))
		m[0x60+i] = "Numpad" + string(rune('0'+i))
	}
	for i := uint16(0); i < 24; i++ {
		m[0x70+i] = fmt.Sprintf("F%d", i+1)
	}
	return m
}()
