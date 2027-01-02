---
description: "Broken links that provenfix reports in real open source projects, with the pull requests that repaired them."
---

# Examples

Links in real projects that provenfix reports. Under each one is what it reports for a page with only that link, without the line of totals.

In these four, the new address did not come from provenfix. The project reviewed and merged the change.

## PyCryptodome

The docs of the XTS mode link to IEEE 1619, a standard on encryption for storage. The address still answers, but now it leads to IEEE 1562, on sizing solar power systems.

```text
NOTE classic.rst:1
  https://standards.ieee.org/ieee/1619/7168/
  moved permanently, not rewritten: the new address is not shown to be the same page: https://standards.ieee.org/ieee/1619/7168/ -> 301 https://standards.ieee.org/ieee/1562/10272 -> 301 https://standards.ieee.org/ieee/1562/10272/ -> 200
```

```diff
-defined in `IEEE 1619 <https://standards.ieee.org/ieee/1619/7168/>`_
+defined in `IEEE 1619 <https://doi.org/10.1109/IEEESTD.2019.8637988>`_
```

A tool that only looks for errors would accept this link. provenfix says where it goes and does not rewrite it.

**Merged on 26 December 2026:** [Legrandin/pycryptodome, pull request 1015](https://github.com/Legrandin/pycryptodome/pull/1015)

## Redux

Two links in the docs opened a 404 page. A rule of typescript-eslint moved to another file, and a podcast episode got another address. This is the second one.

```text
BROKEN PriorArt.md:1
  https://changelog.com/187
  https://changelog.com/187 -> 404
```

```diff
-[Changelog episode 187](https://changelog.com/187)
+[Changelog episode 187](https://changelog.com/podcast/187)
```

**Merged on 27 December 2026:** [reduxjs/redux, pull request 4987](https://github.com/reduxjs/redux/pull/4987)

## react-admin

The address of a blog post has a space where the real one has an underscore.

```text
BROKEN AdvancedTutorials.md:1
  https://marmelab.com/blog/2023/08/09/ai-augmented%20react-apps.html
  https://marmelab.com/blog/2023/08/09/ai-augmented%20react-apps.html -> 404
```

```diff
-(https://marmelab.com/blog/2023/08/09/ai-augmented%20react-apps.html)
+(https://marmelab.com/blog/2023/08/09/ai-augmented_react-apps.html)
```

**Merged on 23 December 2026:** [marmelab/react-admin, pull request 11552](https://github.com/marmelab/react-admin/pull/11552)

## pyparsing

An example got a new file name, and the list of examples kept the old one, with a typing mistake.

```text
BROKEN README.md:2
  ./httpServerLogPaser.py
  file not found
```

```diff
-[httpServerLogPaser.py](./httpServerLogPaser.py)
+[http_server_log_parser.py](./http_server_log_parser.py)
```

**Merged on 23 December 2026:** [pyparsing/pyparsing, pull request 805](https://github.com/pyparsing/pyparsing/pull/805)

## Open, not accepted yet

provenfix found these links. The projects have not accepted the changes, and may refuse them. The state is from the date in the table.

| Pull request | Link | State |
| --- | --- | --- |
| [testing-library/jest-dom 763](https://github.com/testing-library/jest-dom/pull/763) | a badge in the README | Open on 27 December 2026 |
| [pyparsing/pyparsing 824](https://github.com/pyparsing/pyparsing/pull/824) | links to a README in the guide | Open on 27 December 2026 |
| [timgit/pg-boss 1098](https://github.com/timgit/pg-boss/pull/1098) | a section of the page on the command line | Open on 27 December 2026 |

## Try one yourself

Save this as `guide.md` in an empty folder:

```markdown
# Guide
- [Setup](#Getting_Started)
- [Signing](#ReSign)
- [API](api.html)

## Getting Started
## Re sign
## Resign
```

Run `provenfix fix` there. You get one repair:

```diff
--- a/guide.md
+++ b/guide.md
@@ -1,5 +1,5 @@
 # Guide
-- [Setup](#Getting_Started)
+- [Setup](#getting-started)
 - [Signing](#ReSign)
 - [API](api.html)
 
```

[Why the other two links get none](guide/report.md)

## One redirect repaired, one refused

This is not a real project. The output comes from [a test with a local test server](https://github.com/JuanFKurucz/provenfix/blob/main/tests/end_to_end.rs), named `one_redirect_is_repaired_and_one_to_another_page_is_not`. `PORT` stands for its port, and the line of totals is left out.

```text
FIX guide.md:2
  - http://127.0.0.1:PORT/guide
  + http://127.0.0.1:PORT/guide/
  permanent redirect: GET http://127.0.0.1:PORT/guide -> 301 http://127.0.0.1:PORT/guide/ -> 200
NOTE guide.md:3
  http://127.0.0.1:PORT/standard/1619
  moved permanently, not rewritten: the new address is not shown to be the same page: http://127.0.0.1:PORT/standard/1619 -> 301 http://127.0.0.1:PORT/standard/2030 -> 200
```

```diff
--- a/guide.md
+++ b/guide.md
@@ -1,3 +1,3 @@
 # Links
-- [Guide](http://127.0.0.1:PORT/guide)
+- [Guide](http://127.0.0.1:PORT/guide/)
 - [Standard](http://127.0.0.1:PORT/standard/1619)
```
