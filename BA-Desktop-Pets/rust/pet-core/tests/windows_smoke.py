"""Exercise the Rust application and the single-file release through WinUI."""

import hashlib
import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path
import subprocess
import shutil
import struct
import sys
import tempfile
import time
import tomllib
import uuid
import zipfile

ROOT = Path(__file__).resolve().parents[3]
from windows_driver import automation, children, click_model_row, enum_callback, top_window, user, wait_for


class TrayIdentifier(ctypes.Structure):
    _fields_ = [("size", wintypes.DWORD), ("window", wintypes.HWND),
                ("id", wintypes.UINT), ("guid", ctypes.c_byte * 16)]


def tray_receiver(owner):
    icon_rect = ctypes.WinDLL("shell32").Shell_NotifyIconGetRect
    icon_rect.argtypes = [ctypes.POINTER(TrayIdentifier), ctypes.POINTER(wintypes.RECT)]
    found = None

    @enum_callback
    def visit(window, _):
        nonlocal found
        pid = wintypes.DWORD()
        user.GetWindowThreadProcessId(window, ctypes.byref(pid))
        if pid.value == owner:
            icon = TrayIdentifier(size=ctypes.sizeof(TrayIdentifier), window=window, id=1)
            if icon_rect(ctypes.byref(icon), ctypes.byref(wintypes.RECT())) == 0:
                found = window
                return False
        return True

    user.EnumWindows(visit, 0)
    return found


def tray_menu(owner):
    receiver = wait_for(lambda: tray_receiver(owner))
    assert user.PostMessageW(receiver, 0x8002, 1, 0x0205)
    assert user.PostMessageW(receiver, 0x8002, 0, (1 << 16) | 0x007B)
    return wait_for(lambda: next((menu[0] for pid in children(owner) if (
        menu := top_window(title='BA Desktop Pets · 托盘菜单', owner=pid))), None))


def migration_fixture(asset):
    data = asset.read_bytes()
    json_length = struct.unpack_from('<I', data, 12)[0]
    document = json.loads(data[20:20 + json_length])
    document['asset']['generator'] = 'BA Desktop Pets migration test'
    json_data = json.dumps(document).encode()
    json_data += b' ' * (-len(json_data) % 4)
    remaining_chunks = data[20 + json_length:]
    return (struct.pack('<4sIII4s', b'glTF', 2, 20 + len(json_data) + len(remaining_chunks),
                        len(json_data), b'JSON') + json_data + remaining_chunks)


