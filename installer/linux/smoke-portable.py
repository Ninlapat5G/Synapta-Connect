"""Verify the Linux Portable entry point in a private terminal fixture."""

import errno
import os
from pathlib import Path
import pty
import re
import select
import socket
import subprocess
import sys
import tempfile
import time


binary = Path(sys.argv[1]).resolve(strict=True)
with tempfile.TemporaryDirectory(prefix="synapta-portable-test-") as directory:
    read_end, write_end = pty.openpty()
    try:
        process = subprocess.Popen(
            [binary],
            stdin=subprocess.DEVNULL,
            stdout=write_end,
            stderr=write_end,
            env={**os.environ, "TMPDIR": directory},
        )
        os.close(write_end)
        write_end = None
        received = b""
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if not select.select([read_end], [], [], 0.25)[0]:
                continue
            try:
                received += os.read(read_end, 8192)
            except OSError as error:
                if error.errno == errno.EIO:
                    break
                raise
            if re.search(rb"Pairing code: [0-9]{8}", received):
                break
        assert re.search(rb"Pairing code: [0-9]{8}", received), "Portable did not display a pairing code"
        endpoint = re.search(rb"\r?\n(\d+\.\d+\.\d+\.\d+):(\d+)\r?\n", received)
        assert endpoint, "Portable did not announce its QR endpoint"
        host, port = endpoint[1].decode(), int(endpoint[2])
        assert port != 52401, "Portable used the installed Agent port"
        with socket.create_connection((host, port), timeout=3):
            pass
        process.terminate()
        assert process.wait(timeout=10) == 0, "Portable did not shut down normally"
        try:
            with socket.create_connection((host, port), timeout=3):
                raise AssertionError("Portable left its TCP listener open")
        except ConnectionRefusedError:
            pass
        assert not list(Path(directory).iterdir()), "Portable left session data behind"
    finally:
        os.close(read_end)
        if write_end is not None:
            os.close(write_end)
        if "process" in locals() and process.poll() is None:
            process.kill()
            process.wait(timeout=10)
print("Linux Portable opens a private pairing terminal and removes its temporary state on shutdown.")
