import unittest
from types import SimpleNamespace

import numpy as np

from live import StreamServer


class RecognizerFixture:
    """Only the heavyweight model is replaced; stream lifecycle stays real."""
    def reset_state(self):
        self.samples = 0

    def transcribe_partial(self, packet):
        self.samples += len(packet)
        return {"e2e": SimpleNamespace(text=" Привет" if self.samples == 4000 else " мир")}

    def flush(self):
        self.finished_samples = self.samples
        return {"e2e": SimpleNamespace(text="!")}


class PassThroughIsolator:
    def live(self):
        return SimpleNamespace(push=lambda audio: audio, flush=lambda: np.zeros(0, np.float32))


class StreamTests(unittest.TestCase):
    def setUp(self):
        import torch
        self.pipeline = SimpleNamespace(
            torch=torch, isolator=PassThroughIsolator(), recognizer=RecognizerFixture())
        self.server = StreamServer(self.pipeline)

    def test_partial_text_arrives_before_finish_and_final_is_not_replayed(self):
        self.server.handle({"op": "start", "id": 4, "sample_rate": 16000})
        first = self.server.handle({"op": "chunk", "id": 4, "samples": [0.1] * 4000})
        second = self.server.handle({"op": "chunk", "id": 4, "samples": [0.1] * 4000})
        self.assertEqual(first, {"event": "partial", "id": 4, "text": "Привет"})
        self.assertEqual(second["text"], "Привет мир")
        final = self.server.handle({"op": "finish", "id": 4})
        self.assertEqual(final, {"event": "result", "id": 4, "text": "Привет мир!"})

    def test_cancel_discards_session_and_late_packet_cannot_change_new_session(self):
        self.server.handle({"op": "start", "id": 4, "sample_rate": 16000})
        self.server.handle({"op": "chunk", "id": 4, "samples": [0.1] * 4000})
        self.server.handle({"op": "cancel", "id": 4})
        self.server.handle({"op": "start", "id": 5, "sample_rate": 16000})
        with self.assertRaises(ValueError):
            self.server.handle({"op": "chunk", "id": 4, "samples": [0.1] * 4000})
        fresh = self.server.handle({"op": "chunk", "id": 5, "samples": [0.1] * 4000})
        self.assertEqual(fresh["text"], "Привет")

    def test_resampler_preserves_audio_duration_across_packet_boundaries(self):
        self.server.handle({"op": "start", "id": 1, "sample_rate": 48000})
        for _ in range(4):
            self.server.handle({"op": "chunk", "id": 1, "samples": [0.1] * 12000})
        self.server.handle({"op": "finish", "id": 1})
        self.assertEqual(self.pipeline.recognizer.finished_samples, 16000)

    def test_silence_does_not_create_hallucinated_text(self):
        self.server.handle({"op": "start", "id": 1, "sample_rate": 16000})
        event = self.server.handle({"op": "chunk", "id": 1, "samples": [0.0] * 4000})
        self.assertIsNone(event)
        final = self.server.handle({"op": "finish", "id": 1})
        self.assertEqual(final["text"], "")


if __name__ == "__main__":
    unittest.main()
