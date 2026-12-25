# aCRF 注释工具 · GPUI 版

使用 Rust + [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui) 重写的 aCRF PDF 注释工作台，对应原 Avalonia 版本 [acrf-annotation-tool](https://github.com/fzxbl237/acrf-annotation-tool)。

当前版本：**v0.53**

## 已实现功能

- **PDF 预览**：基于 pdfium 渲染，支持页面跳转、缩放、域标签与 Callout 引导标注定位
- **注释信息表格**：自绘 DataGrid，支持列宽拖拽、行选择、与 PDF 注释双向联动定位
- **注释文本自动补全**：读取随附 `cdisc_setting.db` 的 CDISC 词表，按输入前缀给出候选
- **Spec 导入 / 导出**：读取和写出 Excel `.xlsx` 注释文件
- **停靠布局**：注释信息与 PDF 预览面板支持分隔条拖拽、标题拖拽停靠（左/右/上/下）、浮动为独立窗口，布局持久化到 `%APPDATA%\AcrfAnnotationTool\settings.json`
- **自动更新**：接入 GitHub Releases，支持启动静默检查、版本对比与更新日志查看、SHA-256 校验、后台下载进度、一键热替换重启及跳过指定版本

## 构建与运行

环境要求：Windows x64、Rust（edition 2024 工具链）。

```bash
cargo build --release
./target/release/acrf-annotation-tool-gpui.exe
```

运行时依赖 `resources/` 目录（`pdfium.dll`、`cdisc_setting.db`、字体等），`build.rs` 会把图标资源编入 exe。

## 目录结构

```
assets/           应用图标与 logo 方案（assets/logos/）
resources/        运行时资源：pdfium.dll、cdisc_setting.db、字体
src/
  main.rs         应用入口
  settings.rs     本地设置读写
  dock.rs         停靠布局状态、几何计算与设置持久化
  model.rs        数据模型
  ui/             工作台界面：主界面、停靠宿主、PDF 预览、项目列表、更新弹窗等
  datagrid/       自绘表格：状态、列定义、输入、命令、弹窗与渲染
  engine/         PDF / Excel / CRF 抽取 / 自动补全 / 项目存储 / 自动更新
```

## 发版说明

1. 更新 `Cargo.toml` 中的 `version`（例如 `0.54`），并同步更新 `Cargo.lock`。
2. 提交并推送对应 tag：

```bash
git tag v0.54
git push origin main v0.54
```

GitHub Actions（`.github/workflows/release.yml`）会自动校验版本号一致性、运行测试、编译 Release 包，并打包上传 `aCRF-Annotation-Tool-win-x64.zip` 与 `SHA256SUMS.txt` 到 GitHub Releases。

## 许可

与原项目保持一致，未另行声明前保留所有权利。
