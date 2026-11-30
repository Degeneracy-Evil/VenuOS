#!/usr/bin/env python3
"""End the emulator if the pinning launcher is killed by its supervising runner."""
import ctypes
import os
import signal
import sys

parent = os.getppid()
libc = ctypes.CDLL(None, use_errno=True)
libc.prctl.argtypes = [ctypes.c_int, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong]
libc.prctl.restype = ctypes.c_int
if libc.prctl(1, signal.SIGKILL, 0, 0, 0):
    raise OSError(ctypes.get_errno(), 'PR_SET_PDEATHSIG')
if os.getppid() != parent:
    raise RuntimeError('pinning parent exited before parent-death guard was installed')
os.execv(sys.argv[1], sys.argv[1:])
