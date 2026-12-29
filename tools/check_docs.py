# SPDX-License-Identifier: GPL-3.0-or-later
"""Check repository Markdown links, example syntax and Python sources offline."""
from pathlib import Path
import re
import tomllib
from urllib.parse import unquote, urlsplit

from events import emit

ROOT = Path(__file__).resolve().parents[1]
FENCE = re.compile(r"^```(\w*)\n(.*?)^```$", re.MULTILINE | re.DOTALL)
LINK = re.compile(r"\]\(([^)\s]+)\)")
HTML_LINK = re.compile(r"""<(?:a|img)\b[^>]*?\b(?:href|src)=["']([^"']+)["']""", re.I)


def headings(text):
    for title in re.findall(r"^#+ (.+)$", FENCE.sub("", text), re.MULTILINE):
        yield re.sub(r"[^\w -]", "", title.lower()).replace(" ", "-")


def check_markdown(path):
    text = path.read_text(encoding="utf-8")
    if len(re.findall(r"^```", text, re.MULTILINE)) != 2 * len(FENCE.findall(text)):
        raise ValueError(f"{path}: unmatched code fence")
    for language, code in FENCE.findall(text):
        if language == "python":
            compile(code, str(path), "exec")
        elif language == "toml":
            tomllib.loads(code)
    prose = FENCE.sub("", text)
    for link in LINK.findall(prose) + HTML_LINK.findall(prose):
        url = urlsplit(link)
        if url.scheme in {"https", "http", "mailto"}:
            continue
        target = (path.parent / unquote(url.path)).resolve() if url.path else path
        if not target.is_relative_to(ROOT) or not target.exists():
            raise ValueError(f"{path}: missing local link {link}")
        if url.fragment and unquote(url.fragment) not in headings(target.read_text(encoding="utf-8")):
            raise ValueError(f"{path}: missing heading {link}")


if __name__ == "__main__":
    docs = [*ROOT.glob("*.md"), *(ROOT / "docs").rglob("*.md"), *(ROOT / "example").rglob("*.md")]
    for doc in docs:
        check_markdown(doc)
    scripts = [p for d in ("example", "python", "tools") for p in (ROOT / d).rglob("*.py")]
    for script in scripts:
        compile(script.read_bytes(), str(script), "exec")
    emit("docs_passed", markdown_files=len(docs), python_files=len(scripts))
