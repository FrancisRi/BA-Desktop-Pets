"""Measure a portable build with an isolated profile on an interactive Windows desktop."""

import argparse
from contextlib import ExitStack
import ctypes as c
from ctypes import wintypes as w
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import tempfile
import time

from windows_driver import children, kernel, top_window, user, wait_for


MIB = 1024 ** 2
kernel.OpenProcess.restype = w.HANDLE
pdh = c.WinDLL("pdh")


class ProcessMemory(c.Structure):
    _fields_ = [("size", w.DWORD), ("faults", w.DWORD)] + [
        (name, c.c_size_t) for name in (
            "peak_rss", "rss", "peak_paged", "paged", "peak_nonpaged", "nonpaged",
            "page_file", "peak_page_file", "private")]


class CounterItem(c.Structure):
    _fields_ = [("name", w.LPWSTR), ("status", w.DWORD), ("value", c.c_double)]


def process_sample(handle):
    times = [c.c_ulonglong() for _ in range(4)]
    memory = ProcessMemory()
    if not kernel.GetProcessTimes(handle, *[c.byref(t) for t in times]):
        raise c.WinError(c.get_last_error())
    if not kernel.K32GetProcessMemoryInfo(handle, c.byref(memory), c.sizeof(memory)):
        raise c.WinError(c.get_last_error())
    return (times[2].value + times[3].value) / 1e7, memory.rss / MIB, memory.private / MIB


def gpu_sample(counter, prefixes, engines):
    if not counter:
        return None
    # PDH_FMT_DOUBLE | PDH_FMT_NOCAP100. Query size first for wildcard counters.
    size, count = w.DWORD(), w.DWORD()
    pdh.PdhGetFormattedCounterArrayW(counter, 0x8200, c.byref(size), c.byref(count), None)
    if not size.value:
        return None
    data = c.create_string_buffer(size.value)
    if pdh.PdhGetFormattedCounterArrayW(counter, 0x8200, c.byref(size), c.byref(count), data):
        return None
    totals = {}
    for item in (CounterItem * count.value).from_buffer(data):
        if item.status > 1 or not item.name.startswith(prefixes):
            continue
        key = item.name.partition("_luid_")[2] if engines else "bytes"
        totals[key] = totals.get(key, 0) + item.value
    if not totals:
        return None
    return max(totals.values()) if engines else totals["bytes"] / MIB


def measure(pids, seconds):
    with ExitStack() as stack:
        handles = []
        for pid in pids:
            handle = w.HANDLE(kernel.OpenProcess(0x1410, False, pid))
            if not handle:
                raise c.WinError(c.get_last_error())
            stack.callback(kernel.CloseHandle, handle)
            handles.append(handle)
        prefixes = tuple(f"pid_{pid}_" for pid in pids)
        query = w.HANDLE()
        if pdh.PdhOpenQueryW(None, 0, c.byref(query)):
            raise RuntimeError("Cannot open Windows performance counters")
        stack.callback(pdh.PdhCloseQuery, query)

        def counter(path):
            result = w.HANDLE()
            if pdh.PdhAddEnglishCounterW(query, path, 0, c.byref(result)) == 0:
                return result
            return None

        gpu = counter(r"\GPU Engine(*)\Utilization Percentage")
        memory = counter(r"\GPU Process Memory(*)\Dedicated Usage")
        pdh.PdhCollectQueryData(query)
        initial = sum(process_sample(h)[0] for h in handles)
        start = time.perf_counter()
        samples = []
        for second in range(1, seconds + 1):
            time.sleep(max(0, start + second - time.perf_counter()))
            cpu, rss, private = map(sum, zip(*(process_sample(h) for h in handles)))
            elapsed = time.perf_counter() - start
            pdh.PdhCollectQueryData(query)
            samples.append((rss, private, gpu_sample(gpu, prefixes, True), gpu_sample(memory, prefixes, False)))
        values = {"cpu_pct": 100 * (cpu - initial) / elapsed / os.cpu_count()}
        for key, column in zip(("rss_mib", "private_mib", "gpu_pct", "vram_mib"), zip(*samples)):
            valid = [v for v in column if v is not None]
            values[key] = statistics.mean(valid) if valid else None
        return values


