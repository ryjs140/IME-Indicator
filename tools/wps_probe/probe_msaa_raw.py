# -*- coding: utf-8 -*-
"""MSAA OBJID_CARET 在 WPS 文档窗口上的真实返回值（raw vtable 调用）

comtypes 生成的 IAccessible 包装签名与 byref 参数不匹配，这里直接按
IAccessible vtable 序号调用 accLocation（22）/ get_accState（14）/
get_accRole（13），拿原始 HRESULT 与数值。

用法：.venv\\Scripts\\python.exe tools\\wps_probe\\probe_msaa_raw.py
"""
import ctypes
from ctypes import wintypes

ctypes.windll.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))

import comtypes  # noqa: E402
import win32gui  # noqa: E402

user32 = ctypes.windll.user32
oleacc = ctypes.windll.oleacc
OBJID_CARET = 0xFFFFFFF8
OBJID_CLIENT = 0xFFFFFFFC

VT_I4 = 3
VARIANT = comtypes.automation.VARIANT


def find_doc():
    frames = []

    def cb(h, _):
        if win32gui.GetClassName(h) == "OpusApp":
            frames.append(h)
        return True

    win32gui.EnumWindows(cb, frames)
    docs = []

    def ccb(h, _):
        if win32gui.GetClassName(h) in ("_WwB", "_WwG"):
            docs.append(h)
        return True

    for f in frames:
        win32gui.EnumChildWindows(f, ccb, None)
    return docs[0] if docs else None


def vcall(punk, index, restype, argtypes, *args):
    """按 vtable 序号调用 COM 方法"""
    vtbl = ctypes.cast(punk, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p)))
    fn = ctypes.WINFUNCTYPE(restype, ctypes.c_void_p, *argtypes)(vtbl.contents[index])
    return fn(punk, *args)


def probe(hwnd, objid, label):
    iid = comtypes.GUID("{618736E0-3C3D-11CF-810C-00AA00389B71}")
    p = ctypes.POINTER(comtypes.IUnknown)()
    hr = oleacc.AccessibleObjectFromWindow(
        wintypes.HWND(hwnd), wintypes.DWORD(objid), ctypes.byref(iid), ctypes.byref(p))
    print(f"[{label}] AccessibleObjectFromWindow hr=0x{hr & 0xFFFFFFFF:08X} ptr={bool(p)}")
    if not p:
        return
    left, top, w, h = ctypes.c_long(), ctypes.c_long(), ctypes.c_long(), ctypes.c_long()
    var = VARIANT()
    var.vt = VT_I4
    var.lVal = 0
    hr_loc = vcall(p, 22, ctypes.HRESULT,
                   [ctypes.POINTER(ctypes.c_long), ctypes.POINTER(ctypes.c_long),
                    ctypes.POINTER(ctypes.c_long), ctypes.POINTER(ctypes.c_long), ctypes.c_void_p],
                   ctypes.byref(left), ctypes.byref(top), ctypes.byref(w), ctypes.byref(h),
                   ctypes.byref(var))
    print(f"  accLocation hr=0x{hr_loc & 0xFFFFFFFF:08X} rect=({left.value},{top.value},{w.value},{h.value})")

    vstate = VARIANT()
    vstate.vt = VT_I4
    vstate.lVal = 0
    hr_st = vcall(p, 14, ctypes.HRESULT, [ctypes.c_void_p, ctypes.c_void_p],
                  ctypes.byref(var), ctypes.byref(vstate))
    val = vstate.value if vstate.vt == VT_I4 else -1
    print(f"  accState hr=0x{hr_st & 0xFFFFFFFF:08X} state=0x{val & 0xFFFFFFFF:08X} (INVISIBLE=0x8000, OFFSCREEN=0x10000)")

    vrole = VARIANT()
    vrole.vt = VT_I4
    hr_r = vcall(p, 13, ctypes.HRESULT, [ctypes.c_void_p, ctypes.c_void_p],
                 ctypes.byref(var), ctypes.byref(vrole))
    print(f"  accRole hr=0x{hr_r & 0xFFFFFFFF:08X} role={vrole.value if vrole.vt == VT_I4 else '?'} (ROLE_SYSTEM_CARET=0xFFFFFFF8=-8)")


def main():
    doc = find_doc()
    print(f"doc hwnd=0x{doc:X} class={win32gui.GetClassName(doc)!r} rect={win32gui.GetWindowRect(doc)}")
    probe(doc, OBJID_CARET, "OBJID_CARET")
    probe(doc, OBJID_CLIENT, "OBJID_CLIENT(对照)")


if __name__ == "__main__":
    main()

