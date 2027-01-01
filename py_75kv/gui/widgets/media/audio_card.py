import tkinter as tk
from pathlib import Path
from typing import Any, Dict, List, Optional

from src.audio_playback import AudioPlayback


class AudioCards:
    def __init__(self, app):
        self.app = app

    def _audio_by_id(self, audio_id: str) -> Optional[Dict[str, Any]]:
        return next((item for item in self.app.tree.get("audios", []) if item.get("id") == audio_id), None)

    def _audio_local_path(self, source: str) -> Path:
        value = source[7:] if source.lower().startswith("file://") else source
        path = Path(value)
        return path if path.is_absolute() else self.app.working_root / path

    @staticmethod
    def _audio_time(seconds: float) -> str:
        seconds = max(0, int(seconds))
        return f"{seconds // 60}:{seconds % 60:02d}"

    def _render_inline_audio_card(self, index: int, audio: Dict[str, Any]) -> None:
        audio_id = str(audio.get("id", ""))
        source = str(audio.get("source", ""))
        row = tk.Frame(self.app.blocks_inner, bg="#f4edff", highlightbackground="#9172b8", highlightthickness=1)
        row.pack(fill="x", pady=2, padx=2)
        heading = tk.Frame(row, bg="#f4edff", height=28)
        heading.pack(fill="x")
        heading.pack_propagate(False)
        tk.Label(heading, text=f"AUDIO {index + 1:02d}", font=("ui-monospace", 8, "bold"), fg="#5d3f85", bg="#f4edff").pack(side="left", padx=6)
        source_lbl = tk.Label(heading, text=source, font=("ui-monospace", 7), bg="#f4edff", anchor="w", fg="#7a5c96")
        source_lbl.pack(side="left", fill="x", expand=True, padx=6)
        autoplay = tk.BooleanVar(value=False)
        tk.Checkbutton(heading, text="autoplay next", variable=autoplay, bg="#f4edff", font=("ui-monospace", 7)).pack(side="right", padx=5)

        progress_frame = tk.Frame(row, bg="#f4edff")
        progress_frame.pack(fill="x", padx=6, pady=(4, 0))
        progress_frame.columnconfigure(1, weight=1)
        position = tk.DoubleVar(value=0)
        current_time_lbl = tk.Label(progress_frame, text="0:00", bg="#f4edff", font=("ui-monospace", 8))
        current_time_lbl.grid(row=0, column=0, sticky="w", padx=(0, 4))
        slider = tk.Scale(progress_frame, from_=0, to=1, orient="horizontal", showvalue=False, bg="#f4edff", highlightthickness=0, sliderrelief="flat", variable=position)
        slider.grid(row=0, column=1, sticky="ew")
        remain_time_lbl = tk.Label(progress_frame, text="-0:00", bg="#f4edff", font=("ui-monospace", 8))
        remain_time_lbl.grid(row=0, column=2, sticky="e", padx=(4, 0))

        controls = tk.Frame(row, bg="#f4edff")
        controls.pack(fill="x", padx=6, pady=2)
        skip_opts = [(-15, "-15s"), (-5, "-5s"), (None, "▶"), (5, "+5s"), (15, "+15s")]
        for delta, label in skip_opts:
            if delta is None:
                play_btn = tk.Button(controls, text=label, width=4, font=("ui-monospace", 7, "bold"), bg="#ece9de", relief="flat", command=lambda i=audio_id: self._audio_play_pause(i))
                play_btn.pack(side="left", padx=1)
            else:
                tk.Button(controls, text=label, width=4, font=("ui-monospace", 7), bg="#ece9de", relief="flat", command=lambda i=audio_id, s=delta: self._audio_seek(i, s)).pack(side="left", padx=1)

        footer = tk.Frame(row, bg="#f4edff")
        footer.pack(fill="x", padx=6, pady=(0, 4))
        footer.grid_columnconfigure(2, weight=1)
        total_time_lbl = tk.Label(footer, text="total 0:00", bg="#f4edff", font=("ui-monospace", 7))
        total_time_lbl.grid(row=0, column=0, sticky="w")
        size_lbl = tk.Label(footer, text="", bg="#f4edff", font=("ui-monospace", 7), fg="#7a5c96")
        size_lbl.grid(row=0, column=1, sticky="w", padx=(6, 0))
        volume = tk.DoubleVar(value=0.5)
        vol_slider = tk.Scale(footer, from_=0, to=1, orient="horizontal", variable=volume)
        vol_slider.grid(row=0, column=2, sticky="ew", padx=(4, 0))
        vol_slider.configure(command=lambda value, i=audio_id: self._audio_volume(i, float(value)))
        tk.Label(footer, text="vol", bg="#f4edff", font=("ui-monospace", 7)).grid(row=0, column=3, sticky="e")

        status = tk.Label(row, text="not loaded", bg="#f4edff", anchor="w", font=("ui-monospace", 7), fg="#5d3f85")
        status.pack(fill="x", padx=6, pady=(0, 3))
        slider.configure(command=lambda value, i=audio_id: self._audio_set_position(i, float(value)))
        self.app.audio_views[audio_id] = {
            "row": row, "position": position, "slider": slider,
            "current_time": current_time_lbl, "remain_time": remain_time_lbl,
            "total_time": total_time_lbl, "size": size_lbl,
            "status": status, "volume": volume, "autoplay": autoplay, "play_btn": play_btn,
        }

    def _audio_sync_play_button(self, player: AudioPlayback, view: Dict[str, Any]) -> None:
        playing = False
        backend = getattr(player, "backend", None)
        if backend is not None:
            try:
                playing = bool(backend.playing)
            except Exception:
                pass
        view["play_btn"].config(text="❚❚" if playing else "▶")

    def _audio_ensure_player(self, audio_id: str, view: Dict[str, Any]) -> Optional[AudioPlayback]:
        player = self.app.audio_players.get(audio_id)
        if player is not None:
            return player
        audio = self._audio_by_id(audio_id)
        if audio is None:
            return None
        try:
            player = AudioPlayback()
            player.load(str(self._audio_local_path(str(audio["source"]))), float(view["volume"].get()))
            self.app.audio_players[audio_id] = player
            duration = player.duration
            if duration:
                view["slider"].configure(to=duration)
            size = self._audio_local_path(str(audio["source"])).stat().st_size
            view["status"].config(text=f"{player.backend}  {size:,} bytes")
            view["size"].config(text=f"{size:,} bytes")
            return player
        except Exception as exc:
            view["status"].config(text=f"Playback unavailable: {exc}")
            return None

    def _audio_play_pause(self, audio_id: str) -> None:
        audio = self._audio_by_id(audio_id)
        view = self.app.audio_views.get(audio_id)
        if audio is None or view is None:
            return
        player = self._audio_ensure_player(audio_id, view)
        if player is None:
            return
        try:
            player.play_pause()
            self._audio_sync_play_button(player, view)
            self._audio_tick(audio_id)
        except Exception as exc:
            view["status"].config(text=f"Playback unavailable: {exc}")

    def _audio_seek(self, audio_id: str, seconds: float) -> None:
        view = self.app.audio_views.get(audio_id)
        if not view:
            return
        player = self._audio_ensure_player(audio_id, view)
        if player:
            player.seek(seconds)
        self._audio_tick(audio_id)

    def _audio_set_position(self, audio_id: str, seconds: float) -> None:
        view = self.app.audio_views.get(audio_id)
        if not view:
            return
        player = self._audio_ensure_player(audio_id, view)
        if player:
            player.set_position(seconds)

    def _audio_volume(self, audio_id: str, volume: float) -> None:
        view = self.app.audio_views.get(audio_id)
        if not view:
            return
        view["volume"].set(volume)
        player = self._audio_ensure_player(audio_id, view)
        if player:
            player.set_volume(volume)

    def _audio_tick(self, audio_id: str) -> None:
        player = self.app.audio_players.get(audio_id)
        view = self.app.audio_views.get(audio_id)
        if not player or not view:
            return
        current, duration = player.position(), player.duration
        if duration:
            view["current_time"].config(text=self._audio_time(current))
            remain = max(0.0, duration - current)
            view["remain_time"].config(text=f"-{self._audio_time(remain)}")
            view["total_time"].config(text=f"total {self._audio_time(duration)}")
            view["position"].set(current)
            if current >= duration and audio_id not in self.app._audio_completed:
                self.app._audio_completed.add(audio_id)
                view["play_btn"].config(text="▶")
                if bool(view["autoplay"].get()):
                    ids = [str(item.get("id")) for item in self.app.tree.get("audios", [])]
                    try:
                        following = ids[ids.index(audio_id) + 1]
                    except (ValueError, IndexError):
                        following = ""
                    if following:
                        self._audio_play_pause(following)
            elif current < duration:
                self.app._audio_completed.discard(audio_id)
        try:
            self.app.root.after(250, lambda i=audio_id: self._audio_tick(i))
        except tk.TclError:
            pass

    def shutdown(self):
        for player in self.app.audio_players.values():
            player.close()
