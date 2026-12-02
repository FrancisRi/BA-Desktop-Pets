"""Win32 and UI Automation helpers for the desktop regression tests."""

import ctypes
from ctypes import wintypes
import os
import subprocess
import time


user = ctypes.WinDLL("user32", use_last_error=True)
enum_callback = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
user.EnumWindows.argtypes = [enum_callback, wintypes.LPARAM]
user.IsWindowVisible.argtypes = [wintypes.HWND]
user.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
user.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
user.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user.GetDpiForWindow.argtypes = [wintypes.HWND]
user.SetProcessDpiAwarenessContext.argtypes = [ctypes.c_void_p]
user.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))


def wait_for(condition, limit=12):
    deadline = time.monotonic() + limit
    while time.monotonic() < deadline:
        result = condition()
        if result:
            return result
        time.sleep(.05)
    raise AssertionError("Timed out waiting for a desktop test condition")


user.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
user.SetWindowPos.argtypes = [wintypes.HWND, wintypes.HWND, ctypes.c_int, ctypes.c_int,
                             ctypes.c_int, ctypes.c_int, wintypes.UINT]
user.WindowFromPoint.argtypes = [wintypes.POINT]
user.WindowFromPoint.restype = wintypes.HWND
user.GetAncestor.argtypes = [wintypes.HWND, wintypes.UINT]
user.GetAncestor.restype = wintypes.HWND
kernel = ctypes.WinDLL("kernel32", use_last_error=True)
kernel.CreateToolhelp32Snapshot.argtypes = [wintypes.DWORD, wintypes.DWORD]
kernel.CreateToolhelp32Snapshot.restype = wintypes.HANDLE
kernel.CloseHandle.argtypes = [wintypes.HANDLE]


class ProcessEntry(ctypes.Structure):
    _fields_ = [
        ("size", wintypes.DWORD), ("usage", wintypes.DWORD), ("pid", wintypes.DWORD),
        ("heap", ctypes.c_size_t), ("module", wintypes.DWORD), ("threads", wintypes.DWORD),
        ("parent", wintypes.DWORD), ("priority", wintypes.LONG), ("flags", wintypes.DWORD),
        ("exe", wintypes.WCHAR * 260),
    ]


kernel.Process32FirstW.argtypes = kernel.Process32NextW.argtypes = [wintypes.HANDLE, ctypes.POINTER(ProcessEntry)]


def children(owner, executable="BaDesktopPets.Settings.exe"):
    snapshot = kernel.CreateToolhelp32Snapshot(2, 0)
    if snapshot == ctypes.c_void_p(-1).value:
        return []
    try:
        entry = ProcessEntry()
        entry.size = ctypes.sizeof(entry)
        found = kernel.Process32FirstW(snapshot, ctypes.byref(entry))
        pids = []
        while found:
            if entry.parent == owner and entry.exe == executable:
                pids.append(entry.pid)
            found = kernel.Process32NextW(snapshot, ctypes.byref(entry))
        return pids
    finally:
        kernel.CloseHandle(snapshot)


AUTOMATION = r"""
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$hwnd = [IntPtr][long]$env:BA_DESKTOP_PETS_TEST_HWND
for ($attempt = 0; $attempt -lt 25; $attempt++) {
    try { $root = [Windows.Automation.AutomationElement]::FromHandle($hwnd); break }
    catch [Windows.Automation.ElementNotAvailableException] { Start-Sleep -Milliseconds 100 }
}
if ($null -eq $root) { throw "Window has no UI Automation provider: $hwnd" }
$tree = [Windows.Automation.TreeScope]::Descendants
function Find-Control([string]$Name, $ControlType = $null) {
    $property = [Windows.Automation.AutomationElement]::NameProperty
    $condition = [Windows.Automation.PropertyCondition]::new($property, $Name)
    if ($null -ne $ControlType) {
        $kind = [Windows.Automation.PropertyCondition]::new(
            [Windows.Automation.AutomationElement]::ControlTypeProperty, $ControlType)
        $condition = [Windows.Automation.AndCondition]::new($condition, $kind)
    }
    for ($attempt = 0; $attempt -lt 32; $attempt++) {
        $element = $root.FindFirst($tree, $condition)
        if ($null -ne $element) { return $element }
        Start-Sleep -Milliseconds 80
    }
    throw "Control missing: $Name"
}
function Open-Page([string]$Name) {
    $item = Find-Control $Name ([Windows.Automation.ControlType]::ListItem)
    $item.GetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern).Select()
}
function Click([string]$Name) {
    $item = Find-Control $Name
    $item.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
}
function Check-ImportHidden {
    $name = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, '导入模型')
    $button = $root.FindFirst($tree, $name)
    if ($null -ne $button -and !$button.Current.IsOffscreen) { throw 'Import is visible outside the Models page' }
}
function Model-Check([string]$Name, [string]$State) {
    $item = Find-Control $Name ([Windows.Automation.ControlType]::CheckBox)
    $toggle = $item.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
    if ($toggle.Current.ToggleState.ToString() -ne $State) { throw "Unexpected checkbox state for $Name" }
    return $item
}
"""


def automation(hwnd, script):
    command = ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", AUTOMATION + "\n" + script]
    result = subprocess.run(command, env=dict(os.environ, BA_DESKTOP_PETS_TEST_HWND=str(hwnd)),
                            capture_output=True, timeout=15)
    assert result.returncode == 0, (result.stdout.decode(errors="replace"), result.stderr.decode(errors="replace"))
    return result.stdout.decode().strip()


def click_model_row(hwnd, label, clicks):
    point = automation(hwnd, f"""
        $row = Find-Control '{label}' ([Windows.Automation.ControlType]::ListItem)
        $rect = $row.Current.BoundingRectangle
        if ($row.Current.IsOffscreen -or $rect.IsEmpty) {{ throw 'Model row is outside the quick menu' }}
        '{{0}},{{1}}' -f [int]($rect.Left + 30), [int]($rect.Top + $rect.Height / 2)
    """)
    x, y = map(int, point.split(","))
    assert user.GetAncestor(user.WindowFromPoint(wintypes.POINT(x, y)), 2) == hwnd
    cursor = wintypes.POINT()
    assert user.GetCursorPos(ctypes.byref(cursor))
    try:
        assert user.SetCursorPos(x, y)
        for index in range(clicks):
            if index:
                time.sleep(.04)
            user.mouse_event(0x0002, 0, 0, 0, 0)
            user.mouse_event(0x0004, 0, 0, 0, 0)
    finally:
        user.SetCursorPos(cursor.x, cursor.y)


def top_window(title=None, owner=None, class_name=None, visible=True):
    selected = None

    @enum_callback
    def visit(hwnd, _):
        nonlocal selected
        if visible and not user.IsWindowVisible(hwnd):
            return True
        pid = wintypes.DWORD()
        user.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        if owner is not None and owner != pid.value:
            return True
        value = ctypes.create_unicode_buffer(128)
        if class_name is not None:
            user.GetClassNameW(hwnd, value, len(value))
            if value.value != class_name:
                return True
        if title is not None:
            user.GetWindowTextW(hwnd, value, len(value))
            if value.value != title:
                return True
        selected = hwnd, pid.value
        return False

    user.EnumWindows(visit, 0)
    return selected
