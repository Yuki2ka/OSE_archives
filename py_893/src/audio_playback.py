"""Lazy, best-effort audio playback backends for the Tk UI."""
from __future__ import annotations

import os
import shutil
import subprocess
import threading
from typing import Optional


def _lazy_import_mpv():
    _script_dir = os.path.dirname(os.path.abspath(__file__))
    _dll_path = os.path.join(_script_dir, "mpv-2.dll")
    _lib_dll_path = os.path.join(_script_dir, "libmpv-2.dll")
    if os.name == "nt":
        if not os.path.isfile(_dll_path) and os.path.isfile(_lib_dll_path):
            os.rename(_lib_dll_path, _dll_path)
        if os.path.isfile(_dll_path):
            if hasattr(os, "add_dll_directory"):
                os.add_dll_directory(_script_dir)
            else:
                os.environ["PATH"] = _script_dir + os.pathsep + os.environ.get("PATH", "")
    import mpv
    return mpv


class _JustPlaybackBackend:
    def __init__(self, path: str, volume: float) -> None:
        from just_playback import Playback
        self._p = Playback()
        self._p.load_file(path)
        self._p.set_volume(max(0.0, min(1.0, volume)))
        self._p.play()
        self._playing = True
        self._duration = float(getattr(self._p, "duration", 0.0) or 0.0)

    def play(self) -> None:
        if not self._p.playing:
            self._p.play()
        self._playing = True

    def pause(self) -> None:
        if self._p.playing:
            self._p.pause()
        self._playing = False

    def resume(self) -> None:
        if not self._p.playing:
            self._p.resume()
        self._playing = True

    def stop(self) -> None:
        self._p.stop()
        self._playing = False

    def seek(self, pos: float) -> None:
        self._p.seek(max(0.0, pos))

    @property
    def playing(self) -> bool:
        return self._p.playing

    @property
    def curr_pos(self) -> float:
        return float(getattr(self._p, "curr_pos", 0.0) or 0.0)

    @property
    def duration(self) -> float:
        return self._duration

    def set_volume(self, volume: float) -> None:
        self._p.set_volume(max(0.0, min(1.0, volume)))

    def cleanup(self) -> None:
        try:
            self._p.stop()
        except Exception:
            pass


class _MpvBackend:
    def __init__(self, path: str, volume: float) -> None:
        self.path = path
        self._lock = threading.Lock()
        self._ended = False
        self._paused = False
        self._playing = False
        self._duration = 0.0
        self._pos = 0.0
        self._mpv = None
        self._start_mpv(volume)

    def _start_mpv(self, volume: float) -> None:
        mpv = _lazy_import_mpv()
        self._mpv = mpv.MPV(
            input_default_bindings=True,
            input_vo_keyboard=True,
            osc=False,
            keep_open=True,
            idle=False
        )
        self._mpv.volume = max(0, min(int(volume * 100), 100))
        self._mpv.observe_property("time-pos", self._on_time_pos)
        self._mpv.observe_property("duration", self._on_duration)
        self._mpv.observe_property("eof-reached", self._on_eof)
        self._mpv.play(self.path)

    def _on_time_pos(self, name: str, value: object) -> None:
        if value is not None:
            with self._lock:
                self._pos = float(value)

    def _on_duration(self, name: str, value: object) -> None:
        if value is not None:
            with self._lock:
                self._duration = float(value)

    def _on_eof(self, name: str, value: object) -> None:
        if value:
            with self._lock:
                self._playing = False
                self._ended = True
                self._paused = True
                self._pos = self._duration

    def _ensure_alive(self) -> None:
        if self._mpv is not None:
            try:
                if self._mpv.core_shutdown:
                    self._mpv.terminate()
                    self._mpv = None
            except Exception:
                self._mpv = None
        if self._mpv is None:
            self._start_mpv(0.5)

    def play(self) -> None:
        with self._lock:
            was_ended = self._ended
            self._playing = True
            self._paused = False
        if was_ended:
            self._ended = False
        try:
            self._mpv.pause = False
        except Exception:
            pass

    def pause(self) -> None:
        with self._lock:
            self._playing = False
            self._paused = True
        try:
            self._mpv.pause = True
        except Exception:
            pass

    def resume(self) -> None:
        with self._lock:
            self._playing = True
            self._paused = False
        try:
            self._mpv.pause = False
        except Exception:
            pass

    def stop(self) -> None:
        with self._lock:
            self._playing = False
            self._paused = False
            self._ended = False
            self._pos = 0.0
        try:
            self._mpv.stop()
        except Exception:
            pass
        try:
            self._mpv.play(self.path)
        except Exception:
            pass

    def seek(self, pos: float) -> None:
        with self._lock:
            target = max(0.0, min(pos, self._duration))
            self._pos = target
            was_ended = self._ended
            if self._ended:
                self._ended = False
                self._playing = True
                self._paused = False
        if was_ended:
            try:
                self._mpv.seek(target, reference="absolute")
                self._mpv.pause = False
            except Exception:
                pass
        else:
            try:
                self._mpv.seek(target, reference="absolute")
            except Exception:
                pass

    @property
    def playing(self) -> bool:
        with self._lock:
            return self._playing

    @property
    def curr_pos(self) -> float:
        with self._lock:
            return self._pos

    @property
    def duration(self) -> float:
        with self._lock:
            return self._duration

    def set_volume(self, volume: float) -> None:
        with self._lock:
            try:
                self._mpv.volume = max(0, min(int(volume * 100), 100))
            except Exception:
                pass

    def cleanup(self) -> None:
        with self._lock:
            self._playing = False
            self._paused = False
        try:
            self._mpv.quit()
        except Exception:
            pass


