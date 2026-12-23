# Nia 桌面端配色指南与检查记录

## 先做一套自己的配色

1. 打开 **设置 → 外观 → 自定义配色** 或 **设置 → 主题 → 自定义配色**。独立调色窗口以当前浅色、深色两套配色为起点。要用指定主题起步，选该行的 **⋯ → 自定义配色**。只有一种外观的主题只编辑该模式。重复打开会回到同一个调色窗口。
2. 把调色窗口移到主窗口旁边。主窗口可以正常切到会话、文件、终端或设置，调色窗口保持原来的明暗，方便读清控件。切换浅深模式会保留两套草稿，并暂时让主窗口显示正在编辑的模式。
3. 先定窗口、框架底色、卡片和浮层，再调文字层级、强调色、状态、代码和终端。选中一项，点色块、拖动 RGB 滑杆，或输入 `#RRGGBB` / `#RRGGBBAA`。末两位是透明度，00 全透明，FF 不透明。滑杆和色块保留已有透明度。重置此色只还原当前项。
4. **在主窗口实时预览** 默认开启。关闭开关可对照原配色，重新打开会继续预览草稿。色值不完整时保留上次有效预览，禁止保存。色块和输入框保留原值，上方显示校正后的正文对比度、校正项数和选中的校正值。毛玻璃、壁纸和系统透明度设置继续在主窗口生效。
5. **取消**、Esc 或关闭调色窗口会撤掉预览，恢复主窗口的真实主题选择。预览不写入主题库，期间其他来源更新的主题也不会丢失。
6. 填写名称后点 **保存并应用**。新主题会出现在「你的」，直接用于它包含的模式，原主题保留。名称最多 80 个字符。如果停在与打开时不同的模式，保存时会固定为该模式，界面会提示。回到打开时的模式保存，可以保留跟随系统。
7. 已设置固定强调色时，编辑其他颜色会保留固定色。改动强调色会临时停用固定色，保存后改为「主题默认」。重置改过的强调色或取消即可保留原设置。

例如深色可以先试窗口 `#102032`、框架底色 `#13293C`、卡片 `#1A3348`、浮层 `#27465D`、强调色 `#54D6C4`、终端背景 `#0D1A29`，其余沿用底稿。浅色可试窗口 `#FFF3DE`、卡片 `#FFFBF3`、正文 `#392E29`、强调色 `#067A73`。建议让同一模式内的主表面亮度相近，避免一种正文无法同时在多种背景上读清。

## 哪些值决定什么

一个主题包含 `light`、`dark` 中至少一套。每套最多 40 个颜色值。通过工具创建时，9 个必填单色加上 12 个语法色就够了，其余可省略。完整 JSON 示例和 API 见 [themes.md](themes.md)。

| 参数 | 必填 | 影响的界面与派生规则 |
| --- | --- | --- |
| `background` | 是 | 窗口实体色 `$nia.window`、玻璃染色、固定 Diff 表头、主按钮文字。玻璃底色通常按深色 80%、浅色 72% 取透明度 |
| `shell` | 否 | 菜单玻璃、深色输入区玻璃、部分凹面和遮罩的基色，参与文字对比度。缺省用窗口色。侧栏本身使用正文色的淡覆盖层 |
| `card` | 否 | 不透明输入区、菜单、浅色字段和选中项的基色，也是代码的对比背景。缺省用窗口色 |
| `raised` | 是 | 决定浮层与卡片分离程度。菜单由卡片向它混合，深色 34%、浅色 2%。深色实体输入区混合 18%。对浅色界面的影响较小 |
| `text` | 是 | `$text.primary`、主按钮底色、边框、悬停、按下、选中、禁用态和终端前景的来源 |
| `muted` | 是 | `$text.secondary`，辅助说明、标题栏图标、引用和元信息 |
| `faint` | 是 | `$text.tertiary`，时间、弱化标签、等待态和草稿 PR |
| `accent` | 是 | `$accent`，强调按钮、选区、焦点框、插入点、开关、部分链接、合并与重命名。普通主按钮默认取正文色 |
| `success` | 是 | 完成、通过、已批准、Git 新增、Diff 加行 |
| `warning` | 是 | 待审批、限制、唤醒、进行中检查、Git 修改 |
| `danger` | 是 | 错误、失败、危险操作、冲突、删除和 Diff 减行 |
| `terminal` | 否 | 自定义主题的终端面板、登录终端背景和终端选区底色。主题库保存时缺省用窗口色 |
| `syntax` | 是 | 12 项。代码、Markdown 和部分 Diff 语义共用，顺序见下 |
| `ansi` | 否 | 16 项。终端、信息提示和图表色。浅色图表取普通组，深色取亮色组 |

### 语法色顺序

下表按 Luau 的 1 起始序号列出，JSON 数组下标减一。实际使用 `$nia.syntax.*`。

