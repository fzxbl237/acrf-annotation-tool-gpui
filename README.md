# aCRF 注释工具 · GPUI 版

使用 Rust + [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui) 重写的 aCRF PDF 注释工作台，对应原 Avalonia 版本 [acrf-annotation-tool](https://github.com/fzxbl237/acrf-annotation-tool)。

当前版本：**v0.0.1**（开发中，功能逐步对齐 Avalonia 版）

## 已实现功能

- **PDF 预览**：基于 pdfium 渲染，支持页面跳转、缩放、域标签与 Callout 引导标注定位
- **注释信息表格**：自绘 DataGrid，支持列宽拖拽、行选择、与 PDF 注释双向联动定位
- **注释文本自动补全**：读取随附 `cdisc_setting.db` 的 CDISC 词表，按输入前缀给出候选
- **Spec 导入 / 导出**：读取和写出 Excel `.xlsx` 注释文件
- **停靠布局**：注释信息与 PDF 预览面板支持分隔条拖拽、标题拖拽停靠（左/右/上/下）、浮动为独立窗口，布局持久化到 `%APPDATA%\AcrfAnnotationTool\settings.json`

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
  ui.rs           工作台界面、停靠栏与交互
  dock.rs         停靠布局状态、几何计算与设置持久化
  model.rs        数据模型
  datagrid/       自绘表格：布局、渲染、事件
  engine/         PDF / Excel / CRF 抽取 / 自动补全 / 项目存储
```

## 许可

与原项目保持一致，未另行声明前保留所有权利。
