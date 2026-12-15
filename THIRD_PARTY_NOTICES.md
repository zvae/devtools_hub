# 第三方内容与许可

本项目有权授权的原创代码和原创文档采用根目录的 MIT 许可证。第三方代码、字体、资源和引用内容保留其原有权利及适用许可，不因仓库采用 MIT 而改变。致谢、研究记录及来源链接不构成第三方授权。

## Rust 依赖

直接依赖见工作区及各 crate 的 `Cargo.toml`，锁定版本见 `Cargo.lock`。发布前使用固定版本的 cargo-about，按 `about.toml` 和锁文件生成 `target/THIRD_PARTY_LICENSES.html`，包含依赖名称、版本和许可全文。报告覆盖 macOS arm64、Windows x64 的依赖及构建依赖；可能包含当前平台未使用的项目，不代表各项目都被装入同一可执行文件。

生成失败或出现未接受、无法识别的许可时，应核查实际来源和义务，不能通过忽略错误或随意扩大允许列表继续发布。自动报告不能代替对移植代码、附带资源及上游 NOTICE 的人工核查。

### 单独保留的声明与源码

- **egui 系列**：本项目对可选择的 `MIT OR Apache-2.0` 采用 MIT。`licenses/egui/LICENSE-MIT` 原样保留 emilk/egui 提交 `49682f8baa058bf49e011035cfbd6e825f88a5ef` 的根目录版权许可（来自 0.36.2 包的 `.cargo_vcs_info.json`），随依赖报告一并嵌入，避免仅有通用许可文本而缺失上游版权行。默认字体仍另外保留各自许可。
- **option-ext 0.2.0**：作者 Simon Ochsenreither，采用 MPL 2.0，未修改。源码、原始 Cargo 清单、README 和许可原文保存在 `licenses/option-ext-0.2.0/`；这些文件也以完整文本形式附在内嵌报告中，导出 HTML 即可离线取得。原始源码包另可从 <https://crates.io/api/v1/crates/option-ext/0.2.0/download> 获取，上游提交为 `272f22fc9ea1ac6b08f01704af52c4ac338df4e2`，仓库为 <https://github.com/soc/option-ext>。该部分源码继续按 MPL 2.0 提供，项目 MIT 及免责声明不限制接收者对该部分依法享有的 MPL 权利。升级或修改时须同步提供对应版本的完整受覆盖源码。
- **webpki-root-certs 1.0.9**：采用 CDLA-Permissive 2.0，其许可全文由报告随包提供。它可能因构建依赖进入合并报告，不表示应用使用它替换系统 TLS 根证书。升级时须核对实际用途和许可文本。

## 默认字体

工作区启用了 eframe 的 `default_fonts`。`epaint_default_fonts 0.36.2` 包含下列字体，其原始声明保存在 `licenses/fonts/`，并与依赖报告一起嵌入应用：

| 字体 | 许可与声明文件 |
| --- | --- |
| Hack Regular | `Hack-Regular.txt`，包含 Source Foundry MIT、Bitstream Vera 声明和 DejaVu 公有领域说明 |
| Noto Emoji | `OFL.txt`，SIL Open Font License 1.1 |
| Ubuntu Light | `UFL.txt`，Ubuntu Font Licence 1.0 |
| emoji-icon-font | `emoji-icon-font-mit-license.txt`，MIT |

来源为 <https://github.com/emilk/egui/tree/0.36.2/crates/epaint_default_fonts>；本仓库保存的许可文本复制自对应版本的 crates.io 包，未修改其内容。`COPYRIGHT.txt` 另外保留该包 TTF 文件 name 表中的版权字段。升级字体包时必须核对这些文件和对应版权信息。

运行时从操作系统读取的系统字体、图标和缩略图不因本项目的许可而获得再分发授权。发布截图及新增资源时也应检查其中的第三方内容。

## 功能参考与研究工具

PasteNow、uTools、Snipaste、微信、Everything 等名称用于标识参考来源，相关权利归各自权利人所有。本项目与这些产品无隶属、合作或背书关系，也不授予使用其代码、品牌、素材、安装包或模型的权利。

README 中的 REA 链接仅为工具致谢，不授予任何第三方内容的使用或分发权利。

`licenses/EverythingMac/` 保留参考项目的原始 MIT 声明及准确来源。复用第三方代码时应按实际版本保留相应版权及许可，不能用致谢代替授权。分发材料的整理方式见[发布与第三方许可](docs/发布与第三方许可.md)。

## 获取随包许可

- 正式发布 CI 生成并嵌入项目 MIT、本文、字体原始声明及第三方许可报告，更新时随程序一并更新。
- 运行 `devtools-hub --licenses <新建的 HTML 文件路径>` 可导出内嵌许可，无需启动剪贴板监听或界面；Windows 使用实际的 EXE 文件名。
- macOS `.app/Contents/Resources/` 另附 `LICENSE`、本文和 `THIRD_PARTY_LICENSES.html`。
- 本地 debug 和 release 构建均允许没有自动生成的依赖报告，仅发出警告，导出的页面会明确标注不完整。此时仍内嵌已收集的项目、字体及上游声明，对外分发前应补齐其余材料。
