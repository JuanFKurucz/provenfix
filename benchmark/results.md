# Results

Rows with 117 links are measured with the first 119 cases, and rows with 121
links with all 123. Most cases are traps
taken from open issues or written while reading the code, so the numbers do not
show how often an ordinary link goes wrong. There are no real cases yet.

| Version | Links | Wrong edits | Repairs found | Broken links found | False alarms | Cannot tell |
|---|---:|---:|---:|---:|---:|---:|
| main at 93912d2, with #53 | 117 | 89 | 8/11 | 32/35 | 14 | 1 |
| main at 5096b3a, with #47 | 117 | 82 | 8/11 | 33/35 | 15 | 1 |
| whole addresses, on top of #47 | 117 | 65 | 9/11 | 33/35 | 13 | 1 |
| no example addresses or templates, on top of #63 | 117 | 60 | 9/11 | 33/35 | 12 | 1 |
| anchors that may exist, on top of that | 117 | 2 | 9/11 | 33/35 | 0 | 32 |
| the same, with four more cases | 121 | 5 | 9/11 | 35/38 | 0 | 32 |
| code and includes read in one place, on top of that | 121 | 2 | 9/11 | 36/38 | 0 | 33 |
| only certain repairs, on top of that | 121 | 0 | 6/11 | 31/38 | 0 | 38 |

The last row loses three repairs and five reports of broken links. All of them
are repairs that are refused on purpose: they are listed as `UNVERIFIED`, with
the replacement and the reason. Two of the five were wrong edits.

No case has a wrong edit now, so [known-wrong.txt](known-wrong.txt) is empty.
The rules were made knowing these cases, so that says nothing about others.
