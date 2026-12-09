"""Stateful, incremental isolation/resampling/ASR; no complete-recording replay."""
import numpy as np
import soxr

from protocol import result_text


class Session:
    def __init__(self, pipeline, sample_rate):
        self.pipeline = pipeline
        self.rate = sample_rate
        self.input_samples = 0
        self.isolator = pipeline.isolator.live()
        self.resampler = (soxr.ResampleStream(sample_rate, 16000, 1, dtype="float32")
                          if sample_rate != 16000 else None)
        self.text = ""
        self.voiced = False
        pipeline.recognizer.reset_state()

    def _recognize(self, audio):
        if not len(audio):
            return
        if float(np.max(np.abs(audio))) >= 0.002:
            self.voiced = True
        if not self.voiced:
            return
        with self.pipeline.torch.inference_mode():
            for start in range(0, len(audio), 4000):
                packet = self.pipeline.torch.from_numpy(
                    np.ascontiguousarray(audio[start:start + 4000]))
                self.text += result_text(self.pipeline.recognizer.transcribe_partial(packet))
        self.text = self.text.lstrip()

    def push(self, samples):
        audio = np.asarray(samples, dtype=np.float32)
        self.input_samples += len(audio)
        if self.input_samples > self.rate * 900:
            raise ValueError("Одна запись должна быть не длиннее 15 минут")
        if self.resampler is not None:
            audio = self.resampler.resample_chunk(audio)
        if len(audio):
            self._recognize(self.isolator.push(audio))

    def finish(self):
        try:
            if self.resampler is not None:
                tail = self.resampler.resample_chunk(np.zeros(0, np.float32), last=True)
                if len(tail):
                    self._recognize(self.isolator.push(tail))
            self._recognize(self.isolator.flush())
            if self.voiced:
                with self.pipeline.torch.inference_mode():
                    self.text += result_text(self.pipeline.recognizer.flush())
            return self.text.lstrip()
        finally:
            self.pipeline.recognizer.reset_state()


class StreamServer:
    def __init__(self, pipeline):
        self.pipeline = pipeline
        self.session = None
        self.id = None

    def handle(self, request):
        op, job = request["op"], request["id"]
        if op == "start":
            if self.session is not None:
                raise ValueError("Previous recording is still active")
            self.session = Session(self.pipeline, request["sample_rate"])
            self.id = job
            return {"event": "started", "id": job}
        if job != self.id or self.session is None:
            raise ValueError("Recording session is no longer active")
        if op == "chunk":
            previous = self.session.text
            self.session.push(request["samples"])
            if previous != self.session.text:
                return {"event": "partial", "id": job, "text": self.session.text}
            return None
        session, self.session, self.id = self.session, None, None
        if op == "finish":
            return {"event": "result", "id": job, "text": session.finish()}
        if op == "cancel":
            self.pipeline.recognizer.reset_state()
            return {"event": "cancelled", "id": job}
        raise ValueError("Unsupported stream operation")
