#!/usr/bin/env python3
"""检查已生成的官网，防止断链、语言关联错误和不可索引内容上线。"""

from html.parser import HTMLParser
import json
from pathlib import Path
from urllib.parse import unquote, urlsplit
import xml.etree.ElementTree as ET


ROOT = Path(__file__).resolve().parents[1]
SITE = ROOT / "_site"
BASE = "https://zvae.github.io/devtools_hub/"


class Page(HTMLParser):
    def __init__(self, path):
        super().__init__(convert_charrefs=True)
        self.path = path
        self.tags = []
        self.ids = set()
        self.headings = 0
        self.json_ld = []
        self.in_json = False
        self.feed(path.read_text(encoding="utf-8"))

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        self.tags.append((tag, attrs))
        if "id" in attrs:
            assert attrs["id"] not in self.ids, f"重复锚点：{self.path}/{attrs['id']}"
            self.ids.add(attrs["id"])
        if tag == "h1":
            self.headings += 1
        if tag == "script" and attrs.get("type") == "application/ld+json":
            self.in_json = True

    def handle_endtag(self, tag):
        if tag == "script":
            self.in_json = False

    def handle_data(self, data):
        if self.in_json:
            self.json_ld.append(json.loads(data))


pages = {path.resolve(): Page(path) for path in SITE.rglob("*.html")}
assert len(pages) == 3, "应生成两个语言首页与一个 404 页面"
for path, page in pages.items():
    assert page.headings == 1, f"每页应有一个主标题：{path}"
    for tag, attrs in page.tags:
        if tag == "img":
            assert "alt" in attrs and "width" in attrs and "height" in attrs, f"图片缺少替代文本或尺寸：{path}"
        for key in ("src", "href"):
            url = attrs.get(key, "")
            parsed = urlsplit(url)
            if not url or parsed.scheme or parsed.netloc:
                continue
            target = (path.parent / unquote(parsed.path)).resolve() if parsed.path else path
            assert target.is_relative_to(SITE.resolve()), f"链接越出站点根目录：{url}"
            if target.is_dir():
                target /= "index.html"
            assert target.is_file(), f"内部链接不存在：{path}: {url}"
            if parsed.fragment:
                assert target in pages and unquote(parsed.fragment) in pages[target].ids, f"锚点不存在：{url}"

    if path.name == "404.html":
        assert any(a.get("name") == "robots" and a.get("content") == "noindex" for _, a in page.tags)
        continue
    expected = BASE + ("en/" if path.parent.name == "en" else "")
    canonicals = [a["href"] for t, a in page.tags if t == "link" and a.get("rel") == "canonical"]
    assert canonicals == [expected], f"canonical 错误：{path}"
    alternatives = {a["hreflang"]: a["href"] for t, a in page.tags if t == "link" and a.get("rel") == "alternate"}
    assert alternatives == {"zh-CN": BASE, "en": BASE + "en/", "x-default": BASE}
    assert any(a.get("name") == "description" and len(a.get("content", "")) > 30 for _, a in page.tags)
    assert any(a.get("name") == "robots" and "noindex" not in a.get("content", "") for _, a in page.tags)
    assert any(a.get("property") == "og:url" and a.get("content") == expected for _, a in page.tags)
    assert len(page.json_ld) == 1
    software = next(x for x in page.json_ld[0]["@graph"] if x["@type"] == "SoftwareApplication")
    assert software["offers"]["price"] == "0" and "aggregateRating" not in software
    assert "{{" not in path.read_text(encoding="utf-8"), f"存在未渲染模板：{path}"

namespace = {"s": "http://www.sitemaps.org/schemas/sitemap/0.9"}
locations = [x.text for x in ET.parse(SITE / "sitemap.xml").findall("s:url/s:loc", namespace)]
assert locations == [BASE, BASE + "en/"], "站点地图与语言首页不一致"
print("官网检查通过：内部资源与锚点、中英语言关联、canonical、描述、分享标签、结构化数据与站点地图")
