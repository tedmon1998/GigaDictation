"""Small, dependency-free contract for the Rust/model process boundary."""
import math


def result_text(result):
    if isinstance(result, dict):
        if not result:
            return ""
        if "e2e" not in result:
            raise ValueError("GigaAM did not return the required e2e head")
        result = result["e2e"]
    text = getattr(result, "text", None)
    if not isinstance(text, str):
        raise ValueError("Unsupported GigaAM result format")
    return text


def parse_request(value):
    if not isinstance(value, dict):
        raise ValueError("Request must be a JSON object")
    if value.get("op") == "shutdown":
        return value
    op = value.get("op")
    if op not in ("transcribe", "start", "chunk", "finish", "cancel"):
        raise ValueError("Unsupported operation")
    request_id = value.get("id")
    if type(request_id) is not int or request_id < 0:
        raise ValueError("Request id must be a nonnegative integer")
    if op == "transcribe":
        path = value.get("path")
        if not isinstance(path, str) or not path.strip():
            raise ValueError("A WAV path is required")
    elif op == "start":
        rate = value.get("sample_rate")
        if type(rate) is not int or not 8000 <= rate <= 192000:
            raise ValueError("Unsupported microphone sample rate")
    elif op == "chunk":
        samples = value.get("samples")
        if not isinstance(samples, list) or not 0 < len(samples) <= 192000:
            raise ValueError("A bounded audio packet is required")
        if any(type(x) not in (int, float) or not math.isfinite(x) or abs(x) > 1.01
               for x in samples):
            raise ValueError("Audio must contain finite PCM samples")
    return value
