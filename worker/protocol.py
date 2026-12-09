"""Small, dependency-free contract for the Rust/model process boundary."""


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
    if value.get("op") != "transcribe":
        raise ValueError("Supported operations: transcribe, shutdown")
    request_id = value.get("id")
    if type(request_id) is not int or request_id < 0:
        raise ValueError("Request id must be a nonnegative integer")
    path = value.get("path")
    if not isinstance(path, str) or not path.strip():
        raise ValueError("A WAV path is required")
    return value
