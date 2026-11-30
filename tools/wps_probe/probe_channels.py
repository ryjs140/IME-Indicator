# -*- coding: utf-8 -*-
"""WPS 上四条通用通道的失效取证（对照 dsqm/上游结论）

对同一时刻的 WPS 前台窗口，依次测：
  1) GetGUIThreadInfo(hwndCaret / rcCaret)
  2) MSAA AccessibleObjectFromWindow(OBJID_CARET).accLocation
  3) UIA 焦点元素 control type + 是否支持 TextPattern / GetSelection
  4) ImmGetContext / ImmGetDefaultIMEWnd（TSF 还是 IMM）
另测：IME 开关状态能否读到（WM_IME_CONTROL），这关系到状态灯是否可用。

用法：.venv\\Scripts\\python.exe tools\\wps_probe\\probe_channels.py
"""
import ctypes
from ctypes import wintypes

import comtypes
import comtypes.client  # noqa: F401
import uiautomation as auto
import win32con
import win32gui
import win32process

user32 = ctypes.windll.user32
imm32 = ctypes.windll.imm32
oleacc = ctypes.windll.oleacc

OBJID_CARET = 0xFFFFFFF8


class GUITHREADINFO(ctypes.Structure):
    _fields_ = [
        ("cbSize", wintypes.DWORD),
        ("flags", wintypes.DWORD),
        ("hwndActive", wintypes.HWND),
        ("hwndFocus", wintypes.HWND),
        ("hwndCapture", wintypes.HWND),
        ("hwndMenuOwner", wintypes.HWND),
        ("hwndMoveSize", wintypes.HWND),
        ("hwndCaret", wintypes.HWND),
        ("rcCaret", wintypes.RECT),
    ]


def find_frame():
    out = []

    def cb(hwnd, _):
        if win32gui.GetClassName(hwnd) == "OpusApp":
            out.append(hwnd)
        return True

    win32gui.EnumWindows(cb, out)
    return out


def main():
    frames = find_frame()
    print("OpusApp:", [(hex(h), win32gui.GetWindowRect(h), win32gui.IsWindowVisible(h)) for h in frames])
    fg = win32gui.GetForegroundWindow()
    print(f"foreground: 0x{fg:X} {win32gui.GetClassName(fg)!r} {win32gui.GetWindowText(fg)[:30]!r}")

    # 用 WPS 的文档窗口做测试对象（不要求它在前台，GUIThreadInfo 按线程号查）
    frame = frames[0]
    tid = win32process.GetWindowThreadProcessId(frame)[0]
    pid = win32process.GetWindowThreadProcessId(frame)[1]
    print(f"wps frame tid={tid} pid={pid}")

    print("\n== 1. GetGUIThreadInfo ==")
    gi = GUITHREADINFO()
    gi.cbSize = ctypes.sizeof(GUITHREADINFO)
    ok = user32.GetGUIThreadInfo(tid, ctypes.byref(gi))
    print(f"  ret={ok} err={ctypes.get_last_error()}")
    print(f"  hwndFocus=0x{gi.hwndFocus or 0:X} class={win32gui.GetClassName(gi.hwndFocus) if gi.hwndFocus else '?'!r}")
    print(f"  hwndCaret=0x{gi.hwndCaret or 0:X}  rcCaret=({gi.rcCaret.left},{gi.rcCaret.top},{gi.rcCaret.right},{gi.rcCaret.bottom})")

    print("\n== 2. MSAA OBJID_CARET ==")
    iid = comtypes.GUID("{618736E0-3C3D-11CF-810C-00AA00389B71}")
    pacc = ctypes.POINTER(comtypes.IUnknown)()
    hres = oleacc.AccessibleObjectFromWindow(
        wintypes.HWND(frame), wintypes.DWORD(OBJID_CARET),
        ctypes.byref(iid), ctypes.byref(pacc))
    print(f"  AccessibleObjectFromWindow hr=0x{hres & 0xFFFFFFFF:08X} pacc={bool(pacc)}")
    if pacc:
        try:
            acc = ctypes.cast(pacc, ctypes.POINTER(comtypes.gen.IAccessible)) if hasattr(comtypes, "gen") else None
        except Exception:
            acc = None
        print(f"  (对象已返回，accLocation 需 IAccessible vtable，见下)")

    print("\n== 3. UIA ==")
    try:
        el = auto.GetFocusedControl()
        print(f"  focused: {el.ControlTypeName} name={el.Name!r} class={el.ClassName!r} hwnd=0x{el.NativeWindowHandle:X}")
        try:
            tp = el.GetPattern(auto.PatternId.TextPattern)
            print(f"  TextPattern: {tp}")
            if tp:
                print(f"    GetSelection={tp.GetSelection()}")
        except Exception as e:
            print(f"  TextPattern !! {e!r}")
        try:
            tp2 = el.GetPattern(auto.PatternId.TextPattern2)
            print(f"  TextPattern2: {tp2}")
        except Exception as e:
            print(f"  TextPattern2 !! {e!r}")
        try:
            vp = el.GetPattern(auto.PatternId.ValuePattern)
            print(f"  ValuePattern: {vp}")
        except Exception as e:
            print(f"  ValuePattern !! {e!r}")
    except Exception as e:
        print(f"  GetFocusedControl !! {e!r}")

    print("\n== 4. IMM ==")
    hwnd_doc = gi.hwndFocus or frame
    himc = imm32.ImmGetContext(wintypes.HWND(hwnd_doc))
    print(f"  ImmGetContext(0x{hwnd_doc:X}) = 0x{himc or 0:X}")
    ime_wnd = imm32.ImmGetDefaultIMEWnd(wintypes.HWND(hwnd_doc))
    print(f"  ImmGetDefaultIMEWnd = 0x{ime_wnd or 0:X}")

    if ime_wnd:
        WM_IME_CONTROL = 0x283
        IMC_GETOPENSTATUS = 5
        IMC_GETCONVERSIONMODE = 1
        r = ctypes.c_size_t()
        ok = user32.SendMessageTimeoutW(wintypes.HWND(ime_wnd), WM_IME_CONTROL, IMC_GETOPENSTATUS, 0,
                                        0x2, 500, ctypes.byref(r))
        print(f"  IMC_GETOPENSTATUS ret={ok} open={r.value}")
        ok = user32.SendMessageTimeoutW(wintypes.HWND(ime_wnd), WM_IME_CONTROL, IMC_GETCONVERSIONMODE, 0,
                                        0x2, 500, ctypes.byref(r))
        print(f"  IMC_GETCONVERSIONMODE ret={ok} conv={r.value} (bit0=NATIVE 中文)")


if __name__ == "__main__":
    main()