| 序号 | 名称 | 用途 |
| --- | --- | --- |
| 1 | comment | 注释、裸 URL |
| 2 | keyword | 关键字、标题、Diff 块标题、宏、运算符 |
| 3 | string | 字符串 |
| 4 | number | 数字、常量、Markdown 加粗 |
| 5 | type | 类型 |
| 6 | function | 函数、链接、标签名 label |
| 7 | property | 对象属性 |
| 8 | variable | 变量、Markdown 强调 |
| 9 | punctuation | 标点 |
| 10 | tag | 标记语言的标签 |
| 11 | attribute | 标签属性、转义、正则 |
| 12 | invalid | 主题库要求保留，当前 zgx 未给它单独的高亮 token |

ANSI 1–8 依次为黑、红、绿、黄、蓝、品红、青、白，9–16 为对应亮色。终端 token 是 `$terminal.ansi.0` 到 `$terminal.ansi.15`。信息色取蓝或亮蓝，图表后续色取青、黄、红、品红、绿、蓝。通过原生配色创建时，省略 ANSI 会由 `faint/danger/success/warning/accent/keyword/type/text` 生成，亮色组首项换成 `muted`。直接运行没有 ANSI 的模板则可能沿用宿主终端色。

### 为什么输入值和最终颜色不同

[ds/palettes.luau](../ui/ds/palettes.luau) 的 `tokens` 计算并记录校正，Rust [catalog.rs](../../../crates/theme/src/catalog.rs) 的 `legibility` 用于工具报告。正文、次要文字和语义文字以 4.5∶1 为目标，弱化文字以 3∶1 为目标，检查窗口、框架、卡片和不透明菜单。强调色与状态填充对窗口的目标为 3∶1。代码在窗口、卡片上检查，注释与标点的目标为 3∶1，其余已映射语法色为 4.5∶1。终端独立检查背景，深色黑与亮黑、浅色白与亮白目标为 3∶1，其余 ANSI 为 4.5∶1。

算法逐步向黑或白靠近，每步 5%。同一输入可能产生填充、文字、图表等多项校正。校正数按派生角色计，选中项提示展示其匹配的首个校正。原始值仍会保存。极端混合背景、透明叠加或壁纸下未必能满足所有目标，建议再看一次实际窗口。

## 维护者应该改哪一层

- **添加个人主题** 用编辑器或 `get_theme` → `create_theme` → `use_theme`。仅 `update_theme` 可以原位更新已有个人主题，传入的模式会整套替换。主题库和选择分别保存在设备数据目录内的 `theme-library.json` 和 `theme-choice.json`。
- **添加内置主题** 看 [builtins.rs](../../../crates/theme/src/builtins.rs) 与 [catalog.rs](../../../crates/theme/src/catalog.rs)。桌面桥 [themes.rs](../src/themes.rs) 发布 `themes.library`。每个模式优先使用用户选择，其次是当前模板的 [theme.luau](../ui/theme.luau)，最后回退到 Nia。桌面运行时由 `palettes.wear` 重新注册 `theme-light` 和 `theme-dark`。
- **编辑器与实时预览** 由 [原生窗口](../src/themes/editor.rs) 托管 [独立入口](../ui/theme_editor.luau) 和 [调色控件](../ui/screens/themes/editor.luau)。当前配色通过主窗口的 `themes.preview` 临时覆盖当前模式。主窗口的 [appearance](../ui/screens/shell/appearance.luau) 负责切换模式与恢复，窗口关闭后清空预览。
- **修改 Nia 默认外观** 看 [浅色 JSONC](../ui/ds/themes/nia-light.json)、[深色 JSONC](../ui/ds/themes/nia-dark.json) 和 [内置色板](../../../crates/theme/src/builtins.rs)。默认主题有单独打磨的半透明样式。调色器从默认主题生成的配色带 `inheritNia: true`，只覆盖相对基础色板发生变化的派生值。未动的颜色继续用 JSONC，改一处强调色不会重绘整套灰阶。桌面测试核对窗口、正文、强调色，以及原样保存前后的语义色。
- **改变所有自定义主题的映射** 改 `ds/palettes.luau` 的 `tokens`，对比度改动同步 Rust。新增颜色字段还要核对主题目录解析、存储、MCP 工具、模板与调色器。不要手改生成的 [palette.luau](../ui/ds/palette.luau)，基础色阶由 [palette.py](../tools/palette.py) 生成。
- **调整具体组件** 在 [ds/tokens.luau](../ui/ds/tokens.luau) 用语义色声明 token，并检查 [nia-v2 的覆盖文件](../ui/templates/nia-v2/ds/tokens.luau)。组件写 `color = "$nia.tone.warning.ink"`，主题引用写 `"{warning}"`，半透明覆盖层用 `"alpha({warning}, 0.14)"`。状态色通常成组提供 `ink`（字色）、`wash`（底色）、`edge`（边线）。字体、字号、行高、间距、圆角和阴影对应 `$font.*`、`$space.*`、`$radius.*`、`$shadow.*`，不属于个人配色数据。
- **排查覆盖** 看 [look.luau](../ui/ds/look.luau) 的强调色、全局强调和字体叠加，以及 [material.luau](../ui/ds/material.luau) 的实体与玻璃切换。自定义模板可替换整套页面或 token，需另行验证。

