# 官网维护、GitHub Pages 与 SEO

官网中文地址：<https://zvae.github.io/devtools_hub/>

官网英文地址：<https://zvae.github.io/devtools_hub/en/>

## 文件与本地预览

- `website/templates/home.html`：中英文共用语义化模板。
- `website/content/zh-CN.json`、`website/content/en.json`：对应语言的内容。
- `website/assets/style.css`：响应式样式，无外部字体依赖。
- `website/assets/preview.js`：原生 dialog 截图预览，支持关闭按钮、空白处与 Esc 关闭，不改变页面地址与位置。
- `scripts/build-website.py`：使用 Python 标准库生成 `_site/`，复用现有截图和应用图标。
- `scripts/check-website.py`：验证内部资源、锚点、SEO 元数据与站点地图。
- `.github/workflows/pages.yml`：生成、验证并部署 Pages。

```bash
python3 scripts/build-website.py
python3 scripts/check-website.py
python3 -m http.server 8000 --directory _site
```

打开 <http://localhost:8000/> 与 <http://localhost:8000/en/>。默认本地构建的下载按钮指向最新正式版的 Releases 页面。要复现生产环境的直接安装包链接：

```bash
gh api repos/zvae/devtools_hub/releases/latest > /tmp/devtools-hub-release.json
python3 scripts/build-website.py --release-file /tmp/devtools-hub-release.json
python3 scripts/check-website.py
```

构建脚本只接受当前仓库的正式发布包；缺少 macOS arm64 或 Windows x64 资产时会报错，避免上线失效或草稿链接。

## 自动部署

在仓库 **Settings → Pages → Build and deployment → Source** 中使用 **GitHub Actions**。修改官网、构建脚本、截图、图标或 Pages 工作流后推送 `main` 会自动部署。发布正式 Release 后也会部署，以刷新安装包链接；也可以手动运行工作流。

部署使用独立的 build / deploy 作业，只有部署作业拥有 `pages: write` 与 `id-token: write` 权限。官网不需要改动 Rust 发布版本，也不发布已有 Release 草稿。

## 已实施的搜索优化

- 中英文独立静态 URL，正文无需 JavaScript 即可读取。
- 各页独立标题、描述与自引用 canonical。
- 双向 `hreflang="zh-CN"` / `en` 和 `x-default`。
- `sitemap.xml` 包含两个语言首页，不伪造更新时间。
- WebSite、WebPage 和 SoftwareApplication 的 JSON-LD，仅描述实际内容，不添加虚构评分。
- Open Graph、Twitter 分享标签、真实截图和替代文本。
- 单一 H1、语义化段落、可抓取链接、跳转正文入口及键盘焦点。
- 响应式布局、图片尺寸预留、首屏优先加载及非首屏图片延迟加载。
- 样式与预览脚本文件名包含内容指纹，更新后使用新资源地址，避免旧缓存延迟生效。
- 错误页 `noindex`，正文无注册或登录屏障。

**robots.txt 的位置**：本项目部署在 `/devtools_hub/` 子路径，Google 只读取域名根路径 `https://zvae.github.io/robots.txt`，不会将项目子目录里的 robots.txt 当作站点爬取规则。因此不生成容易误导的项目级 robots.txt。若以后有 `zvae.github.io` 用户站点，可在该站点根目录添加以下规则，但要先保留并合并已有站点规则：

```text
User-agent: *
Allow: /
Sitemap: https://zvae.github.io/devtools_hub/sitemap.xml
```

更换域名时需要同步修改构建与检查脚本中的站点地址、README 链接和 GitHub About Website，并检查 canonical、语言关联、分享图及站点地图。

## Google Search Console 验证与提交

技术部署不等于已进入 Google 索引。必须使用站点持有人的 Google 账号进行以下操作：

1. 在 <https://search.google.com/search-console/> 添加 **网址前缀** 资源 `https://zvae.github.io/devtools_hub/`。
2. 选择 **HTML 标记** 验证方法，复制 `google-site-verification` 标签中 `content` 的值。
3. 在仓库 **Settings → Secrets and variables → Actions → Variables** 中新增仓库变量 `GOOGLE_SITE_VERIFICATION`，值只填验证字符串，不填整个 HTML 标签。也可使用：

   ```bash
   gh variable set GOOGLE_SITE_VERIFICATION --repo zvae/devtools_hub
   ```

4. 重新运行 **Deploy website to GitHub Pages** 工作流；构建会将验证标签放入中英文首页的 `<head>`。该标签不是密码，无需放入 Secret。
5. 在 Search Console 点验证，并提交 `https://zvae.github.io/devtools_hub/sitemap.xml`。
6. 使用网址检查分别检查中文和英文首页，并请求编入索引。

验证后保留该变量与标签，以免失去所有权验证。若首次部署时没有该变量，官网照常可访问和被抓取。不要填写假的验证 token，也不要把未提交状态描述为已提交。

Google 是否抓取、收录及如何排序由 Google 决定。Search Console 的网址检查是查询本站索引状态的主要方式；`site:` 搜索结果不能视为完整索引清单。

参考：[Google 所有权验证](https://support.google.com/webmasters/answer/9008080)、[请求重新抓取](https://developers.google.com/search/docs/crawling-indexing/ask-google-to-recrawl)、[多语言版本](https://developers.google.com/search/docs/specialty/international/localized-versions)、[robots.txt 范围](https://developers.google.com/search/docs/crawling-indexing/robots/robots_txt)。
