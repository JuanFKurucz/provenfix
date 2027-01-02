---
description: "Every rule of provenfix quality, with its ID and what it finds."
---

# Quality rules

*Made from `provenfix quality --list-rules` by `website/reference.py`.*

| ID | What it finds |
| --- | --- |
| `A11Y001` | Image with no alternative text |
| `A11Y002` | Link with no accessible name |
| `A11Y003` | Generic link text |
| `FNC001` | Unclosed fenced block |
| `FNC002` | Missing fence language |
| `FNC003` | Malformed JSON example |
| `HDG001` | Skipped heading level |
| `HDG002` | Empty heading |
| `HDG003` | Additional level-one heading |
| `HDG004` | Duplicate sibling heading |
| `JSON001` | Invalid JSON or JSON Lines record |
| `JSON002` | Duplicate object key |
| `JSON003` | JSON not checked: it exceeds parser limits, or an example exceeds 64 KiB |
| `MRG001` | Unresolved merge conflict |
| `PY001` | Mutable Python default argument |
| `PY002` | Bare except clause |
| `PY003` | Tuple used as a condition |
| `REF001` | Duplicate link definition |
| `REF002` | Undefined link reference |
| `REF003` | Unused link definition |
| `RST001` | Rust dbg! macro |
| `RST002` | Rust todo! macro |
| `RST003` | Rust unimplemented! macro |
| `TST001` | Focused JavaScript or TypeScript test |
| `WSP001` | Mixed line endings |
| `WSP002` | Missing final newline |
| `WSP003` | Trailing whitespace |
