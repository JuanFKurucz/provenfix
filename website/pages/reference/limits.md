---
description: "The full list of known limits of provenfix, a link checker for documentation."
---

# All limits

*Made from the README by `website/reference.py`.*

- A repair is made only in plain text. Before the link and in its paragraph
  there may be nothing that provenfix does not know as plain Markdown, such as
  HTML tags, comments, braces, `:::`, `$$`, tabs, a line that starts with
  another sign, or a paragraph that is one word with a sign in it, such as
  `[code]`, or has only upper case, such as `BEGIN SAMPLE`. A link in a
  footnote, a link without a text and a page with `draft: true` or the like are
  left alone too. The link has to be written as
  `[text](address)` or `[text](address "title")`, up to its `)`, or as a
  definition `[name]: address` that a link in plain text uses. In reST the link
  has to be in text at the margin or in a `.. _name: address` target. Any other repair is
  listed as `UNVERIFIED`, with the replacement and the reason. A link that is
  never edited, such as `<a href=#name>`, stays `BROKEN`, unless the link itself
  may work, for example on a site that may use Hexo.
- If the link text shows its own web address, provenfix leaves the link
  alone. The text can omit the scheme or the final slash. This also
  protects a shared Markdown definition or a reST target whose name
  shows the address. Such a link is `UNVERIFIED`, even if the old address
  is gone. Local links are checked as usual.
- An address that starts with `//` is listed as `UNVERIFIED` and not requested.
  Hooks do not check web links, so they do not list it. In reST it is not read.
  Names reserved for examples, such as `//example.com`, are left out.
- A redirect can change a link with other text or a bare address in reST,
  even in a sentence about the old address.
- In reST, if any link must keep its address, the links with a name and the same
  address keep it too, because a name with two addresses breaks other links. So
  do they if the page gives the name an address in another place, or if it has a
  link whose name cannot be read with certainty, such as one with a backslash.
- A generated page with no mark to identify it may be edited.
- A broken link can pass a check without `--strict`. If a replacement is found
  but the page has something that is not known, such as an HTML tag or a
  comment, only the repair is in doubt, and the link is `UNVERIFIED`. A link
  without a replacement, such as `#gone`, has no repair to refuse, and is
  normally `BROKEN` on the same page.
- An anchor is repaired only if all of its page is plain in that sense, one
  heading has those words and no other sign, and the wanted name has only ASCII
  letters, digits, `-` and `_`, differs in more than upper and lower case and is
  not in the text of the page. It is never repaired when the path starts with
  `/`, when the page may be a part of others (`_name.md`, or in a folder such as
  `includes`, `partials`, `snippets` or `reusables`), in a link to its own page
  on a Sphinx site, or on a site that may use Hexo.
- Some things leave no sign, and a repair there can be wrong: a page that is
  included by another one in a way that provenfix does not know, a sample that
  only words around it mark as one, and a site with its own rules for anchors
  whose settings are not in a known file.
- On Windows, a link whose file name has the wrong upper or lower case may pass as
  good, although it is broken on GitHub and on Linux. Nothing is edited.
- Anchors are verified only in Markdown files inside the tree. Anchors on web
  pages are not checked. Anchor rules follow GitHub's, plus explicit `{#id}` and
  HTML `id`/`name`; other generators may differ, and anchors produced by
  includes or components are invisible. A missing anchor on a page that shows a
  component imported from another file is `UNVERIFIED`.
- HTML `id`, `name`, `href` and `src` values are read with or without quotes,
  with character references decoded. JSX is not parsed: when anything outside
  code looks like an `id` or `name` attribute and cannot be read, such as
  `id={anchor}`, no anchor repair is proposed for that page, and its missing
  anchors are listed as `UNVERIFIED`. After an HTML tag or a brace, plain text
  such as `name = value` counts as one too. Such an id can
  be missed, and a working link to it is then listed as `BROKEN`, for example
  between two backticks that are in the attributes of one tag, or after three
  backticks in raw HTML, such as in `<pre>`. Ids set in other ways,
  such as `{...props}` or inside a component, are not seen.
- A link between two `highlight` tags of Jekyll or Hugo is probably in a code
  sample, and a Markdown link in the description of an image is shown as text.
  One in an `import` or `export` of MDX may be only a string, if the statement
  starts the page or comes after an empty line. It counts up to the next empty
  line. What looks like a link between `$` or `$$` signs may be part of a formula.
  None of these is changed, and it is listed as `UNVERIFIED` if it does not
  work. A definition that only an image description uses is treated in the same
  way if it is a local address with an anchor. Any other definition is checked
  like other links.
  A missing anchor of a page that seems to include another document is
  `UNVERIFIED` too, also when the include is only shown in a code sample.
