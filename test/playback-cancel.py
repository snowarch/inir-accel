#!/usr/bin/env python3
"""Exercise cancellation of a real native playback conversion and cache wait."""
import fcntl
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import time

accel = Path(sys.argv[1]).resolve()
ffmpeg = shutil.which("ffmpeg")
if not ffmpeg:
    raise SystemExit("ffmpeg is required")
env = dict(os.environ)
env.pop("INIR_VIDEO_CANCEL_STDIN", None)

with tempfile.TemporaryDirectory(prefix="inir-playback-cancel-") as directory:
    root = Path(directory)
    source, output = root / "source.mp4", root / "copy.mp4"
    record = root / "copy.mp4.inir-cache"
    subprocess.run([ffmpeg, "-nostdin", "-v", "error", "-f", "lavfi", "-i",
                    "testsrc2=size=640x360:rate=30", "-t", "8", "-threads", "2",
                    "-c:v", "libx264", "-preset", "ultrafast", str(source)],
                   check=True, timeout=30)
    args = [str(source), str(output), "180", "15"]
    command = [str(accel), "video-playback-native"]
    subprocess.run(command + args, check=True, env=env, timeout=60)
    previous = output.read_bytes(), record.read_bytes()
    marker = root / "decoder.pid"
    # Keep the real software encoder active long enough to cancel it reliably.
    # Reject hardware attempts in this test only; production backend selection is unchanged.
    wrapper = root / "ffmpeg"
    wrapper.write_text('#!/bin/sh\ncase " $* " in *" -vaapi_device "*|*" -hwaccel vaapi "*) exit 1;; esac\n'
                       + f'echo $$ > {shlex.quote(str(marker))}\nexec {shlex.quote(ffmpeg)} -re "$@"\n')
    wrapper.chmod(0o755)
    cancel_env = dict(env, INIR_VIDEO_CANCEL_STDIN="1", PATH=f"{root}:{env['PATH']}")

    def cancel(extra, ready):
        with subprocess.Popen(command + extra + args, stdin=subprocess.PIPE, env=cancel_env) as worker:
            try:
                deadline = time.monotonic() + 10
                while not ready():
                    assert worker.poll() is None, "worker exited before cancellation"
                    assert time.monotonic() < deadline, "worker did not start"
                    time.sleep(0.01)
                started = time.monotonic()
                worker.stdin.write(b"cancel\n")
                worker.stdin.flush()
                assert worker.wait(timeout=3) == 6, "wrong cancellation status"
                print(f"CANCEL {extra[0]}: {(time.monotonic()-started)*1000:.1f} ms")
            finally:
                if worker.poll() is None:
                    worker.kill()
                    worker.wait()
        assert (output.read_bytes(), record.read_bytes()) == previous
        assert not list(root.glob(".playback-*")), "staging directory leaked"

    def decoder_running():
        if not marker.exists():
            return False
        pid = marker.read_text().strip()
        try:
            return (bool(pid) and Path(f"/proc/{pid}/comm").read_text().strip() == "ffmpeg"
                    and any(p.stat().st_size > 0 for p in root.glob(".playback-*/video.mp4")))
        except FileNotFoundError:
            return False

    cancel(["--again"], decoder_running)
    assert not Path(f"/proc/{marker.read_text().strip()}").exists(), "decoder leaked"
    with (root / "copy.mp4.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        started = time.monotonic()
        cancel(["--check"], lambda: time.monotonic() - started >= 0.1)
    subprocess.run(command + ["--check"] + args, check=True, env=env, timeout=5)
    print("PLAYBACK_CANCEL_PASS: decoder reaped, cache preserved, lock released")
