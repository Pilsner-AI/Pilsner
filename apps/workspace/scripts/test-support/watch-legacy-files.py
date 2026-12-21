"""Detect opens and changes to synthetic legacy files, including on noatime."""
import ctypes
import os
from pathlib import Path
import sys


libc = ctypes.CDLL(None, use_errno=True)
fd = libc.inotify_init1(os.O_NONBLOCK | os.O_CLOEXEC)
if fd < 0:
    raise OSError(ctypes.get_errno(), "cannot start inotify")

# IN_ACCESS, IN_MODIFY, IN_ATTRIB, IN_OPEN, IN_DELETE_SELF and IN_MOVE_SELF.
for name in sys.argv[1:]:
    if libc.inotify_add_watch(fd, os.fsencode(name), 0xC27) < 0:
        raise OSError(ctypes.get_errno(), "cannot watch fixture")
    # Positive control: verify each watch before handing control to the daemon.
    Path(name).read_bytes()
    if not os.read(fd, 65536):
        raise RuntimeError("read went undetected")

print("ready", flush=True)
sys.stdin.buffer.read()
try:
    events = os.read(fd, 65536)
except BlockingIOError:
    events = b""
if events:
    sys.exit("A synthetic legacy file was opened or changed during the Pilsner test")
