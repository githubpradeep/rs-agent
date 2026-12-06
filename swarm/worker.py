"""Guest file tools. The host independently validates exports."""

import json
import os
from pathlib import Path
import re
import stat
import sys

ROOT = Path("/work")
MAX_FILE = 128 * 1024
MAX_TOTAL = 512 * 1024
MAX_FILES = 128
PATH_PART = re.compile(r"[a-zA-Z0-9_.-]+")


def workspace_path(raw):
    path = Path(raw)
    if path.is_absolute():
        path = path.relative_to(ROOT)
    if not path.parts or ".." in path.parts:
        raise ValueError("expected a file under /work")
    if ROOT.is_symlink() or not ROOT.is_dir():
        raise ValueError("invalid workspace root")
    resolved = ROOT
    for part in path.parts:
        resolved /= part
        if resolved.is_symlink():
            raise ValueError("symlinks are not supported")
    return resolved


def read(path):
    info = path.stat()
    if not stat.S_ISREG(info.st_mode) or info.st_size > MAX_FILE:
        raise ValueError("expected a regular text file no larger than 128 KiB")
    with path.open("rb") as f:
        data = f.read(MAX_FILE + 1)
    if len(data) > MAX_FILE or b"\0" in data:
        raise ValueError("expected UTF-8 text no larger than 128 KiB")
    return data.decode("utf-8")


def write(path, text):
    data = text.encode("utf-8")
    if len(data) > MAX_FILE or b"\0" in data:
        raise ValueError("expected UTF-8 text no larger than 128 KiB")
    if path.exists() and not path.is_file():
        raise ValueError("not a regular file")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def export(selected, directories):
    result = {}
    size = 0
    visited = set()

    def add(name, path):
        nonlocal size
        if name not in result:
            text = read(path)
            size += len(name) + len(text.encode("utf-8"))
            if len(result) >= MAX_FILES or size > MAX_TOTAL:
                raise ValueError("workspace export exceeds 128 files or 512 KiB")
            result[name] = text

    def scan(path):
        if path in visited:
            return
        visited.add(path)
        if len(visited) > 256:
            raise ValueError("workspace export exceeds 256 directories")
        with os.scandir(path) as entries:
            for entry in entries:
                child = path / entry.name
                name = child.relative_to(ROOT).as_posix()
                if len(name) > 512 or not PATH_PART.fullmatch(entry.name) or entry.name.lower() == ".git":
                    raise ValueError(f"unsupported export path: {name!r}")
                if entry.is_dir(follow_symlinks=False):
                    scan(child)
                elif entry.is_file(follow_symlinks=False):
                    add(name, child)
                else:
                    raise ValueError(f"not a regular workspace file: {name!r}")

    for name in selected:
        add(name, workspace_path(name))
    for directory in directories:
        path = workspace_path(directory)
        if path.exists():
            scan(path)
    return result


def call(req):
    name, args = req["name"], req["args"]
    if name == "seed":
        for path, text in args.items():
            write(workspace_path(path), text)
        return None
    if name == "export":
        return export(args["selected"], args["create_under"])
    path = workspace_path(args["file_path"])
    if name == "read":
        return read(path)
    if name == "write":
        write(path, args["content"])
    elif name == "edit":
        old, new = args["old_string"], args["new_string"]
        text = read(path)
        if not old or text.count(old) != 1:
            raise ValueError("old_string must occur exactly once")
        write(path, text.replace(old, new, 1))
    else:
        raise ValueError("unknown guest file tool")
    return "Updated " + str(path)


if __name__ == "__main__":
    try:
        print(json.dumps({"value": call(json.load(sys.stdin))}, ensure_ascii=False))
    except (KeyError, ValueError, OSError, TypeError) as error:
        print(json.dumps({"error": str(error)}))
