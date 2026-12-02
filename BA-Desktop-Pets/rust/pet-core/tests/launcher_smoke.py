"""Test a Rust launcher with the CAB payload from a single-file release."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile


def check(stub, release):
    head = struct.Struct('<8sQQQ32s')
    with tempfile.TemporaryDirectory(prefix='cab-check-', dir=stub.parent.parent) as working:
        work = Path(working)
        launcher = work / 'BA Desktop Pets.exe'
        with release.open('rb') as source, launcher.open('wb') as output:
            source.seek(-head.size, os.SEEK_END)
            marker, start, size, expanded, digest = head.unpack(source.read(head.size))
            assert marker == b'BAPET01\x00'
            with stub.open('rb') as executable:
                shutil.copyfileobj(executable, output)
            source.seek(start)
            left = size
            while left:
                chunk = source.read(min(left, 1024 * 1024))
                assert chunk
                output.write(chunk)
                left -= len(chunk)
            output.write(head.pack(marker, stub.stat().st_size, size, expanded, digest))
        home = work / 'profile'
        command = [launcher, '--prepare-only']
        subprocess.run(command, env=dict(os.environ, BA_DESKTOP_PETS_HOME=str(home)), timeout=30, check=True)
        cache = home / 'app' / digest.hex()[:32]
        assert (cache / '.ready').read_text() == digest.hex()
        manifest = json.loads((cache / 'release.json').read_text(encoding='utf-8-sig'))
        for item in manifest['files']:
            with (cache / item['path']).open('rb') as file:
                assert hashlib.file_digest(file, 'sha256').hexdigest() == item['sha256'].lower(), item['path']
        before = (cache / '.ready').stat().st_mtime_ns
        subprocess.run(command, env=dict(os.environ, BA_DESKTOP_PETS_HOME=str(home)), timeout=10, check=True)
        assert (cache / '.ready').stat().st_mtime_ns == before
        expected = next(item for item in manifest['files'] if item['path'].lower() == 'winui/microsoft.ui.xaml.dll')
        dependency = cache / expected['path']
        dependency.unlink()
        subprocess.run(command, env=dict(os.environ, BA_DESKTOP_PETS_HOME=str(home)), timeout=30, check=True)
        assert dependency.is_file()
        with dependency.open('rb') as file:
            assert hashlib.file_digest(file, 'sha256').hexdigest() == expected['sha256'].lower()

        # Exercise the actual default-home upgrade, not only an explicit test HOME.
        local = work / 'local-app-data'
        legacy_data = local / 'ba_cafe_lite_native' / 'data'
        legacy_data.mkdir(parents=True)
        library = work / 'previous-program' / 'model'
        library.mkdir(parents=True)
        model = library / manifest['defaultModel']
        shutil.copy2(cache / 'model' / manifest['defaultModel'], model)
        old_profile = {'layout': 1, 'selected': 'legacy', 'characters': [{
            'id': 'legacy', 'name': 'LegacyPet', 'path': str(model), 'active': False,
            'mode': 'battle', 'zoom': 0.92, 'activationOrder': 1,
        }], 'options': {'wandering': False}}
        original = json.dumps(old_profile).encode('utf-8')
        (legacy_data / 'characters.json').write_bytes(original)
        migrated_env = dict(os.environ, LOCALAPPDATA=str(local))
        migrated_env.pop('BA_DESKTOP_PETS_HOME', None)
        new_home = local / 'BA-Desktop-Pets'
        records = new_home / 'data' / 'characters.json'
        subprocess.run([launcher, '--codex-hook'], input=b'{}', env=migrated_env, timeout=30, check=True)
        assert not records.parent.exists()
        # Earlier builds could already have created this empty directory.
        records.parent.mkdir()
        subprocess.run([launcher, '--exit-after', '1'], env=migrated_env, timeout=40, check=True)
        upgraded = json.loads(records.read_text(encoding='utf-8'))
        row = next(row for row in upgraded['characters'] if row['id'] == 'legacy')
        assert row['mode'] == 'battle' and row['zoom'] == 0.92 and not row['active']
        assert Path(upgraded['models_directory']) == library
        assert (legacy_data / 'characters.json').read_bytes() == original
        assert list((new_home / 'app').glob('*/.ready'))
        row['zoom'] = 1.1
        records.write_text(json.dumps(upgraded), encoding='utf-8')
        subprocess.run([launcher, '--exit-after', '1'], env=migrated_env, timeout=15, check=True)
        updated = json.loads(records.read_text(encoding='utf-8'))
        assert next(row for row in updated['characters'] if row['id'] == 'legacy')['zoom'] == 1.1
        assert (legacy_data / 'characters.json').read_bytes() == original

        with launcher.open('r+b') as file:
            file.seek(stub.stat().st_size + 32)
            value = file.read(1)
            file.seek(-1, os.SEEK_CUR)
            file.write(bytes([value[0] ^ 1]))
        home = work / 'bad-profile'
        bad = subprocess.run(command, env=dict(os.environ, BA_DESKTOP_PETS_HOME=str(home)), timeout=10)
        assert bad.returncode == 1
        assert not list((home / 'app').rglob('.ready'))
    print('Launcher verified and repaired its cache, migrated legacy data after an early hook, preserved current data, and rejected a modified CAB.')


if __name__ == '__main__':
    check(*(Path(argument).resolve(strict=True) for argument in sys.argv[1:]))
