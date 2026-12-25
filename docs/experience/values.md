# 各端共用的数值

[`values.json`](values.json) 是 [`README.md`](README.md) 第 10 节全部数值的唯一出处（V0）：深色和浅色的颜色、鼠标和触控的尺寸、间距、圆角、字号、动画时长和曲线，还有页面怎么跟着封面变色。各端的代码由 [`tools/values/generate.mjs`](../../tools/values/generate.mjs) 从它生成，不手抄。

文件分两半：

- `kit`：照搬界面库 `creeperux-gui` 的值，`token` 写着它在 `tokens.json` 里的位置。界面库升级后值变了，生成工具会报错：要么在这里跟着改，要么移到 `sonus` 并写明理由。
- `sonus`：Sonus 自己加的和改的。`why` 写为什么和界面库不一样。

名字和第 10 节的表一致。`use` 写用在哪里，会成为生成代码里的注释。半透明的颜色写成 `{ "color": "#EFEBE5", "opacity": 0.07 }`，各端按自己的写法换算；另一个颜色的别名写 `"as": "text"`。

## 改一个数值

1. 先改 `README.md` 第 10 节，再改 `values.json`。
2. 运行 `node tools/values/generate.mjs`。
3. 把 `values.json` 和它写出的文件一起提交。生成的文件不要手改：CI（`web.yml`）用 `--check` 核对，不一致就失败。

## 各端拿到什么

| 端 | 文件 | 内容 |
|---|---|---|
| Windows | `src/Sonus/Values.xaml`、`src/Sonus/Controls/SonusValues.g.cs` | 资源字典（深色和浅色）；代码里用的类 `SonusValues`。鼠标的尺寸 |
| 安卓 | `android/app/…/ui/theme/SonusValues.kt` | `SonusValues`。手机和平板的尺寸 |
| 网页 | `web/src/values.css`、`web/src/values.js` | `--sonus-*` 变量，跟随主题、系统和触控；界面库的值写成对 `--cx-*` 的引用，高对比度、打印和减少动画照常有效。`values.js` 只有 CSS 给不了的 |
| macOS、iOS | `apple/Sources/SonusCore/SonusValues.swift` | `SonusValues`，纯数字，由 `Brand` 做成颜色。鼠标、手机、平板的尺寸都有 |

网页、Windows、安卓和 macOS 都在用（2026-12-25），代码里不再手抄这些值；只有安卓启动画面的底色（`colors.xml`）还是手写的，由 `compare.mjs` 核对。

## 还差多少

`node tools/values/compare.mjs` 读各端代码里现在写着的值，列出和 `values.json` 不同的每一处，以及文件里没有的颜色；加 `--client=mac` 只看一个端，加 `--all` 连相同的也列出。换成生成的值以后，把它里面对应的那几行删掉。