## 配色检查结果

[逐文件行号索引](theme-color-index.md) 覆盖桌面及移动端，附可重复运行的脚本。行号以本次修改后的源码为准。此处按用途判断，不把所有字面量都当成缺陷。

### 本次已修正的桌面问题

| 位置 | 之前的现象 | 处理 |
| --- | --- | --- |
| [ds/palettes](../ui/ds/palettes.luau)、[终端](../ui/screens/panel/terminal.luau)、[登录终端](../ui/screens/settings/sign_in_terminal.luau) | terminal 被 card 覆盖，终端本身透明 | 同时设置面板及终端色，针对独立背景校正文字、光标、ANSI |
| [ds/palettes](../ui/ds/palettes.luau) | 浅色不透明模式覆盖 muted、faint，Diff 固定表头及 woke 沿用原主题 | 提供实体文字、表头和唤醒状态映射 |
| [主题页状态](../ui/screens/themes/state.luau) | 缩略图缓存只比较窗口、正文、强调色和语法数组 | 和实际窗口共用完整色板签名 |
| [badge](../ui/ds/badge.luau)、[text_area](../ui/ds/text_area.luau) | 实心徽章、提交信息超限标记直接用固定色阶 | 使用对应语义色。当前 zgx 在切换主题时会重新解析高亮 |
| [composer_context](../ui/ds/composer_context.luau)、[composer_cargo](../ui/ds/composer_cargo.luau) | 模式轨道、图片上传环直接写白色透明值 | 轨道跟随次级控件，环底色按缩略图前景派生 |
| [内置浏览器](../ui/screens/panel/browser.luau)、[页内查找](../ui/screens/panel/find_script.luau) | 匹配底色固定紫色，脚本只初始化一次；标注缺少两级文字色 | 切换主题后重读匹配色。网页标注及已保留的标记同步更新文字、强调色和主题阴影 |
| [图表测试夹具](../ui/chart_fixture.luau) | 引用了未声明的 `$bg` | 改用 `$nia.window` |

### 仍需区分的固定值和覆盖范围

- **可以继续统一**。`ds/mermaid`、`ds/visual_ink` 和 `src/mermaid.rs` 有缺值回退。自定义 `Badge.color` 配合实心样式时仍由调用方保证前景对比度。固定强调色的前景、悬停和按下色已与主题共用计算方法。
- **未独立开放的设计参数**。消息标签背景和图标井在两份 tokens 文件中按深浅选黑白。推理档位 `nia.effort.*`、拖放遮罩、开关圆钮、深色输入框与复选框覆盖层、阴影、高光、Windows 关闭按钮以及预设强调色等仍来自基础主题或设计系统。浅色 `nia.solid.secondary/tertiary` 的两条静态 unknown-token 提示源于条件声明，浅色 JSON 和动态映射实际提供了这两个值。
- **身份、内容和平台色**。avatar、tile、badge 的自选标签点和 project_editor 用色阶表达身份，title_bar 模拟系统红黄绿灯，调色器色阶本身也是输入数据。updates 的 SVG 蒙版和黑色标志配白底，intro 和 decode 有独立美术色及预热图层。effects、status 和 decode 部分向量是亮度系数或几何量。纯透明占位没有色相，保留。宿主 [host_bar.rs](../src/plugins/host_bar.rs) 的安全提示独立于模板，避免被模板颜色隐藏。
- **独立移动色板**。Android 使用 [Theme.kt](../../android/app/src/main/java/sh/nia/android/design/Theme.kt)、[Palette.kt](../../android/app/src/main/java/sh/nia/android/design/Palette.kt)，iOS 使用 [Palette.swift](../../ios/Nia/Design/Palette.swift)，移动 Rust 还有终端和图表色表。Android 的账户用量橙色、状态色、语音警告与结束色，iOS 的会话滑动操作色、状态动画色，以及两端的发送图标前景和终端底色存在分散定义。图片遮罩、二维码白底、品牌和透明蒙版应单独判断。这些位置已列入索引，未移植桌面主题选择。
- **扫描边界**。索引是静态候选，配合 `zgx lint`、源码追踪和定向运行验证。未穷举外部模板、图片与着色器的最终像素、所有交互组合或平台资源，不能由命中数推断违规数。运行 `ZGX_DESIGN_LINT=error scripts/dev.sh ui 'theme editor'` 可复查调色器。
