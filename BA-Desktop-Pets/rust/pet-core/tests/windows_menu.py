"""Check reused WinUI menus stay above the topmost desktop characters."""

import ctypes
from ctypes import wintypes
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from windows_driver import automation, children, enum_callback, top_window, user, wait_for
from windows_smoke import tray_menu


ROOT = Path(__file__).resolve().parents[3]
user.GetWindowLongW.argtypes = [wintypes.HWND, ctypes.c_int]
user.SetWindowLongW.argtypes = [wintypes.HWND, ctypes.c_int, ctypes.c_long]
user.GetForegroundWindow.restype = wintypes.HWND
user.CreateWindowExW.argtypes = [wintypes.DWORD, wintypes.LPCWSTR, wintypes.LPCWSTR, wintypes.DWORD,
    ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, wintypes.HWND, wintypes.HMENU,
    wintypes.HINSTANCE, ctypes.c_void_p]
user.CreateWindowExW.restype = wintypes.HWND
user.SetForegroundWindow.argtypes = [wintypes.HWND]
user.DestroyWindow.argtypes = [wintypes.HWND]


def assert_above(menu, actors):
    windows = []

    @enum_callback
    def visit(hwnd, _):
        windows.append(hwnd)
        return True

    user.EnumWindows(visit, 0)
    assert user.GetWindowLongW(menu, -20) & 8, "Reopened menu lost WS_EX_TOPMOST"
    assert all(windows.index(menu) < windows.index(actor) for actor in actors), "Character covers menu"


def above_normal(actors, normal):
    windows = []

    @enum_callback
    def visit(hwnd, _):
        windows.append(hwnd)
        return True

    user.EnumWindows(visit, 0)
    return all(windows.index(actor) < windows.index(normal) for actor in actors)


def check_normal_window(actors):
    bounds = wintypes.RECT()
    assert user.GetWindowRect(actors[0], ctypes.byref(bounds))
    normal = user.CreateWindowExW(0x80, "STATIC", "BA Desktop Pets · 普通窗口回归", 0x90000000,
        bounds.left - 12, bounds.top - 12, bounds.right - bounds.left + 24,
        bounds.bottom - bounds.top + 24, None, None, None, None)
    assert normal
    try:
        assert not user.GetWindowLongW(normal, -20) & 8
        for _ in range(2):
            user.SetForegroundWindow(normal)
            time.sleep(.1)
            windows = []

            @enum_callback
            def visit(hwnd, _):
                windows.append(hwnd)
                return True

            user.EnumWindows(visit, 0)
            assert all(windows.index(actor) < windows.index(normal) for actor in actors), \
                "Normal foreground window covers a newly shown character"
    finally:
        user.DestroyWindow(normal)


def main(binary, count):
    binary = Path(binary).resolve(strict=True)
    cursor = wintypes.POINT()
    identifiers = ["one", "two"][:count]
    assert user.GetCursorPos(ctypes.byref(cursor))
    with tempfile.TemporaryDirectory(prefix="menu-", dir=ROOT / "build-rust-pet") as scratch:
        data = Path(scratch)
        (data / "characters.json").write_text(json.dumps({
            "layout": 1, "selected": "one", "characters": [
                {"id": ident, "name": "Menu regression " + ident, "path": str(ROOT / "assets/Reisa.glb"),
                 "mode": "cafe", "active": True, "activation_order": index + 1,
                 "zoom": 1.65, "position": [850 + index * 200, 700 + index * 50]}
                for index, ident in enumerate(identifiers)
            ],
            "options": {"wandering": False, "follow": False, "cafeTracking": False,
                        "menuHintDismissed": True},
        }), encoding="utf-8")
        pet = subprocess.Popen([binary, "--data-dir", data, "--exit-after", "20"])
        actors = []

        def window(title, visible=True):
            return next((found[0] for pid in children(pet.pid)
                         if (found := top_window(title=title, owner=pid, visible=visible))), None)

        def quick():
            bounds = wintypes.RECT()
            assert user.GetWindowRect(actors[0], ctypes.byref(bounds))
            assert user.SetCursorPos((bounds.left + bounds.right) // 2, (bounds.top + bounds.bottom) // 2)
            assert user.PostMessageW(actors[0], 0x0204, 2, 0)
            assert user.PostMessageW(actors[0], 0x0205, 0, 0)
            return wait_for(lambda: window("BA Desktop Pets · 快捷菜单"))

        def hide(menu):
            assert user.PostMessageW(menu, 0x0010, 0, 0)
            wait_for(lambda: not user.IsWindowVisible(menu))

        def demote(menu):
            # Reproduce the native state observed in the long-running user instance.
            # The WinUI presenter still exists, but its HWND has lost WS_EX_TOPMOST.
            assert user.SetWindowPos(menu, -2, 0, 0, 0, 0, 0x0013)
            assert not user.GetWindowLongW(menu, -20) & 8

        try:
            actors = [wait_for(lambda ident=ident: top_window(
                title="Menu regression " + ident, owner=pet.pid, class_name="BaDesktopPetsWindow"))[0]
                for ident in identifiers]
            check_normal_window(actors)
            menu = quick()
            time.sleep(.15)
            assert_above(menu, actors)
            hide(menu)
            for _ in range(3):
                demote(menu)
                assert quick() == menu
                time.sleep(.15)
                assert_above(menu, actors)
                hide(menu)

            menu = quick()
            automation(menu, "Click '打开设置'")
            full = wait_for(lambda: window("BA Desktop Pets · 设置"))
            assert not user.GetWindowLongW(full, -20) & 8, "Full settings must remain a normal window"
            user.SetForegroundWindow(full)
            wait_for(lambda: user.GetForegroundWindow() == full)
            # Recreate the observed mismatch: the native flag says topmost, but
            # the visible character is behind an ordinary foreground window.
            for actor in actors:
                assert user.SetWindowPos(actor, -2, 0, 0, 0, 0, 0x0013)
                user.SetWindowLongW(actor, -20, user.GetWindowLongW(actor, -20) | 8)
            wait_for(lambda: above_normal(actors, full), limit=2)
            assert user.GetForegroundWindow() == full, "Restoring the character layer must not steal focus"
            hide(full)
            demote(menu)
            assert quick() == menu
            assert_above(menu, actors)
            hide(menu)

            tray = tray_menu(pet.pid)
            assert_above(tray, actors)
            hide(tray)
            demote(tray)
            assert tray_menu(pet.pid) == tray
            assert_above(tray, actors)
            hide(tray)
            check_normal_window(actors)
            print(f"Menu regression passed ({count} characters): above normal windows; menus above characters; settings stays normal")
        finally:
            user.SetCursorPos(cursor.x, cursor.y)
            if pet.poll() is None:
                if actors:
                    user.PostMessageW(actors[0], 0x0010, 0, 0)
                try:
                    pet.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    pet.terminate()
                    pet.wait(timeout=5)


if __name__ == "__main__":
    for count in [1, 2]:
        main(sys.argv[1], count)
