# Benchmark

A fixed set of small cases with known answers. It shows what provenfix finds,
what it misses and what it gets wrong, and it needs no network.

```sh
cargo test --locked --test benchmark
```

This prints every mistake and the table. It fails when the number of wrong edits
of a case is not the one in [known-wrong.txt](known-wrong.txt), or the number of
false alarms is not the one in [known-false-alarms.txt](known-false-alarms.txt):
a new mistake fails, and so does a fixed one that is still listed. Fewer repairs
or fewer broken links found do not fail, so compare the table too. Before a
release both lists must be empty. The release workflow runs the tests and
then checks for zero wrong edits and zero false alarms before packaging.
To run the same checks locally:

```sh
bash scripts/check.sh release
```

The second command, `cargo test --locked --test benchmark -- --gate`,
rejects even mistakes listed in the two files.

## The numbers

| Number | Meaning | Goal |
|---|---|---|
| Wrong edits | A link changed that should not change, or changed to the wrong place, or any other byte changed | 0 |
| Repairs found | Of the links with a proven repair, how many are repaired exactly | up |
| Broken links found | Of the links that do not work, how many are reported as `FIX` or `BROKEN` | up |
| False alarms | Other links or text reported as `FIX` or `BROKEN` and not edited | 0 |
| Cannot tell | Links reported as `UNVERIFIED` or `BLOCKED` | reported |

The edits are written to a copy of the documents and the files are compared
byte by byte. A repair that does not change the link counts as a report, not
as an edit. A `NOTE` counts as neither.

Below a case, `refused on purpose` is a repair or a broken link that was found
and left to the author, because the page has something that may not be plain
Markdown. `missed` is one that was not found.

## A case

```text
cases/synthetic/<name>/
  docs/            the documents, copied to an empty folder for the run
  expected.json    the right answer for every link
  web.json         recorded web replies, only if there are web links
  before_write/    files that change after the check and before the write
```

Files in `docs/` and `before_write/` have `.txt` after their real name, such as
`a.md.txt`, and lose it in the copy. Their links are broken on purpose, and a
link checker, provenfix included, must not take them for documentation.

`expected.json`:

```json
{
  "about": "One or two sentences: what is special and why the answer is right.",
  "issues": [33],
  "links": [
    {
      "file": "a.md",
      "line": 5,
      "url": "#L2_cache",
      "kind": "heading",
      "answer": "repair",
      "to": "#l2-cache"
    }
  ]
}
```

- `url` is the text in the file. If it is on the line more than once, `nth`
  says which one, from 1.
- `kind` is `relative`, `web`, `heading` (same page), `reference`, `image`,
  `html` or `address` (written without link syntax, or in reST).
- `answer` is one of:
  - `fine`: the link works, or no replacement is proven for one that works.
  - `repair`: the exact replacement is proven and goes in `to`. Add
    `"works": true` when the old link still works, such as a redirect. It is
    then not counted as a broken link.
  - `broken`: the link does not work and nothing proves a replacement.
  - `unknown`: the files and replies are not enough to say.
- `root`, beside `links`, names the only folder that is scanned. Without it, the
  whole of `docs` is.
- A `.md` page is read as GitHub shows it, unless a file such as `mkdocs.yml`
  names another generator. A `.mdx` page is read as MDX builds it, a reST page as
  docutils does.
- Text that only looks like a link is left out. An edit there is a wrong edit,
  counted as "not a link".
- A case in `cases/real` also has `source` with `pull_request`, `commit` and
  `licence`. With `"held_out": true` it is scored, but its mistakes are not
  printed, so that no rule is written for it.

`web.json` maps a full address to its reply. An address that is missing
answers 404.

```json
{
  "https://old.example/x": { "status": 301, "location": "https://new.example/x" },
  "https://new.example/x": { "status": 200, "body": "<title>Page</title>" }
}
```

**Write the answer from the documents and the replies, never from the output
of the tool.** Add a wrong-edit case before its fix, see it fail, and list it
in `known-wrong.txt`. Remove it there with the fix.

## Limits

Each host is played by its own local server, over plain HTTP and on its own
port. Rules that depend on the scheme or on the words in a host name, such as
`http` to `https`, are tested in `tests/` and not here. A wrong edit that needs
them cannot be seen in this table.

## Results

One row per version is kept in [results.md](results.md). Rows can be compared
only if they were measured with the same cases. When cases are added, measure
the older versions again: copy `benchmark/`, `tests/benchmark.rs` and the
`[[test]]` entry of `Cargo.toml` into a checkout of that version.