def main(binary):
    binary = Path(binary).resolve(strict=True)
    launcher = binary.name.lower().endswith('-x64.exe')
    preview = binary.name.lower() == 'ba desktop pets-rust.exe'
    portable = binary.suffix.lower() == '.zip'
    output = ROOT / 'build-rust-pet'
    with tempfile.TemporaryDirectory(prefix='smoke-', dir=output) as scratch:
        work = Path(scratch)
        program = work / 'program'
        program.mkdir()
        if launcher:
            binary = Path(shutil.copy2(binary, program / binary.name))
        data = work / 'data'
        data.mkdir()
        profile = data / ('rust-characters.json' if preview else 'characters.json')
        release_home = work / 'release-home'
        model_root = release_home if launcher else program
        models = data / 'rust-models' if preview else model_root / 'model'
        codex_home = work / 'codex'
        codex_home.mkdir()
        config = codex_home / 'config.toml'
        config.write_text('# existing Codex comment\nexample = true\n[[hooks.UserPromptSubmit]]\n'
                          '[[hooks.UserPromptSubmit.hooks]]\ntype = "command"\ncommand = "existing.exe"\n'
                          '[[hooks.UserPromptSubmit]]\n[[hooks.UserPromptSubmit.hooks]]\n'
                          'type = "command"\ncommand = \'C:\\Old\\BA-Cafe-Pets.exe --codex-hook\'\n'
                          '[[hooks.UserPromptSubmit]]\n[[hooks.UserPromptSubmit.hooks]]\n'
                          'type = "command"\ncommand = \'"C:\\Old\\BA-Cafe-Pets.exe" --codex-hook\'\n',
                          encoding='utf-8')
        home = work / 'user'
        home.mkdir()
        claude = work / 'claude'
        env = dict(os.environ, CODEX_HOME=str(codex_home), USERPROFILE=str(home), CLAUDE_CONFIG_DIR=str(claude),
                   BA_DESKTOP_PETS_PROGRAM_DIR=str(program), BA_DESKTOP_PETS_HOME=str(release_home))
        default = json.loads((ROOT / 'assets/default-model.json').read_text(encoding='utf-8'))['file']
        asset = ROOT / 'assets' / default
        legacy_model = migration_fixture(asset)
        name = Path(default).stem
        quick_target = '备用模型' if preview else name
        def seed_profile():
            source = (models if preview else program / 'models') / 'MigrationPet.glb'
            source.parent.mkdir(exist_ok=True)
            source.write_bytes(legacy_model)
            saved = json.dumps({'selected': 'legacy', 'characters': [{
                'id': 'legacy', 'name': 'MigrationPet', 'path': str(source), 'mode': 'cafe',
                'active': True, 'zoom': 0.92, 'activationOrder': 7
            }]}).encode()
            profile.write_bytes(saved)
            (data / 'settings.ini').write_text('[Messages]\nBlur=12\nOpacity=74\n', encoding='ascii')
            return saved
        def verify_manifest(directory):
            manifest = json.loads((directory / 'release.json').read_text(encoding='utf-8-sig'))
            assert manifest['engine'] == 'rust-opengl'
            assert manifest['defaultModel'] == default
            assert sorted(path.name for path in (directory / 'model').glob('*.glb')) == [default]
            for item in manifest['files']:
                path = directory / Path(item['path'])
                with path.open('rb') as file:
                    assert hashlib.file_digest(file, 'sha256').hexdigest() == item['sha256'].lower()
                assert path.stat().st_size == item['size']

        if portable:
            unpack = work / 'portable'
            with zipfile.ZipFile(binary) as archive:
                archive.extractall(unpack)
            verify_manifest(unpack)
            binary = unpack / 'BA Desktop Pets.exe'
        if launcher:
            subprocess.run([binary, '--prepare-only'], env=env, timeout=45, check=True)
            cache, = (path.parent for path in release_home.glob('app/*/.ready'))
            verify_manifest(cache)
            stamp = (cache / '.ready').stat().st_mtime_ns
            subprocess.run([binary, '--prepare-only'], env=env, timeout=12, check=True)
            assert (cache / '.ready').stat().st_mtime_ns == stamp
        fresh = work / 'fresh'
        fresh_process = subprocess.Popen([binary, '--data-dir', fresh, '--exit-after', '20'], env=env)
        try:
            fresh_owner = (wait_for(lambda: next(iter(children(fresh_process.pid, 'BA Desktop Pets.exe')), None), limit=15)
                           if launcher else fresh_process.pid)
            wait_for(lambda: top_window(title=name, class_name='BaDesktopPetsWindow', owner=fresh_owner), limit=15)
            fresh_tray = tray_menu(fresh_owner)
            automation(fresh_tray, f"$null = Find-Control '{name}'\nClick '退出桌宠'")
            assert fresh_process.wait(timeout=10) == 0
            init_profile = json.loads((fresh / profile.name).read_text(encoding='utf-8'))
            assert [row['name'] for row in init_profile['characters'] if row['active']] == [name]
        finally:
            if fresh_process.poll() is None:
                fresh_process.terminate()
                fresh_process.wait(timeout=5)
        original_profile = seed_profile()
        pet = subprocess.Popen([binary, '--data-dir', data, '--diagnostics'], env=env)
        owner = (wait_for(lambda: next(iter(children(pet.pid, 'BA Desktop Pets.exe')), None), limit=15)
                 if launcher else pet.pid)

        def settings():
            for pid in children(owner):
                if found := top_window(title='BA Desktop Pets · 设置', owner=pid):
                    return found[0]

        def surface():
            return top_window(title='MigrationPet', class_name='BaDesktopPetsWindow', owner=owner)

        def active(expected):
            try:
                return json.loads(profile.read_text(encoding='utf-8'))['characters'][0]['active'] == expected
            except (FileNotFoundError, PermissionError):
                return False

        def mode(expected):
            try:
                return json.loads(profile.read_text(encoding='utf-8'))['characters'][0]['mode'] == expected
            except (FileNotFoundError, PermissionError):
                return False

        def bubble(text):
            return top_window(title=f'BA Desktop Pets · Rust Agent\n{text}', owner=owner)

        def quick_menu():
            for pid in children(owner):
                if found := top_window(title='BA Desktop Pets · 快捷菜单', owner=pid):
                    return found[0]

        def startup_hint():
            return top_window(title='右键打开菜单', class_name='BaDesktopPetsWindow', owner=owner)

        def extra_active(expected):
            rows = json.loads(profile.read_text(encoding='utf-8'))['characters']
            return any(row['name'] == quick_target and row['active'] == expected for row in rows)

        def send(flags, payload):
            return subprocess.run([binary, '--data-dir', data, *flags], env=env,
                                  input=json.dumps(payload, ensure_ascii=False).encode('utf-8'),
                                  capture_output=True, timeout=10, check=True)

        try:
            actor, _ = wait_for(surface, limit=25)
            wait_for(startup_hint, limit=10)
            assert user.PostMessageW(actor, 0x0204, 2, 0)
            assert user.PostMessageW(actor, 0x0205, 0, 0)
            initial_menu = wait_for(quick_menu, limit=10)
            wait_for(lambda: not startup_hint(), limit=5)
            automation(initial_menu, "Click '打开设置'")
            window = wait_for(settings, limit=15)
            wait_for(lambda: not quick_menu(), limit=5)
            time.sleep(0.04)
            for _ in range(3):
                assert user.PostMessageW(actor, 0x0201, 0, 0)
                assert user.PostMessageW(actor, 0x0202, 0, 0)
                time.sleep(0.06)
            wait_for(lambda: mode('battle'), limit=5)
            automation(window, """
                Check-ImportHidden
                Open-Page '移动'
                $null = Find-Control '视线追踪方式'
                Check-ImportHidden
                Open-Page '模型管理'
                $null = Find-Control '导入模型'
                (Model-Check 'MigrationPet' 'On').GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
            """)
            wait_for(lambda: active(False) and not surface(), limit=10)
            automation(window, """
                (Model-Check 'MigrationPet' 'Off').GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
            """)
            wait_for(lambda: active(True) and surface(), limit=10)
            if preview:
                shutil.copy2(asset, models / f'{quick_target}.glb')
            automation(window, "Click '刷新模型库'")
            wait_for(lambda: extra_active(False), limit=10)
            assert user.PostMessageW(actor := surface()[0], 0x0204, 2, 0)
            assert user.PostMessageW(actor, 0x0205, 0, 0)
            quick = wait_for(quick_menu, limit=10)
            click_model_row(quick, f'{quick_target} · 已隐藏', 1)
            time.sleep(user.GetDoubleClickTime() / 1000)
            assert extra_active(False)
            click_model_row(quick, f'{quick_target} · 已隐藏', 2)
            wait_for(lambda: extra_active(True), limit=10)
            click_model_row(quick, f'{quick_target} · 已显示', 2)
            wait_for(lambda: extra_active(False), limit=10)
            automation(quick, "Click '打开设置'")
            window = wait_for(settings, limit=10)
            automation(window, """
                Open-Page 'Agent 消息'
                $idle = Find-Control '空闲停留时间' ([Windows.Automation.ControlType]::Slider)
                $idle.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern).SetValue(2)
                Click '发送测试消息'
            """)
            wait_for(lambda: json.loads(profile.read_text(encoding='utf-8'))['options'].get('bubbleIdleSeconds') == 2)
            wait_for(lambda: bubble('这是一条 Agent 测试消息。'), limit=5)
            wait_for(lambda: not bubble('这是一条 Agent 测试消息。'), limit=3)
            automation(window, """
                $idle = Find-Control '空闲停留时间' ([Windows.Automation.ControlType]::Slider)
                $idle.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern).SetValue(60)
                Click '连接 Codex'
                Click '连接 Codex'
                Click '连接 Claude Code'
                Click '连接 Cursor'
            """)
            cursor_file = home / '.cursor/hooks.json'
            wait_for(cursor_file.is_file, limit=10)
            contents = config.read_text(encoding='utf-8')
            configured = tomllib.loads(contents)
            assert '# existing Codex comment' in contents and configured['example']
            assert len(configured['hooks']['UserPromptSubmit']) == 2
            assert configured['hooks']['UserPromptSubmit'][0]['hooks'][0]['command'] == 'existing.exe'
            assert '-EncodedCommand ' in configured['hooks']['Stop'][0]['hooks'][0]['command']

            def codex_send(name, payload):
                command = configured['hooks'][name][-1]['hooks'][-1]['command']
                cmd = str(Path(os.environ['SystemRoot']) / 'System32/cmd.exe')
                result = subprocess.run(
                    f'{cmd} /d /s /c {command}', env=env,
                    input=json.dumps(dict(payload, hook_event_name=name), ensure_ascii=False).encode('utf-8'),
                    capture_output=True, timeout=10, check=True)
                assert json.loads(result.stdout) == {}, result.stderr
            claude_config = json.loads((claude / 'settings.json').read_text(encoding='utf-8'))
            assert claude_config['hooks']['StopFailure'][0]['hooks'][0]['args'][-2:] == ['--agent-hook', 'claude-code']
            cursor_config = json.loads(cursor_file.read_text(encoding='utf-8'))
            assert '--agent-hook cursor' in cursor_config['hooks']['afterAgentResponse'][0]['command']
            send(['--notify', '--stdin'], {'source': '测试 Agent', 'phase': 'progress', 'text': '这是中间消息'})
            wait_for(lambda: bubble('测试 Agent · 这是中间消息'), limit=10)

            thread = str(uuid.uuid4())
            turn = str(uuid.uuid4())
            folder = codex_home / 'sessions' / '2026' / '11' / '26'
            folder.mkdir(parents=True)
            old_page = folder / f'rollout-legacy-{thread}.jsonl'
            old_page.write_text('{}\n', encoding='utf-8')
            older = time.time() - 100
            os.utime(old_page, (older, older))
            event = {'session_id': thread, 'turn_id': turn, 'transcript_path': str(old_page)}
            codex_send('UserPromptSubmit', event)
            wait_for(lambda: bubble('任务开始了哦...'), limit=10)
            new_page = folder / f'rollout-page-{thread}_{uuid.uuid4()}.jsonl'
            progress = {'type': 'response_item', 'payload': {'type': 'message', 'role': 'assistant', 'phase': 'commentary',
                'internal_chat_message_metadata_passthrough': {'turn_id': turn},
                'content': [{'type': 'output_text', 'text': '从分页会话接入的中间消息。'}]}}
            new_page.write_text(json.dumps(progress, ensure_ascii=False) + '\n', encoding='utf-8')
            wait_for(lambda: bubble('从分页会话接入的中间消息。'), limit=10)
            codex_send('Stop', dict(event, last_assistant_message='最终回复。'))
            wait_for(lambda: bubble('最终回复。'), limit=10)

            def configure_submit(script, summary, **expected):
                automation(window, """
                    function Toggle-Response([string]$Name) {
                        $box = Find-Control $Name ([Windows.Automation.ControlType]::CheckBox)
                        $box.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
                    }
                    function Choose-Response([string]$Name) {
                        $radio = Find-Control $Name ([Windows.Automation.ControlType]::RadioButton)
                        $radio.GetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern).Select()
                    }
                    $edit = Find-Control '提示词提交行为' ([Windows.Automation.ControlType]::Button)
                    $list = $edit.GetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern)
                    if ($list.Current.ExpandCollapseState.ToString() -ne 'Collapsed') { throw 'Expected a collapsed list' }
                    $list.Expand()
                """ + script + """
                    $list.Collapse()
                    Start-Sleep -Milliseconds 300
                    if ($list.Current.ExpandCollapseState.ToString() -ne 'Collapsed') { throw 'List is still open' }
                    $detail = $edit.Current.HelpText
                """ + f"""
                    foreach ($part in @({','.join(repr(part) for part in summary)})) {{
                        if (!$detail.Contains($part)) {{ throw "Missing $part in summary $detail" }}
                    }}
                """)
                def saved():
                    option = json.loads(profile.read_text(encoding='utf-8'))['options']['promptSubmit']
                    return option if all(option.get(key) == value for key, value in expected.items()) else None
                return wait_for(saved)

            custom = configure_submit("""
                $text = Find-Control '气泡文字' ([Windows.Automation.ControlType]::Edit)
                $text.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue('马上开始！')
            """, ['气泡「马上开始！」'], actions=['bubble'], text='马上开始！')
            send(['--agent-hook', 'cursor'], {'hook_event_name': 'beforeSubmitPrompt'})
            wait_for(lambda: bubble('Cursor · 马上开始！'))
            animation = configure_submit("""
                Toggle-Response '显示气泡'
                Toggle-Response '播放一次动画'
                Choose-Response 'EX'
            """, ['播放 EX'], actions=['animation'])
            assert animation['animation'] == 'ex' and animation['text'] == custom['text']
            event['turn_id'] = str(uuid.uuid4())
            codex_send('UserPromptSubmit', event)
            time.sleep(.65)
            assert bubble('Cursor · 马上开始！') and mode('battle')
            progress['payload']['internal_chat_message_metadata_passthrough']['turn_id'] = event['turn_id']
            progress['payload']['content'][0]['text'] = '动画后的进度。'
            with new_page.open('a', encoding='utf-8') as page:
                page.write(json.dumps(progress, ensure_ascii=False) + '\n')
            wait_for(lambda: bubble('动画后的进度。'), limit=10)
            codex_send('Stop', dict(event, last_assistant_message='动画后的回复。'))
            wait_for(lambda: bubble('动画后的回复。'), limit=10)
            change = configure_submit("""
                Toggle-Response '切换模式'
                Choose-Response '列队'
            """, ['切换到列队', '播放 EX'], actions=['animation', 'mode'])
            assert change == dict(animation, actions=['animation', 'mode'], mode='formation')
            send(['--agent-hook', 'claude-code'], {'hook_event_name': 'UserPromptSubmit'})
            wait_for(lambda: mode('formation'))
            time.sleep(.6)
            assert bubble('动画后的回复。')
            muted = configure_submit("""
                Toggle-Response '播放一次动画'
                Toggle-Response '切换模式'
            """, ['提交时不响应'], actions=[])
            assert muted == dict(change, actions=[])
            send(['--agent-hook', 'cursor'], {'hook_event_name': 'beforeSubmitPrompt'})
            time.sleep(.6)
            assert bubble('动画后的回复。')
            combined = configure_submit("""
                Toggle-Response '显示气泡'
                Toggle-Response '播放一次动画'
                Toggle-Response '切换模式'
                Choose-Response '咖啡厅'
                Choose-Response '摸头'
            """, ['气泡「马上开始！」', '切换到咖啡厅', '播放摸头'],
                actions=['bubble', 'animation', 'mode'], mode='cafe', animation='headpat')
            assert combined['text'] == custom['text']
            send(['--agent-hook', 'claude-code'], {'hook_event_name': 'UserPromptSubmit'})
            wait_for(lambda: bubble('Claude Code · 马上开始！') and mode('cafe'))
            wait_for(lambda: (data / 'logs/pet.log').exists()
                     and 'PERF scene' in (data / 'logs/pet.log').read_text(encoding='utf-8'), limit=8)
            automation(window, """
                Open-Page '模型管理'
                (Model-Check 'MigrationPet' 'On').GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
            """)
            wait_for(lambda: active(False) and not surface(), limit=10)
            automation(window, "Click '退出桌宠'")
            assert pet.wait(timeout=10) == 0
            pet = subprocess.Popen([binary, '--data-dir', data, '--settings'], env=env)
            owner = (wait_for(lambda: next(iter(children(pet.pid, 'BA Desktop Pets.exe')), None), limit=15)
                     if launcher else pet.pid)
            window = wait_for(settings, limit=25)
            automation(window, """
                Open-Page 'Agent 消息'
                $idle = Find-Control '空闲停留时间' ([Windows.Automation.ControlType]::Slider)
                if ($idle.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern).Current.Value -ne 60) {
                    throw 'Bubble idle duration was not restored after restart'
                }
                Open-Page '模型管理'
                $null = Model-Check 'MigrationPet' 'Off'
            """)
            assert not surface() and not startup_hint() and active(False)
            assert json.loads(profile.read_text(encoding='utf-8'))['options']['promptSubmit'] == combined
            empty_tray = tray_menu(owner)
            automation(empty_tray, "$null = Find-Control '没有活动模型'\nClick '退出桌宠'")
            assert pet.wait(timeout=10) == 0
        finally:
            if pet.poll() is None:
                if found := surface():
                    user.PostMessageW(found[0], 0x0010, 0, 0)
                try:
                    pet.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    pet.terminate()
                    pet.wait(timeout=5)
        assert (models / 'MigrationPet.glb').read_bytes() == legacy_model
        if not preview:
            backup, = data.glob('characters.before-rust-*.json')
            assert backup.read_bytes() == original_profile
            state = json.loads(profile.read_text(encoding='utf-8'))
            assert state['layout'] == 1 and state['selected'] == 'legacy'
            assert state['options']['bubbleBlur'] == 12 and state['options']['bubbleOpacity'] == 74
            assert state['options']['bubbleIdleSeconds'] == 60
            assert (program / 'models/MigrationPet.glb').read_bytes() == legacy_model
    print('Passed model visibility, modes, bubble idle expiry and persistence, Agent messages, diagnostics, and shutdown.')


if __name__ == '__main__':
    main(sys.argv[1])
