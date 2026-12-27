"""Dates of the pages for the sitemap, and the texts for programs that read no HTML."""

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


def on_post_build(config):
    site = Path(config.site_dir)
    text = (HERE / "home.md").read_text(encoding="utf-8")
    page = (site / "index.html").read_text(encoding="utf-8")
    # home.md says the same as the homepage, so its headings must be there.
    for title in re.findall(r"^#+ (.+)$", text, re.M):
        if title not in page:
            raise SystemExit(f"home.md has a heading that the homepage has not: {title}")
    shutil.copy(HERE / "home.md", site / "index.md")
    shutil.copy(HERE / "llms.txt", site / "llms.txt")
