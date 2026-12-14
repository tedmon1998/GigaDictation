"""Local VoxLock -> GigaAM-v4 RNNT worker. Stdout is JSON Lines only.

Run with the project's .venv interpreter. No audio is sent to a remote API.
First initialization downloads public weights into --cache-dir.
"""

import argparse
import contextlib
import json
import os
from pathlib import Path
import sys
import traceback

from protocol import parse_request, result_text
from live import StreamServer

PROTOCOL_OUTPUT = sys.stdout


def emit(event, **fields):
    print(json.dumps({"event": event, **fields}, ensure_ascii=False),
          file=PROTOCOL_OUTPUT, flush=True)


class Pipeline:
    def __init__(self, cache_dir, device="auto"):
        cache_dir = Path(cache_dir).resolve()
        cache_dir.mkdir(parents=True, exist_ok=True)
        os.environ["HF_HOME"] = str(cache_dir / "huggingface")
        import torch
        import gigaam
        import voxlock

        self.torch = torch
        self.voxlock_package = voxlock
        self.device = ("cuda" if torch.cuda.is_available() else "cpu") if device == "auto" else device
        torch.set_num_threads(min(8, os.cpu_count() or 4))
        emit("progress", message="Загрузка VoxLock (1/2)…")
        self.isolator = voxlock.VoxLock(precision="int8", threads=1)
        emit("progress", message="Загрузка GigaAM-v4 RNNT (2/2)…")
        self.recognizer = gigaam.load_model(
            "v4_rnnt", device=self.device, download_root=str(cache_dir / "gigaam"),
            streaming=True, future_context_ms=160,
        )

    def transcribe(self, path, request_id):
        import numpy as np

        path = Path(path).resolve(strict=True)
        audio = self.voxlock_package.load_audio(path)
        if audio.ndim != 1 or not np.isfinite(audio).all():
            raise ValueError("Audio must contain finite mono samples")
        if len(audio) > 16000 * 900:
            raise ValueError("Одна запись должна быть не длиннее 15 минут")
        if len(audio) < 2000 or float(np.max(np.abs(audio))) < 0.002:
            return ""
        emit("progress", id=request_id, message="VoxLock: выделение голоса…")
        audio = self.isolator.isolate(audio)
        if len(audio) < 48000:
            emit("notice", id=request_id,
                 message="Запись короче 3 секунд: VoxLock не применяет изоляцию голоса.")
        emit("progress", id=request_id, message="GigaAM-v4 RNNT: распознавание…")
        self.recognizer.reset_state()
        pieces = []
        try:
            with self.torch.inference_mode():
                for start in range(0, len(audio), 16000):
                    packet = self.torch.from_numpy(np.ascontiguousarray(audio[start:start + 16000]))
                    pieces.append(result_text(self.recognizer.transcribe_partial(packet)))
                pieces.append(result_text(self.recognizer.flush()))
            # Streaming packets publish incremental tokens; leading spaces belong
            # to the next packet and must not be stripped before concatenation.
            return "".join(pieces).strip()
        finally:
            self.recognizer.reset_state()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--cache-dir", required=True)
    parser.add_argument("--device", choices=["auto", "cpu", "cuda"], default="auto")
    parser.add_argument("--prepare", action="store_true")
    parser.add_argument("--transcribe", type=Path)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
        sys.stdin.reconfigure(encoding="utf-8")
        sys.stderr.reconfigure(encoding="utf-8")
    # Third-party diagnostic prints must not corrupt the IPC protocol.
    try:
        with contextlib.redirect_stdout(sys.stderr):
            if args.check:
                import torch, torchaudio, gigaam, voxlock, soundfile, soxr
                details = {"torch": torch.__version__, "cuda": torch.cuda.is_available(),
                           "voxlock": voxlock.__version__}
                emit("dependencies", **details)
                return 0
            pipeline = Pipeline(args.cache_dir, args.device)
        emit("ready", device=pipeline.device, pipeline="VoxLock + GigaAM-v4 RNNT")
        if args.prepare:
            return 0
        if args.transcribe:
            with contextlib.redirect_stdout(sys.stderr):
                text = pipeline.transcribe(args.transcribe, 0)
            emit("result", id=0, text=text)
            return 0
    except Exception as error:
        traceback.print_exc(file=sys.stderr)
        emit("error", stage="load", message=str(error))
        return 1
    streams = StreamServer(pipeline)
    for line in sys.stdin:
        request_id = None
        try:
            request = parse_request(json.loads(line))
            request_id = request.get("id")
            if request["op"] == "shutdown":
                return 0
            with contextlib.redirect_stdout(sys.stderr):
                if request["op"] == "transcribe":
                    if streams.session is not None:
                        raise ValueError("Finish the active stream first")
                    event = {"event": "result", "id": request_id,
                             "text": pipeline.transcribe(request["path"], request_id)}
                else:
                    event = streams.handle(request)
            if request["op"] == "chunk" and streams.session is not None:
                emit("processed", id=request_id,
                     seconds=streams.session.input_samples / streams.session.rate)
            if event is not None:
                emit(event.pop("event"), **event)
        except Exception as error:
            traceback.print_exc(file=sys.stderr)
            emit("error", stage="transcribe", id=request_id, message=str(error))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
