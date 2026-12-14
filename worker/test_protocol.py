import unittest
from types import SimpleNamespace

from protocol import parse_request, result_text


class ProtocolTests(unittest.TestCase):
    def test_prefers_formatted_head_over_raw(self):
        value = {"e2e": SimpleNamespace(text="Привет, мир!"),
                 "raw": SimpleNamespace(text="привет мир")}
        self.assertEqual(result_text(value), "Привет, мир!")

    def test_supports_single_head_and_empty_result(self):
        self.assertEqual(result_text(SimpleNamespace(text="текст")), "текст")
        self.assertEqual(result_text({}), "")
        self.assertEqual(result_text({"e2e": SimpleNamespace(text="")}), "")

    def test_missing_formatted_head_is_an_error_not_fake_transcription(self):
        with self.assertRaises(ValueError):
            result_text({"raw": SimpleNamespace(text="текст")})

    def test_valid_transcription_request(self):
        value = {"op": "transcribe", "id": 7, "path": "D:/record.wav"}
        self.assertEqual(parse_request(value), value)

    def test_stream_requests_validate_audio_rate_and_finite_bounded_packets(self):
        for value in [
            {"op": "start", "id": 9, "sample_rate": 48000},
            {"op": "chunk", "id": 9, "samples": [0.0, -0.5, 0.25]},
            {"op": "finish", "id": 9}, {"op": "cancel", "id": 9},
        ]:
            with self.subTest(value=value):
                self.assertEqual(parse_request(value), value)
        for value in [
            {"op": "start", "id": 9, "sample_rate": 0},
            {"op": "start", "id": True, "sample_rate": 16000},
            {"op": "chunk", "id": 9, "samples": [float("nan")]},
            {"op": "chunk", "id": 9, "samples": [True]},
            {"op": "chunk", "id": 9, "samples": [0.0] * 192001},
        ]:
            with self.subTest(op=value["op"]), self.assertRaises(ValueError):
                parse_request(value)

    def test_compact_pcm_is_decoded_and_rejects_malformed_packets(self):
        packet = parse_request({"op": "chunk", "id": 1, "pcm_s16le": "0000ff7f0180"})
        self.assertAlmostEqual(float(packet["samples"][1]), 32767 / 32768)
        self.assertAlmostEqual(float(packet["samples"][2]), -32767 / 32768)
        for pcm in ["", "x000", "000", "00 0", "0000" * 192001]:
            with self.subTest(pcm_length=len(pcm)), self.assertRaises(ValueError):
                parse_request({"op": "chunk", "id": 1, "pcm_s16le": pcm})

    def test_invalid_requests_are_rejected(self):
        for value in [None, [], {}, {"op": "shell"},
                      {"op": "transcribe", "id": 1},
                      {"op": "transcribe", "id": -1, "path": "a.wav"}]:
            with self.subTest(value=value), self.assertRaises(ValueError):
                parse_request(value)


if __name__ == "__main__":
    unittest.main()
