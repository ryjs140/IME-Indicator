# -*- coding: utf-8 -*-
"""WPS COM 通道可行性探针（阶段一取证）

目的：在真实 WPS 上验证「Word 兼容对象模型能否给出真实插入符矩形」。
只读，不修改文档内容；--new 建的空文档退出时关闭且不保存。

用法：
    .venv\\Scripts\\python.exe tools\\wps_probe\\probe_com_basic.py --attach
    .venv\\Scripts\\python.exe tools\\wps_probe\\probe_com_basic.py --new
"""
import sys
import time
import traceback

import pythoncom
import win32com.client


def safe(label, fn):
    try:
        v = fn()
        print(f"  {label} = {v!r}")
        return v
    except Exception as e:
        print(f"  {label} !! {e!r}")
        return None


def dump_point(win, rng, tag):
    try:
        l, t, w, h = win.GetPoint(rng)
        print(f"  [{tag}] GetPoint -> L={l} T={t} W={w} H={h}")
        return (l, t, w, h)
    except Exception as e:
        print(f"  [{tag}] GetPoint !! {e!r}")
        return None


def probe_app(app, created_doc=None):
    print(f"  Name={safe('app.Name', lambda: app.Name)}")
    print(f"  Version={safe('app.Version', lambda: app.Version)}")
    print(f"  Documents.Count={safe('Documents.Count', lambda: app.Documents.Count)}")
    print(f"  app.Windows.Count={safe('app.Windows.Count', lambda: app.Windows.Count)}")
    doc = safe("ActiveDocument", lambda: app.ActiveDocument)
    if doc is None:
        return
    print(f"  doc.Name={safe('doc.Name', lambda: doc.Name)}")
    print(f"  doc.Windows.Count={safe('doc.Windows.Count', lambda: doc.Windows.Count)}")
    win = None
    for label, fn in (
        ("app.ActiveWindow", lambda: app.ActiveWindow),
        ("doc.ActiveWindow", lambda: doc.ActiveWindow),
        ("doc.Windows(1)", lambda: doc.Windows(1)),
    ):
        win = safe(label, fn)
        if win is not None:
            print(f"    -> 采用 {label} 作为 Window")
            break
    if win is None:
        print("  !! 三条窗口路径全失败，无法 GetPoint")
        return
    safe("win.Caption", lambda: win.Caption)
    safe("win.Hwnd", lambda: win.Hwnd)
    safe("win.View.Zoom.Percentage", lambda: win.View.Zoom.Percentage)
    safe("win.WindowState", lambda: win.WindowState)

    sel = safe("Selection", lambda: app.Selection)
    if sel is None:
        return
    safe("Selection.Type", lambda: sel.Type)
    rng = safe("Selection.Range", lambda: sel.Range)
    if rng is None:
        return
    safe("Range.Start", lambda: rng.Start)
    safe("Range.End", lambda: rng.End)
    dump_point(win, rng, "collapsed")
    try:
        s = rng.Start
        one = doc.Range(s, min(s + 1, doc.Content.End))
        print(f"  1 字符 Range: [{one.Start},{one.End}) Text={one.Text!r}")
        dump_point(win, one, "one-char")
    except Exception as e:
        print(f"  1 字符 Range !! {e!r}")


def main():
    mode = "--new" if "--new" in sys.argv else "attach"
    pythoncom.CoInitialize()
    print(f"== 附着模式：{mode} ==")
    app = None
    if mode == "attach":
        try:
            app = win32com.client.GetActiveObject("KWPS.Application")
            print("  GetActiveObject(KWPS.Application) 命中 ROT")
        except Exception as e:
            print(f"  GetActiveObject !! {e!r}")
            print("  改走 Dispatch（可能新建实例）")
    if app is None:
        app = win32com.client.Dispatch("KWPS.Application")
        print("  Dispatch(KWPS.Application) 成功")
    safe("Visible:=True", lambda: setattr(app, "Visible", True))

    created = None
    if app.Documents.Count == 0:
        created = app.Documents.Add()
        print("  Documents.Add() 新建空文档")
        time.sleep(1.2)
    probe_app(app, created)

    print("== 缓存语义：Range 是否快照 ==")
    try:
        r0 = app.Selection.Range
        print(f"  旧 Range.Start={r0.Start}")
        for i in range(2):
            time.sleep(0.2)
            print(f"  新 Range.Start={app.Selection.Range.Start}；旧 Range.Start={r0.Start}")
    except Exception as e:
        print(f"  !! {e!r}")

    if created is not None:
        print("== 清理 ==")
        safe("doc.Close(0)", lambda: created.Close(0))
        if app.Documents.Count == 0:
            safe("app.Quit()", lambda: app.Quit())
    pythoncom.CoUninitialize()


if __name__ == "__main__":
    try:
        main()
    except Exception:
        traceback.print_exc()
        sys.exit(1)
