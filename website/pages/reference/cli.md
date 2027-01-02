---
description: "Every command and option of provenfix, as the program prints them."
---

# Commands

*Made from the `--help` of the program by `website/reference.py`.*

Version 0.1.0.

```text
Code and documentation quality tool.

Its first feature finds broken documentation links, shows the fixes that it has evidence for, and applies them only when asked.

Usage: provenfix <COMMAND>

Commands:
  check         Report broken and fixable links. Exits 1 if there are any
  quality       Run offline quality checks on source files and documentation
  install-hook  Install a read-only Git pre-commit hook in this repository
  fix           Show the suggested repairs: links whose replacement passes the checks. Only `--write` changes files
  help          Print this message or the help of the given subcommand(s)

Options:
  -h, --help
          Print help (see a summary with '-h')

  -V, --version
          Print version
```

## provenfix check

```text
Report broken and fixable links. Exits 1 if there are any

Usage: provenfix check [OPTIONS] [ROOT]

Arguments:
  [ROOT]  Directory to scan (default: current directory)

Options:
      --allow <PREFIX>        Leave links starting with this prefix alone. Repeatable
      --time-limit <MINUTES>  Start no new request after this many minutes. The report is still printed, with the rest as UNVERIFIED [default: 15]
      --staged                Check local links in staged documents against the Git index, offline. Takes no directory
      --incoming              Also check newly broken links from unchanged Markdown to staged targets
      --explain               Explain staged coverage on stderr, even when there is no report
      --strict                Exit 3 for skipped documents or unverified or blocked links. Broken or fixable links still take precedence (exit 1)
      --format <FORMAT>       Report format [default: text] [possible values: text, json]
  -h, --help                  Print help
```

`check --format json` prints the report as one JSON document, with the same exit codes, and writes any `WARNING` or `INCOMPLETE` line to stderr. For a `guide.md` that holds `[y](gone.md)`:

```json
{"cut_short":0,"external":0,"files":1,"issues":[{"label":"BROKEN","line":1,"message":"file not found","path":"guide.md","replacement":null,"url":"gone.md"}],"links":1,"skipped":[]}
```

## provenfix quality

```text
Run offline quality checks on source files and documentation

Usage: provenfix quality [OPTIONS] [ROOT]

Arguments:
  [ROOT]
          Directory to scan (default: current directory)

Options:
      --staged
          Read staged files directly from the Git index

      --format <FORMAT>
          Report format. SARIF can be imported into code scanning tools

          Possible values:
          - text
          - json
          - sarif
          - summary: JSON counts by rule, without paths, lines or messages

          [default: text]

      --fail-on <FAIL_ON>
          Lowest severity that returns exit code 1

          [default: error]
          [possible values: error, warning, never]

      --only <RULE>
          Include only these rule families or IDs. Repeat or separate with commas

      --list-rules
          Print available rule IDs and exit without scanning files

  -h, --help
          Print help (see a summary with '-h')
```

## provenfix install-hook

```text
Install a read-only Git pre-commit hook in this repository

Usage: provenfix install-hook [OPTIONS]

Options:
      --incoming  Also detect incoming links broken by staged changes
      --quality   Also reject staged files with high-confidence quality errors
  -h, --help      Print help
```

## provenfix fix

```text
Show the suggested repairs: links whose replacement passes the checks. Only `--write` changes files

Usage: provenfix fix [OPTIONS] [ROOT]

Arguments:
  [ROOT]  Directory to scan (default: current directory)

Options:
      --allow <PREFIX>        Leave links starting with this prefix alone. Repeatable
      --time-limit <MINUTES>  Start no new request after this many minutes. The report is still printed, with the rest as UNVERIFIED [default: 15]
      --write                 Change the files. Without it, a unified diff is printed
      --dry-run               Print a unified diff and write nothing, which is the default
  -h, --help                  Print help
```
