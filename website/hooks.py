"""Dates for the sitemap, texts for programs that read no HTML, and three corrections of the theme."""

import re
import shutil
import subprocess
from pathlib import Path

HERE = Path(__file__).resolve().parent


def changed(*files):
    args = ["git", "log", "-1", "--format=%cs", "--", *map(str, files)]
    return subprocess.run(args, cwd=HERE, capture_output=True, encoding="utf-8", check=True).stdout.strip()


def on_page_markdown(markdown, page, **_):
    source = Path(page.file.abs_src_path)
    home = [HERE / "theme/home.html", HERE / "home.md"] if page.is_homepage else []
    page.update_date = changed(source, *home) or page.update_date


def replace(file, old, new):
    text = file.read_text(encoding="utf-8")
    if text.count(old) != 1:
        raise SystemExit(f"the theme changed, look at this again: {old} in {file}")
    file.write_text(text.replace(old, new), encoding="utf-8", newline="\n")


def on_post_build(config):
    site = Path(config.site_dir)
    # Three faults of the theme: a dialog without a name, a navigation landmark
    # without a name for the copy button of each code block, and wide tables that
    # the keyboard cannot scroll.
    for file in site.rglob("*.html"):
        if file != site / "index.html":
            replace(file, 'data-md-component="search" role="dialog"', 'data-md-component="search" role="dialog" aria-label="Search"')
    [bundle] = site.glob("assets/javascripts/bundle.*.min.js")
    replace(bundle, '("nav",{class:"md-code__nav"})', '("div",{class:"md-code__nav"})')
    table = '{class:"md-typeset__scrollwrap"'
    replace(bundle, table + "}", table + ',tabindex:"0",role:"group","aria-label":"Table"}')
    text = (HERE / "home.md").read_text(encoding="utf-8")
    page = (site / "index.html").read_text(encoding="utf-8")
    # home.md says the same as the homepage, so its headings must be there.
    for title in re.findall(r"^#+ (.+)$", text, re.M):
        if title not in page:
            raise SystemExit(f"home.md has a heading that the homepage has not: {title}")
    shutil.copy(HERE / "home.md", site / "index.md")
    shutil.copy(HERE / "llms.txt", site / "llms.txt")
