"""Time the actual bubble window with an isolated profile and synthetic Codex history."""
import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import uuid

from windows_driver import enum_callback, top_window, user, wait_for


class Packet(ctypes.Structure):
    _fields_ = [('id', ctypes.c_size_t), ('length', wintypes.DWORD), ('data', ctypes.c_void_p)]


def receiver(pid):
    result = None

    @enum_callback
    def visit(hwnd, _):
        nonlocal result
        owner = wintypes.DWORD()
        user.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid:
            title = ctypes.create_unicode_buffer(128)
            user.GetWindowTextW(hwnd, title, len(title))
            if title.value.startswith('BA Desktop Pets · 消息接收器 '):
                result = hwnd
                return False
        return True

    user.EnumWindows(visit, 0)
    return result


def main(binary):
    with tempfile.TemporaryDirectory(prefix='pet-latency-') as work:
        root = Path(work)
        data = root / 'data'
        data.mkdir()
        (data / 'settings.ini').write_text('[UI]\nMenuHintDismissed=1\n[Behavior]\nWalking=0\n')
        session = str(uuid.uuid4())
        turn = str(uuid.uuid4())
        path = root / 'sessions' / f'rollout-latency-{session}.jsonl'
        path.parent.mkdir()
        link = dict(session=session, turn=turn, transcript=str(path))
        # 10 MiB before the new turn, typical of a long session.
        line = b'{"type":"other","payload":"' + b'x' * 4066 + b'"}\n'
        assert len(line) == 4096
        started = dict(type='event_msg', payload=dict(type='task_started', turn_id=turn))
        path.write_bytes(line * 2560 + (json.dumps(started) + '\n').encode())
        env = dict(os.environ, CODEX_HOME=work, BA_DESKTOP_PETS_PROGRAM_DIR=work)
        pet = subprocess.Popen([binary, '--data-dir', str(data)], env=env,
                               creationflags=subprocess.CREATE_NO_WINDOW)
        host = None
        try:
            host = wait_for(lambda: receiver(pet.pid))
            wait_for(lambda: top_window(owner=pet.pid, class_name='BaDesktopPetsWindow'))
            time.sleep(.3)

            def send(phase, text, codex=None):
                buf = ctypes.create_string_buffer(json.dumps(dict(
                    source='Codex', phase=phase, text=text, codex=codex)).encode())
                packet = Packet(0x42415253, len(buf.value), ctypes.addressof(buf))
                accepted = ctypes.c_size_t()
                sent = time.perf_counter()
                ok = user.SendMessageTimeoutW(wintypes.HWND(host), 0x004a, 0, ctypes.byref(packet),
                                              2, 1500, ctypes.byref(accepted))
                assert ok and accepted.value
                return sent

            def visible(label, text, sent):
                title = 'BA Desktop Pets · Rust Agent\n' + text
                while not top_window(owner=pet.pid, title=title):
                    if time.perf_counter() - sent > 30:
                        raise AssertionError(f'Missing bubble: {text}')
                    time.sleep(.002)
                print(f'{label}: {(time.perf_counter() - sent) * 1000:.1f} ms', flush=True)

            def append(text):
                record = dict(type='response_item', payload=dict(
                    type='message', role='assistant', phase='commentary',
                    content=[dict(type='output_text', text=text)]))
                with path.open('a', encoding='utf8') as f:
                    f.write(json.dumps(record) + '\n')
                return time.perf_counter()

            visible('Start', 'Start', send('start', 'Start', link))
            time.sleep(1.55)
            visible('Progress after 10 MiB', 'First', append('First'))
            time.sleep(1.65)
            visible('Live progress', 'Next', append('Next'))
            time.sleep(1.65)
            visible('Stop', 'Done', send('end', 'Done', link))
            visible('Next start', 'New', send('start', 'New'))
            visible('Immediate progress', 'Fast', send('progress', 'Fast'))
            visible('Immediate end', 'Result', send('end', 'Result'))
            visible('Next message', 'Message', send('message', 'Message'))
        finally:
            if host and pet.poll() is None:
                user.PostMessageW(host, 0x0010, 0, 0)
            try:
                pet.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pet.terminate()
                pet.wait(timeout=5)


if __name__ == '__main__':
    main(sys.argv[1])