- The content of `<script>`, `<style>`, `<textarea>` and `<title>` is not read
  for links when the end of the element is certain. When it is not, for example
  when prose only names the tag, the links that follow are reported and never
  rewritten. In MDX only the lower-case names are these elements.
- In MDX, comments that start an expression, `{/* ... */}` and `{// ...}`, are
  ignored, except a heading id written as `{/* #id */}`. Links between other
  `/*` and `*/` pairs, and in such comments after an open quote or an apostrophe, are
  reported and never rewritten. An unclosed comment is read as text. An anchor
  found only in what is taken for a comment is listed as `UNVERIFIED`, and so is
  a link whose web address has `{/* ... */}` in it, which is not requested.
- In reST only `http` and `https` links are checked, and not an address with a
  backslash before it, as in `\http://example.net/ns`.
- Some links are `UNVERIFIED` when their file is not found: paths that start with
  `@site/`, `@/`, `~/` or `~@/`, because they may start at the folder of a site,
  and paths into a submodule that is not checked out, if `.gitmodules` is in the
  scanned folder. So is a link of an issue or pull request template to another
  file, when the file or its anchor is not found from its own folder, because
  GitHub shows the template at another address. Its repair is not suggested either.
- In a check of a folder, every link that leaves it through a symlink is `UNVERIFIED`. A
  symlink with an absolute target stays inside only if it names the folder by its
  real path. On Windows such a symlink may always count as leaving. A
  `.gitignore` or `.ignore` file behind a symlink that leaves is not used and is
  listed as `SKIPPED`, and above the scanned folder no symlink is followed.
- MyST, the Markdown of Sphinx, finds a label such as `(size-rule)=` in any page of
  the site, and upper and lower case do not count. A link such as `[x](size-rule)` to a
  label of a scanned page is `UNVERIFIED`, because GitHub does not know these labels. A
  file with that name is still the target. A link such as `[x](#size-rule)` to a label of
  another page is `BROKEN`, although it works between the pages of a MyST site:
  provenfix does not know which pages belong to the site, and a README seldom does. No
  such link is repaired; a heading that may be right is named in the reason. A label in
  a page that is not scanned is not seen, and with `--staged` not every page is read. A
  label in reST, in a code fence, or behind the mark of a list or a quote is not seen
  either, also when MyST shows the fence as a note. The link is then checked as if there
  were no label.
- On a site whose settings are found, `../b/` in `a.md` may be the address of
  `b.md`. Such a link is `UNVERIFIED` if that file is there, and `BROKEN` if not.
  From a page at the top of the scanned folder it leaves that folder, so it is
  `UNVERIFIED` even without `b.md`.
- A missing target of a link starting with `/` is not reported, because it is
  usually a route of the published site. A missing relative `.html` target with
  no Markdown source is listed as `UNVERIFIED` for the same reason.
- Relative links that only work in the published site, such as into a sibling
  book outside the scanned root, are listed as `UNVERIFIED` and left alone.
- A plain-text URL is checked only when nothing but closing signs, such as `)`,
  follows it up to the next space. Otherwise only a part of it would be read, so
  it is skipped. This leaves out templates, and URLs with a quote, emphasis,
  code, a footnote, a character reference such as `&amp;` or non-ASCII text in
  or right after them, as in `https://a.example/pkg/__init__.py`. Written as
  `<https://...>`, they are checked. Another URL joined to a skipped one, as in
  `URL<br>URL`, is skipped with it. reST addresses that continue on the next
  line are skipped too.
- URLs in reST tables, and those shown as text in a heading, are reported and
  never rewritten: a longer URL could break the table, and a changed one moves
  the anchor of the heading.
- Web addresses with `{`, `}`, `<` or `>`, or with `%7B` or `%7D` before the
  query, are templates. So are addresses with a path segment starting
  with `YOUR_` or `YOUR-`. A segment named `VERSION` counts only if followed
  by `/`. A file named `VERSION` is checked.
  `localhost`, `example.com`, `example.net`, `example.org` and names under
  them or ending in `.test`, `.example` or `.invalid` are examples.
  Templates and examples are never requested, reported or changed.
  Other forms, such as `/users/:id` or `/users/$ID`, are checked as usual.
- A host without a dot, as in `http://jenkins/`, is a name of a local network. A
  link to one is not requested, and it is listed as `UNVERIFIED`. `www`, and the `https` of
  `https://https://`, are taken for mistakes and are checked.
- A server that answers 200 for missing pages is believed.
- Links into private repositories answer 404 on github.com and are reported as
  broken.
- Name resolution failures count as broken. Without a working connection, when
  no name can be looked up, links are still listed as `BROKEN`.
- Documents over 2 MiB or not in UTF-8 are skipped and listed.
- No proxy support, no GitHub Enterprise Server, no configuration file.
- The full test suite runs on Linux. The Windows x86_64 CLI and native Git
  hook have passed a local smoke test. macOS builds are untested.
