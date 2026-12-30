"""Exercise live bubble composition on an interactive Windows desktop with blur enabled."""

import ctypes as c
from ctypes import wintypes as w
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from windows_driver import top_window, user, wait_for


gdi = c.WinDLL('gdi32')
for function in (user.CreateWindowExW, user.GetDC, gdi.CreateSolidBrush,
                 gdi.CreateCompatibleDC, gdi.CreateCompatibleBitmap, gdi.SelectObject):
    function.restype = c.c_void_p


def fill(window, width, height, left, right):
    dc = w.HDC(user.GetDC(window))
    try:
        for x1, x2, color in [(0, width // 2, left), (width // 2, width, right)]:
            brush = w.HBRUSH(gdi.CreateSolidBrush(color * 0x010101))
            try:
                assert user.FillRect(dc, c.byref(w.RECT(x1, 0, x2, height)), brush)
            finally:
                gdi.DeleteObject(brush)
        gdi.GdiFlush()
    finally:
        user.ReleaseDC(window, dc)


def sample(x, y, width, height):
    screen = w.HDC(user.GetDC(None))
    memory = w.HDC(gdi.CreateCompatibleDC(screen))
    bitmap = w.HBITMAP(gdi.CreateCompatibleBitmap(screen, width, height))
    previous = c.c_void_p(gdi.SelectObject(memory, bitmap))
    try:
        assert gdi.BitBlt(memory, 0, 0, width, height, screen, x, y, 0x40CC0020)
        def value(i, j):
            return gdi.GetPixel(memory, i, j) & 255
        text = [value(i, j) for i in range(8, 92) for j in range(5, height - 5)]
        center = width // 2
        edge = value(center + 2, height // 2) - value(center - 2, height // 2)
        return value(width - 48, height // 2), min(text), max(text), edge
    finally:
        gdi.SelectObject(memory, previous)
        gdi.DeleteObject(bitmap)
        gdi.DeleteDC(memory)
        user.ReleaseDC(None, screen)


def check(binary, blur, opacity):
    with tempfile.TemporaryDirectory(prefix='bubble-') as scratch:
        data = Path(scratch) / 'data'
        data.mkdir()
        (data / 'settings.ini').write_text(
            f'[UI]\nMenuHintDismissed=1\n[Behavior]\nWalking=0\n[Messages]\nBlur={blur}\nOpacity={opacity}\n')
        env = dict(os.environ, CODEX_HOME=scratch, BA_DESKTOP_PETS_PROGRAM_DIR=scratch)
        args = [binary, '--data-dir', str(data)]
        pet = subprocess.Popen(args + ['--exit-after', '25'], env=env, creationflags=subprocess.CREATE_NO_WINDOW)
        background = None
        try:
            def send(message):
                subprocess.run(args + ['--notify', '--stdin'], env=env, check=True, timeout=5,
                               input=json.dumps(dict(text=message, phase='start')).encode())
                return wait_for(lambda: top_window(owner=pet.pid, title='BA Desktop Pets · Rust Agent\n' + message))[0]

            wait_for(lambda: top_window(owner=pet.pid, class_name='BaDesktopPetsWindow'))
            front = send('First')
            time.sleep(.25)
            glass = top_window(owner=pet.pid, title='BA Desktop Pets · Bubble Glass')
            bounds = w.RECT()
            assert user.GetWindowRect(front, c.byref(bounds))
            x, y = bounds.left, bounds.top
            width, height = bounds.right - x, bounds.bottom - y
            # Place the test pattern behind both layers, without activating it.
            background = w.HWND(user.CreateWindowExW(0x08000080, 'STATIC', '', 0x80000000,
                                                      0, 0, 1, 1, None, None, None, None))
            assert background and user.SetWindowPos(background, glass[0] if glass else front,
                                                    x - 12, y - 12, width + 24, height + 24, 0x50)

            def measure(left, right):
                fill(background, width + 24, height + 24, left, right)
                time.sleep(.20)
                return sample(x, y, width, height)

            dark = measure(16, 16)
            light = measure(240, 240)
            print(f'Blur {blur}, opacity {opacity}: dark={dark}, light={light}', flush=True)
            assert light[0] - dark[0] > (10 if opacity == 88 else 100)
            assert bool(glass) == bool(blur)
            if opacity == 15:
                assert dark[2] > 240 and light[1] < 15, (dark, light)
            assert send('Second') == front
            assert abs(measure(16, 16)[0] - dark[0]) < 8
            edge = measure(0, 255)[3]
            inverse = measure(255, 0)[3]
            print(f'Edge contrast {edge}, inverted {inverse}', flush=True)
            assert abs(edge + inverse) < 16
            if opacity == 15:
                assert (abs(edge) < 160 if blur else edge > 195)
            if blur:
                wait_for(lambda: not user.IsWindowVisible(front), limit=6)
                wait_for(lambda: not user.IsWindowVisible(glass[0]), limit=1)
            return edge
        finally:
            if background:
                user.DestroyWindow(background)
            if pet.poll() is None:
                pet.terminate()
            pet.wait(timeout=5)


if __name__ == '__main__':
    exe = str(Path(sys.argv[1]).resolve(strict=True))
    check(exe, 8, 88)
    normal = check(exe, 8, 15)
    strong = check(exe, 24, 15)
    clear = check(exe, 0, 15)
    assert abs(strong) < abs(normal) < abs(clear)