class AudioPlayback:
    def __init__(self) -> None:
        self.backend: Optional[_JustPlaybackBackend | _MpvBackend] = None
        self.backend_name = ""
        self.duration = 0.0
        self.path = ""
        self._volume = 0.5
        self._mpv_proc: Optional[subprocess.Popen] = None

    def load(self, path: str, volume: float = 0.5) -> None:
        self.close()
        self.path = path
        self._volume = max(0.0, min(1.0, volume))

        try:
            self.backend = _JustPlaybackBackend(path, self._volume)
            self.backend_name = "just_playback"
            self.duration = self.backend.duration
            return
        except Exception:
            pass

        try:
            self.backend = _MpvBackend(path, self._volume)
            self.backend_name = "mpv"
            self.duration = self.backend.duration
            return
        except Exception:
            pass

        executable = shutil.which("mpv")
        if not executable:
            raise RuntimeError(
                "No playback backend available. "
                "Install just-playback or python-mpv + mpv."
            )

        self._mpv_proc = subprocess.Popen(
            [executable, "--no-video", "--keep-open=yes", "--really-quiet", "--input-file=-", path],
            stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, text=True
        )
        self.backend_name = "mpv"
        self.duration = 0.0

    def play_pause(self) -> None:
        if self.backend is not None:
            if self.backend.playing:
                self.backend.pause()
            else:
                self.backend.resume()
            return
        self._mpv_cmd("cycle pause")

    def seek(self, seconds: float) -> None:
        if self.backend is not None:
            self.backend.seek(max(0.0, self.backend.curr_pos + seconds))
            return
        self._mpv_cmd(f"seek {seconds} relative")

    def position(self) -> float:
        if self.backend is not None:
            return self.backend.curr_pos
        return 0.0

    def set_position(self, seconds: float) -> None:
        if self.backend is not None:
            self.backend.seek(max(0.0, seconds))
        else:
            self._mpv_cmd(f"seek {max(0.0, seconds)} absolute")

    def set_volume(self, volume: float) -> None:
        self._volume = max(0.0, min(1.0, volume))
        if self.backend is not None:
            self.backend.set_volume(self._volume)
        else:
            self._mpv_cmd(f"set volume {int(self._volume * 100)}")

    def _mpv_cmd(self, command: str) -> None:
        if (
            self._mpv_proc is not None
            and self._mpv_proc.poll() is None
            and self._mpv_proc.stdin
        ):
            try:
                self._mpv_proc.stdin.write(command + "\n")
                self._mpv_proc.stdin.flush()
            except OSError:
                pass

    def close(self) -> None:
        if self.backend is not None:
            try:
                self.backend.cleanup()
            except Exception:
                pass
            self.backend = None
        if self._mpv_proc is not None:
            try:
                self._mpv_cmd("quit")
            except Exception:
                pass
            self._mpv_proc = None
