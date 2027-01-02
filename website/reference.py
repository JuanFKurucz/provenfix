"""Writes pages/reference/ from the program, action.yml and the README.

Run it from the repository root after a change to one of them:

    python website/reference.py target/debug/provenfix
"""

import re
import subprocess
import sys
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "website/pages/reference"
BLOB = "https://github.com/JuanFKurucz/provenfix/blob/main/"
README = (ROOT / "README.md").read_text(encoding="utf-8")
JSON_EXAMPLE = """`check --format json` prints the report as one JSON document, with the same exit codes, and writes any `WARNING` or `INCOMPLETE` line to stderr. For a `guide.md` that holds `[y](gone.md)`:

```json
{"cut_short":0,"external":0,"files":1,"issues":[{"label":"BROKEN","line":1,"message":"file not found","path":"guide.md","replacement":null,"url":"gone.md"}],"links":1,"skipped":[]}
```"""


def run(*args):
    done = subprocess.run([sys.argv[1], *args], capture_output=True, encoding="utf-8", check=True)
    text = re.sub(r"^Usage: \S+", "Usage: provenfix", done.stdout, flags=re.M)
    return "\n".join(line.rstrip() for line in text.strip().splitlines())


def section(title):
    text = re.search(rf"^## {title}\n(.*?)(?=^## )", README, re.M | re.S)
    if text is None:
        sys.exit(f"README.md has no section {title}")
    # Only real files: the text also has samples such as `[text](address)`.
    return re.sub(r"\]\(([\w./-]+\.md(?:#[\w-]+)?)\)", rf"]({BLOB}\1)", text[1].strip())


def page(name, title, source, body, description):
    note = f"*Made from {source} by `website/reference.py`.*"
    (OUT / name).write_text(f'---\ndescription: "{description}"\n---\n\n# {title}\n\n{note}\n\n{body}\n', encoding="utf-8", newline="\n")


def table(head, rows):
    lines = [head, ["---"] * len(head), *rows]
    return "\n".join("| " + " | ".join(str(c).replace("|", "\\|") for c in r) + " |" for r in lines)


def main():
    version = run("--version").split()[1]
    help_text = run("--help")
    listed = help_text.split("Commands:\n")[1].split("\n\n")[0]
    names = [line.split()[0] for line in listed.splitlines()]
    body = [f"Version {version}.", f"```text\n{help_text}\n```"]
    for name in names:
        if name != "help":
            body.append(f"## provenfix {name}\n\n```text\n{run(name, '--help')}\n```")
        if name == "check":
            body.append(JSON_EXAMPLE)
    page("cli.md", "Commands", "the `--help` of the program", "\n\n".join(body),
         "Every command and option of provenfix, as the program prints them.")

    rules = [line.split(maxsplit=1) for line in run("quality", "--list-rules").splitlines()]
    page("rules.md", "Quality rules", "`provenfix quality --list-rules`",
         table(["ID", "What it finds"], [[f"`{i}`", text] for i, text in rules]),
         "Every rule of provenfix quality, with its ID and what it finds.")

    inputs = yaml.safe_load((ROOT / "action.yml").read_text(encoding="utf-8"))["inputs"]
    rows = [[f"`{n}`", f"`{i['default']}`" if i["default"] else "empty", i["description"]]
            for n, i in inputs.items()]
    page("action.md", "Action inputs", "`action.yml`", table(["Input", "Default", "Meaning"], rows),
         "Every input of the provenfix GitHub Action, with its default.")

    page("limits.md", "All limits", "the README", section("Limits"),
         "The full list of known limits of provenfix, a link checker for documentation.")
    page("security.md", "Security model", "the README", section("Security model"),
         "What provenfix protects when it reads documents and asks web servers, and what it does not.")


main()
