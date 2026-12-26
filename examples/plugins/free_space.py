#!/usr/bin/env python3
"""A plugin of Antilia Status: whether a disk has room left. docs/plugins.md tells how it is spoken to."""

import json
import os
import sys

GIB = 1024**3

DESCRIPTION = {
    "protocol": 1,
    "name": "Free space",
    "settings": [
        {
            "id": "path",
            "type": "text",
            "label": "Folder",
            "help": "Any folder of the disk, as the server sees it.",
            "required": True,
            "example": "/srv",
        },
        {
            "id": "least",
            "type": "number",
            "label": "GiB that must be free",
            "least": 1,
            "most": 1000000,
            "starts": 5,
        },
    ],
    "address": "{path}",
    "interval_s": 300,
}


def check(settings):
    try:
        disk = os.statvfs(settings["path"])
    except OSError as error:
        # Nobody knows how full the disk is, which is not the same as a full one.
        return {"cannot_check": f"The folder cannot be looked at: {error.strerror}."}
    free = disk.f_bavail * disk.f_frsize / GIB
    if free < settings["least"]:
        return {"up": False, "reason": f"Only {free:.1f} GiB are free."}
    return {"up": True}


def main():
    if sys.argv[1:] == ["describe"]:
        answer = DESCRIPTION
    elif sys.argv[1:] == ["check"]:
        answer = check(json.load(sys.stdin)["settings"])
    else:
        sys.exit("Usage: free_space.py describe | check")
    json.dump(answer, sys.stdout)


if __name__ == "__main__":
    main()