def run(binary, models, count, seconds, backend="layered"):
    with tempfile.TemporaryDirectory(prefix="pet-perf-") as folder:
        data = Path(folder) / "data"
        library = Path(folder) / "model"
        data.mkdir()
        library.mkdir()
        rows = []
        for i, path in enumerate(models):
            shutil.copy2(path, library / path.name)
            rows.append(dict(id=str(i + 1), name=path.stem, path=str(Path("model") / path.name),
                             active=i < count, mode="cafe", zoom=1.04,
                             position=[420 + 400 * i, 1320], activationOrder=i + 1))
        options = dict(renderQuality=2, outlineMode=2, outlineWidth=90, wandering=False,
                       cafeTracking=False, look=False, follow=False, menuHintDismissed=True)
        profile = dict(layout=1, characters=rows, selected="1", options=options)
        (data / "characters.json").write_text(json.dumps(profile), encoding="utf-8")
        env = dict(os.environ, BA_DESKTOP_PETS_PROGRAM_DIR=folder, CODEX_HOME=folder,
                   BA_DESKTOP_PETS_BACKEND=backend)
        pet = subprocess.Popen([binary, "--diagnostics", "--data-dir", data], env=env,
                               creationflags=subprocess.CREATE_NO_WINDOW)
        try:
            child = wait_for(lambda: children(pet.pid))[0]
            log = data / "logs" / "pet.log"
            wait_for(lambda: log.exists() and "PERF scene" in log.read_text(encoding="utf-8"))
            stats = measure([pet.pid, child], seconds)
            lines = log.read_text(encoding="utf-8").splitlines()
            periods = [line for line in lines if line.startswith("PERF scene")][1:]
            if not periods or any(f"actors={count} " not in line for line in periods):
                raise RuntimeError(f"Unexpected scene or insufficient samples: {lines}")
            for field in ("fps", "p95", "max"):
                values = [float(re.search(rf" {field}=([-0-9.]+)", line)[1]) for line in periods]
                stats[field] = max(values) if field == "max" else statistics.mean(values)
            renderers = [line for line in lines if line.startswith("RENDER")]
            expected = "OpenGL+DirectComposition" if backend == "dcomp" else "OpenGL"
            if len(renderers) < count or any(
                    not line.startswith(f"RENDER backend={expected} msaa=") for line in renderers):
                raise RuntimeError(f"Expected {backend}, got fallback or mixed results: {renderers}")
            return dict(binary=str(binary), actors=count, seconds=seconds, backend=backend,
                        renderer=renderers, **stats)
        finally:
            if pet.poll() is None:
                window = top_window(owner=pet.pid, class_name="BaDesktopPetsWindow", visible=False)
                if window:
                    user.PostMessageW(window[0], 0x0010, 0, 0)
                try:
                    pet.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    pet.terminate()
                    pet.wait(timeout=5)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("models", nargs="+", type=Path)
    parser.add_argument("--backend", choices=["layered", "dcomp"], default="layered")
    parser.add_argument("--actors", type=int)
    parser.add_argument("--seconds", type=int, default=10)
    args = parser.parse_args()
    actors = len(args.models) if args.actors is None else args.actors
    if not 0 <= actors <= min(len(args.models), 5) or args.seconds < 4:
        parser.error("Specify 0–5 actors within the model list and at least 4 seconds")
    if len({m.name.casefold() for m in args.models}) != len(args.models):
        parser.error("Each model needs a distinct filename")
    print(json.dumps(run(args.binary.resolve(strict=True), args.models, actors, args.seconds, args.backend)))
