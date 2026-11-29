"""Capture successive redraws from a real tmux client. The Rust test checks the pixels."""
import base64
import fcntl
import os
import pty
import select
import shlex
import struct
import subprocess
import sys
import termios
import time
from pathlib import Path

binary, image, directory = sys.argv[1:]
pdf = Path(image).suffix == ".pdf"
root = Path(directory)
tmux = ["tmux", "-L", f"trident-image-{os.getpid()}"]
os.environ.pop("TMUX", None)
os.environ.update(TERM="xterm-256color", LC_ALL="en_US.UTF-8", SHELL="/bin/sh")
args = [binary, "show", *(["--width", "158"] if not pdf and "tall" in image else []), image]
script = (
    "printf 'BEFORE-IMAGE\\n'; while ! test -e start; do sleep .05; done; "
    + shlex.join(args)
    + "; echo $? > done; printf 'AFTER-IMAGE'; while ! test -e scroll; do sleep .05; done; "
    + "echo; i=1; while test $i -le 50; do echo FILL-$i; i=$((i+1)); done; "
    + "printf SCROLLED; exec sleep 120"
)
os.chdir(root)
Path("tmux.conf").write_text(
    "set -as terminal-features ',xterm-256color:clipboard'\n"
    "set -g status-format[0] '#{TRIDENT_FRAME}'\n"
)
pid, fd = pty.fork()
if pid == 0:
    pixels = (1896, 1107) if pdf else (1264, 820)
    fcntl.ioctl(1, termios.TIOCSWINSZ, struct.pack("HHHH", 41, 158, *pixels))
    os.execvp("tmux", tmux + ["-f", "tmux.conf", "new-session", "-s", "image", script])

data = bytearray()


def ctl(*args):
    return subprocess.check_output(tmux + list(args), text=True, timeout=5).strip()


def read_until(marker):
    end = time.monotonic() + 30
    start = 0
    while data.find(marker, start) < 0:
        remaining = end - time.monotonic()
        if remaining <= 0 or not select.select([fd], [], [], remaining)[0]:
            raise TimeoutError(f"waiting for {marker!r}; PTY tail: {data[-300:]!r}")
        start = max(0, len(data) - len(marker) + 1)
        da_start = max(0, len(data) - 2)
        block = os.read(fd, 65536)
        if not block:
            raise EOFError("tmux client exited")
        data.extend(block)
        if data.find(b"\x1b[c", da_start) >= 0:
            os.write(fd, b"\x1b[?1;2c")


def fence(name):
    # tmux can discard ordinary client output under backpressure, then repaint
    # asynchronously. Old tmux can still refresh its status line while blocked.
    # Send a probe through ordinary output (OSC 52 to our private PTY), then a
    # status-only refresh ordered after pending redraws. Require both; never
    # force a pane repaint or retry a pixel assertion.
    end = time.monotonic() + 30
    attempt = 0
    while time.monotonic() < end:
        marker = f"FRAME-{name}-{attempt}!"
        ctl("set-buffer", "-w", marker, ";", "set-environment", "TRIDENT_FRAME",
            marker, ";", "refresh-client", "-S")
        read_until(marker.encode())
        if b"\x1b]52;;" + base64.b64encode(marker.encode()) + b"\a" in data:
            return
        attempt += 1
        time.sleep(.05)  # Don't keep a blocked client busy with more probes.
    raise TimeoutError(f"tmux did not resume output for {name}")


def frame(name):
    fence(name)
    hist, offset = ctl("display", "-p", "#{history_size}:#{scroll_position}").split(":")
    top = int(hist) - int(offset or 0)
    print(name, top, flush=True)
    Path(name).write_bytes(data)
    data.clear()
    return top


try:
    read_until(b"BEFORE-IMAGE")
    assert ctl("display", "-p", "#{pane_width}x#{pane_height}") == "158x40"
    # Reserve the last available IDs; wrapping to the start could corrupt an
    # earlier image still reachable in history.
    if not pdf:
        tiles = 2 if "tall" in Path(image).name else 1
        ctl("set", "-s", "@trident-image-sequence", str(240 * 255 - tiles))
    fence("ready")
    Path("start").touch()
    read_until(b"AFTER-IMAGE")
    status = Path("done").read_text().strip()
    assert status == "0", f"show exited with {status}; PTY tail: {data[-500:]!r}"
    if not pdf:
        assert int(ctl("show", "-sv", "@trident-image-sequence")) == 240 * 255
    frame("live")
    Path("scroll").touch()
    read_until(b"SCROLLED")
    frame("out")
    ctl("copy-mode")
    for page in range(32):
        if frame(f"copy{page}") == 0:
            break
        ctl("send-keys", "-X", "page-up")
    else:
        raise AssertionError("did not reach the start of history")
    # The copy cursor can obscure the last cell of a full-width image with '$'.
    # Move it to the text sentinel without leaving this page; no pixel is exempted.
    ctl("send-keys", "-X", "history-top")
    ctl("send-keys", "-X", "start-of-line")
    frame("copy-top")
    ctl("send-keys", "-X", "cancel")
    frame("exit")
finally:
    subprocess.run(tmux + ["kill-server"], capture_output=True, timeout=5)
    os.close(fd)
    os.waitpid(pid, 0)
