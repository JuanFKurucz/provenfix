# Results

All rows are measured with the same 128 cases, 126 links. Most cases are traps
taken from open issues or written while reading the code, so the numbers do not
show how often an ordinary link goes wrong. There are no real cases yet.

| Version | Links | Wrong edits | Repairs found | Broken links found | False alarms | Cannot tell |
|---|---:|---:|---:|---:|---:|---:|
| main at 93912d2, with #53 | 126 | 104 | 8/12 | 33/36 | 14 | 1 |
| main at 5096b3a, with #47 | 126 | 97 | 8/12 | 34/36 | 15 | 1 |
| whole addresses, on top of #47 | 126 | 80 | 9/12 | 34/36 | 13 | 1 |
| repairs proven again before writing | 126 | 79 | 9/12 | 34/36 | 13 | 1 |

The last nine cases were added after a reader looked for edits that damage a
document. They have 15 wrong edits, the same number in every version above.

[known-wrong.txt](known-wrong.txt) lists the cases with wrong edits that are
still there.
