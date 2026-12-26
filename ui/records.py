"""Bounded local evidence reads."""
import json
import re

_BAD = re.compile("[\x00-\x08\x0b-\x1f\x7f-\x9f؜‎‏‪-‮⁦-⁩]")


def clean(value, limit, multiline=False):
    """Bounded, control-free text. Never raises."""
    if not isinstance(value, str):
        return ""
    value = value.encode("utf-8", "replace").decode("utf-8")
    value = _BAD.sub("", value.replace("\r\n", "\n").replace("\r", "\n"))
    if not multiline:
        value = " ".join(value.split())
    return value if len(value) <= limit else value[: limit - 1] + "…"


def read_text(path, limit):
    """Bounded UTF-8 text of a regular, non-symlink file, or None."""
    try:
        if path.is_symlink() or not path.is_file():
            return None
        with path.open("rb") as stream:
            raw = stream.read(limit + 1)
        return raw.decode("utf-8") if len(raw) <= limit else None
    except (OSError, UnicodeError):
        return None


def read_json(path):
    try:
        return json.loads(read_text(path, 8 << 20) or "")
    except ValueError:
        return None
