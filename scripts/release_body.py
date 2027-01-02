#!/usr/bin/env python3
"""Build the GitHub release body from commits in a git range.

Release version commits (`vX.Y.Z`) and AUR bump commits stay out of the notes.
Commits by the same author are grouped under `@author:` when that author has
more than one commit; single commits keep the usual one-line format. Commit
ids in grouped entries link to the commit on GitHub.
"""

import os
import re
import subprocess
import sys
from collections import OrderedDict

SKIP_SUBJECT = re.compile(
    r"^(?:v\d+\.\d+\.\d+|chore(?:\(aur\))?: update AUR packages for v)"
)


def build(range_spec: str, repo: str) -> str:
    raw = subprocess.check_output(
        [
            "git",
            "log",
            "--no-merges",
            "--format=%H%x1f%h%x1f%s%x1f%an",
            range_spec,
        ],
        text=True,
    )
    groups: OrderedDict[str, list[tuple[str, str, str]]] = OrderedDict()
    for line in raw.splitlines():
        if not line.strip():
            continue
        sha, short, subject, author = line.split("\x1f", 3)
        if SKIP_SUBJECT.match(subject):
            continue
        groups.setdefault(author, []).append((sha, short, subject))

    blocks: list[str] = []
    for author, commits in groups.items():
        if len(commits) == 1:
            _, short, subject = commits[0]
            blocks.append(f"- {subject} ({short}) - by @{author}")
            continue
        lines = [f"@{author}:"]
        for sha, short, subject in commits:
            url = f"https://github.com/{repo}/commit/{sha}"
            lines.append(f"- {subject} ([{short}]({url}))")
        blocks.append("\n".join(lines))
    return "\n\n".join(blocks) + ("\n" if blocks else "")


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit("usage: release_body.py <git-range>")
    repo = os.environ.get("GITHUB_REPOSITORY", "")
    sys.stdout.write(build(sys.argv[1], repo))


if __name__ == "__main__":
    main()
