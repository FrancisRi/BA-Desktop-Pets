"""Exercise real mouse capture and visible taskbar clearance on the Windows desktop."""

import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[3]
from windows_driver import children, top_window, user, wait_for

LEFT_DOWN, LEFT_UP, RIGHT_DOWN, RIGHT_UP = 0x02, 0x04, 0x08, 0x10
WM_CANCELMODE = 0x001F


class MonitorInfo(ctypes.Structure):
    _fields_ = [
        ("size", wintypes.DWORD),
        ("screen", wintypes.RECT),
        ("work", wintypes.RECT),
        ("flags", wintypes.DWORD),
    ]


user.MonitorFromWindow.argtypes = [wintypes.HWND, wintypes.DWORD]
user.MonitorFromWindow.restype = wintypes.HMONITOR
user.GetMonitorInfoW.argtypes = [wintypes.HMONITOR, ctypes.POINTER(MonitorInfo)]


def rect(hwnd):
    bounds = wintypes.RECT()
    assert user.GetWindowRect(hwnd, ctypes.byref(bounds))
    return bounds


def hit(hwnd):
    bounds = rect(hwnd)
    width, height = bounds.right - bounds.left, bounds.bottom - bounds.top
    for y in range(bounds.top + height // 5, bounds.top + height * 3 // 4, 3):
        for dx in range(0, width // 2, 3):
            for x in [bounds.left + width // 2 + dx, bounds.left + width // 2 - dx]:
                if user.WindowFromPoint(wintypes.POINT(x, y)) == hwnd:
                    return x, y


def edge_pixel(hwnd, work, top=False):
    bounds = rect(hwnd)
    first = max(work.top, bounds.top)
    last = min(bounds.bottom, work.bottom)
    rows = range(first, last) if top else reversed(range(first, last))
    for y in rows:
        for x in range(max(work.left, bounds.left), min(work.right, bounds.right), 3 if top else 2):
            if user.WindowFromPoint(wintypes.POINT(x, y)) == hwnd:
                return y


def button(flag):
    user.mouse_event(flag, 0, 0, 0, 0)
    time.sleep(0.13)


def check(binary, root, model, mode, zoom, cancel):
    data = root / f"{model.stem}-{mode}-{zoom}"
    data.mkdir()
    profile = data / "characters.json"
    profile.write_text(json.dumps({
        "layout": 1,
        "selected": "test",
        "characters": [{
            "id": "test", "name": "Motion regression", "path": str(model),
            "active": True, "activation_order": 1, "mode": mode, "zoom": zoom,
        }],
        "options": {"wandering": False, "battleWalking": False, "cafeTracking": False,
                    "rightDragRotation": True},
    }), encoding="utf-8")
    pet = subprocess.Popen([binary, "--data-dir", data, "--exit-after", "30"])

    def saved_position():
        try:
            return json.loads(profile.read_text(encoding="utf-8"))["characters"][0].get("position")
        except PermissionError:
            return None

    def menu():
        for pid in children(pet.pid):
            if window := top_window(title="BA Desktop Pets · 快捷菜单", owner=pid):
                return window

    try:
        surface, _ = wait_for(lambda: top_window(title="Motion regression", owner=pet.pid,
                                                  class_name="BaDesktopPetsWindow"))
        if os.environ.get("BA_DESKTOP_PETS_BACKEND") == "dcomp":
            assert user.GetWindowLongW(surface, -20) & 0x00200000, "Unexpected layered fallback"
        monitor = MonitorInfo(size=ctypes.sizeof(MonitorInfo))
        assert user.GetMonitorInfoW(user.MonitorFromWindow(surface, 2), ctypes.byref(monitor))
        starting_position = wait_for(saved_position)
        x, y = wait_for(lambda: hit(surface))
        assert user.SetCursorPos(x, y)
        button(RIGHT_DOWN)
        assert user.SetCursorPos(x - 130, y)
        time.sleep(0.25)
        button(RIGHT_UP)
        assert not menu()

        x, y = wait_for(lambda: hit(surface))
        assert user.SetCursorPos(x, y)
        button(LEFT_DOWN)
        if model.stem.startswith("Koyuki (Pajama)--") and zoom == 1.65:
            starting_top = wait_for(lambda: edge_pixel(surface, monitor.work, top=True))
            assert user.SetCursorPos(x + 8, y)
            lift_top = starting_top
            deadline = time.monotonic() + 1.0
            while time.monotonic() < deadline:
                visible_top = edge_pixel(surface, monitor.work, top=True)
                if visible_top is not None:
                    lift_top = min(lift_top, visible_top)
                time.sleep(0.008)
            ascent = starting_top - lift_top
            assert ascent < (monitor.work.bottom - monitor.work.top) * 0.15, (mode, ascent)
            print(f"Sleepwear Koyuki {mode}: horizontal pickup moves the visible top up {ascent}px")
        destination = (x - 140, min(monitor.work.bottom + 16, monitor.screen.bottom - 1))
        assert user.SetCursorPos(*destination)
        time.sleep(0.3)
        if cancel:
            assert user.PostMessageW(surface, WM_CANCELMODE, 0, 0)
            wait_for(lambda: (position := saved_position()) and position != starting_position)
        button(LEFT_UP)
        position = wait_for(lambda: (p := saved_position()) and p != starting_position and p)
        time.sleep(0.5)
        dpi = user.GetDpiForWindow(surface)
        expected_gap = 6 * dpi / 96
        position_gap = monitor.work.bottom - position[1]
        # The resting outline reserves room below the anchor before the taskbar.
        assert position_gap >= expected_gap - 1, (position, dpi, position_gap)
        gap = monitor.work.bottom - 1 - wait_for(lambda: edge_pixel(surface, monitor.work))
        assert gap >= expected_gap - 1, (model.name, mode, zoom, dpi, gap)

        x, y = wait_for(lambda: hit(surface))
        assert user.SetCursorPos(x, y)
        before = rect(surface)
        button(RIGHT_DOWN)
        assert user.SetCursorPos(x - 130, y)
        time.sleep(0.25)
        during = rect(surface)
        button(RIGHT_UP)
        after = rect(surface)
        for previous, current in [(before, during), (during, after)]:
            if (previous.right - previous.left, previous.bottom - previous.top) == (
                    current.right - current.left, current.bottom - current.top):
                assert abs(previous.left - current.left) <= 1
                assert abs(previous.top - current.top) <= 1
        assert not menu()

        x, y = wait_for(lambda: hit(surface))
        assert user.SetCursorPos(x, y)
        button(RIGHT_DOWN)
        button(RIGHT_UP)
        wait_for(menu)
        print(f"{model.name} {mode} {zoom:.0%}: drag/drop, gap {gap}px at {dpi} DPI, edge rotation, quick menu")
    finally:
        user.mouse_event(LEFT_UP | RIGHT_UP, 0, 0, 0, 0)
        if pet.poll() is None:
            window = top_window(title="Motion regression", owner=pet.pid, visible=False)
            if window:
                user.PostMessageW(window[0], 0x0010, 0, 0)
            try:
                pet.wait(timeout=2)
            except subprocess.TimeoutExpired:
                pet.terminate()
                pet.wait(timeout=5)


def main():
    binary = Path(sys.argv[1]).resolve(strict=True)
    models = [Path(path).resolve(strict=True) for path in sys.argv[2:]]
    models = models or [ROOT / "assets" / "Reisa.glb"]
    cursor = wintypes.POINT()
    assert user.GetCursorPos(ctypes.byref(cursor))
    try:
        with tempfile.TemporaryDirectory(prefix="motion-", dir=ROOT / "build-rust-pet") as scratch:
            for model in models:
                for mode, zoom, cancel in [
                    ("cafe", 0.45, False), ("battle", 1.65, True), ("formation", 1.65, False)
                ]:
                    check(binary, Path(scratch), model, mode, zoom, cancel)
    finally:
        user.SetCursorPos(cursor.x, cursor.y)


if __name__ == "__main__":
    main()
