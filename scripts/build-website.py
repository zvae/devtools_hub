#!/usr/bin/env python3
"""以标准库生成中英文静态官网，不依赖 Node 或前端运行时。"""

import argparse
import hashlib
import html
import json
import os
from pathlib import Path
import re
import shutil
from xml.sax.saxutils import escape as xml_escape


ROOT = Path(__file__).resolve().parents[1]
BASE = "https://zvae.github.io/devtools_hub"
REPO = "https://github.com/zvae/devtools_hub"


def build(release_file=None):
    """仅向固定产物目录写入；不联网，保证本地和 CI 使用相同构建逻辑。"""
    output = ROOT / "_site"
    if output.exists():
        shutil.rmtree(output)
    output.mkdir()
    shutil.copytree(ROOT / "website/assets", output / "assets")
    # 内容变化时使用新地址，避免 Pages 的缓存让用户继续看到旧样式。
    stylesheet = output / "assets/style.css"
    style_name = f"style-{hashlib.sha256(stylesheet.read_bytes()).hexdigest()[:12]}.css"
    stylesheet.rename(stylesheet.with_name(style_name))
    preview_script = output / "assets/preview.js"
    script_name = f"preview-{hashlib.sha256(preview_script.read_bytes()).hexdigest()[:12]}.js"
    preview_script.rename(preview_script.with_name(script_name))
    shutil.copytree(ROOT / "docs/screenshots", output / "assets/screenshots")
    # 使用现有 256px 应用图标，避免导航加载 1.4MB 的设计原图。
    shutil.copy2(ROOT / "crates/devtools-hub/assets/icon.png", output / "assets/logo.png")
    (output / ".nojekyll").touch()

    downloads = {"mac_download": REPO + "/releases/latest", "windows_download": REPO + "/releases/latest"}
    if release_file:
        release = json.loads(Path(release_file).read_text(encoding="utf-8"))
        if release.get("draft") or release.get("prerelease"):
            raise ValueError("官网只允许链接正式发布版本")
        for key, suffix in (("mac_download", "-macos-arm64.dmg"), ("windows_download", "-windows-x64.exe")):
            asset = next((a for a in release["assets"] if a["name"].endswith(suffix)), None)
            if asset is None:
                raise ValueError(f"正式发布版缺少安装包：{suffix}")
            url = asset["browser_download_url"]
            if not url.startswith(REPO + "/releases/download/"):
                raise ValueError("安装包必须来自当前仓库的 GitHub Releases")
            downloads[key] = url

    template = (ROOT / "website/templates/home.html").read_text(encoding="utf-8")
    verification = os.environ.get("GOOGLE_SITE_VERIFICATION", "").strip()
    verification_tag = (
        '<meta name="google-site-verification" content="' + html.escape(verification, quote=True) + '">'
        if verification else ""
    )
    for language, relative in (("zh-CN", ""), ("en", "en/")):
        content = json.loads((ROOT / f"website/content/{language}.json").read_text(encoding="utf-8"))
        canonical = BASE + "/" + relative
        readme = "README.md" if language == "zh-CN" else "README.en.md"
        content.update({
            "base": BASE,
            "canonical": canonical,
            "asset_path": "../assets/" if relative else "assets/",
            "stylesheet": style_name,
            "preview_script": script_name,
            "home_path": "./",
            "language_path": "../" if relative else "en/",
            "readme_url": REPO + "/blob/main/" + readme,
            **downloads,
        })
        schema = {
            "@context": "https://schema.org",
            "@graph": [
                {
                    "@type": "WebSite",
                    "@id": BASE + "/#website",
                    "name": "DevTools Hub",
                    "url": BASE + "/",
                    "inLanguage": ["zh-CN", "en"],
                },
                {
                    "@type": "WebPage",
                    "@id": canonical + "#webpage",
                    "url": canonical,
                    "name": content["title"],
                    "description": content["description"],
                    "inLanguage": language,
                    "isPartOf": {"@id": BASE + "/#website"},
                    "about": {"@id": BASE + "/#software"},
                },
                {
                    "@type": "SoftwareApplication",
                    "@id": BASE + "/#software",
                    "name": "DevTools Hub",
                    "url": BASE + "/",
                    "description": content["hero_description"],
                    "applicationCategory": "DeveloperApplication",
                    "operatingSystem": "macOS 12+, Windows 10, Windows 11",
                    "image": BASE + "/assets/screenshots/file-search.png",
                    "license": REPO + "/blob/main/LICENSE",
                    "isAccessibleForFree": True,
                    "offers": {"@type": "Offer", "price": "0", "priceCurrency": "USD"},
                    "author": {"@type": "Person", "name": "zvae", "url": "https://github.com/zvae"},
                    "downloadUrl": REPO + "/releases/latest",
                },
            ],
        }
        rendered = {k: html.escape(v, quote=True) for k, v in content.items() if isinstance(v, str)}
        rendered["verification"] = verification_tag
        # JSON-LD 是脚本内容，单独序列化并转义 HTML 边界，不能进行 HTML 实体编码。
        rendered["structured_data"] = json.dumps(schema, ensure_ascii=False).replace("<", "\\u003c")
        rendered["faq_items"] = "\n".join(
            f'<details><summary>{html.escape(faq["q"])}</summary><p>{html.escape(faq["a"])}</p></details>'
            for faq in content["faqs"]
        )

        def replace_token(match):
            key = match.group(1)
            if key not in rendered:
                raise ValueError(f"模板缺少文案：{language}/{key}")
            return rendered[key]

        page = re.sub(r"\{\{(\w+)\}\}", replace_token, template)
        destination = output / relative / "index.html"
        destination.parent.mkdir(exist_ok=True)
        destination.write_text(page, encoding="utf-8")

    urls = [BASE + "/", BASE + "/en/"]
    sitemap = '<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n'
    sitemap += "\n".join(f"  <url><loc>{xml_escape(url)}</loc></url>" for url in urls)
    (output / "sitemap.xml").write_text(sitemap + "\n</urlset>\n", encoding="utf-8")
    (output / "404.html").write_text(
        '<!doctype html><html lang="en"><head><meta charset="utf-8">'
        '<meta name="viewport" content="width=device-width, initial-scale=1">'
        '<meta name="robots" content="noindex"><title>Page not found — DevTools Hub</title>'
        f'<link rel="stylesheet" href="{BASE}/assets/{style_name}"></head>'
        f'<body><main class="wrap section"><p class="eyebrow">404</p><h1>Page not found / 页面未找到</h1>'
        f'<p><a href="{BASE}/">返回中文首页</a> · <a href="{BASE}/en/">English home</a></p></main></body></html>',
        encoding="utf-8",
    )
    print(f"官网已生成：{output}（中英文首页、404、站点地图及本地资源）")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release-file", type=Path, help="GitHub releases/latest 接口返回的 JSON")
    build(parser.parse_args().release_file)
