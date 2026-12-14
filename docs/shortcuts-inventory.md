# Nia 快捷键全量清单（重构前的现状）

> 这是一份**事实清单**，不是方案。方案在 `shortcuts-design.md`。
> 盘点时间：2026-12-07，分支 `refactor/contextual-keyboard-shortcuts`。
> 范围：`apps/zgx/ui`（Luau 界面）+ `apps/zgx/src`（Rust 宿主）+ zgx 框架（`crates/zgx`、`crates/zgx-desktop`、`crates/zgx-script`）。

> **状态（2026-12-07 更新）**：方案的阶段 0 与阶段 1 已落地，本文档描述的
> 若干现状因此已经过时——`screens/shell/keys.luau` 已删除，被
> `screens/shell/keymap.luau` 的 `RULES` 取代（§P1 解决）；三条
> `panel.zoom_*` 进了规则表，可重绑定、也出现在 Settings 里（§P3 部分解决）；
> `when` 求值器、上下文状态与上下文都已接上（§P4 解决）：面板开合、
> 面板/文件/终端/浏览器的焦点、composer 的焦点、输入型焦点（`editableFocus`）、
> 草稿是否为空、模型选择器是否开着、回合是否在跑、平台。
> 默认规则里带 `when` 的有三条：`shell.find`（`!browserFocus`，让浏览器页拿走
> `⌘F` 做页内查找）、`panel.focus_address`（`browserFocus`，浏览器页有键盘时
> `⌘L` 打开地址、否则切面板）、`panel.new_tab`（`panelFocus`，面板有键盘时
> `⌘T` 在面板里新开一个同类 tab、否则是浏览器的 `⌘T`）。其余规则的键值与
> 行为与文中完全一致。其余问题（§P2 菜单栏一键一命令、§P5 裸字母键、
> §P6/P7）保持原状。

---

## 0. 一句话现状

Nia 的快捷键**没有统一的注册表**。同一把键散落在三个互不相通的通道里，
全局那部分又靠**原生菜单栏**分发——所以「全局唯一」「可重绑定」「随上下文变化」
这三件事目前都做不到。

---

## 1. 三条分发通道

理解现状必须先分清这三条，它们互不知情。

### 通道 A：原生菜单栏 → 窗口根节点 keymap（全局）

```
Luau: ui.command { id, title, menu, key, run }
  → zgx-script: Command { id, title, menu, key, separator }
  → Nia: apps/zgx/src/menu_bar.rs  Bar::of() 组装成 AppMenu
  → zgx-desktop: WindowFactory::set_menus()  ← 全应用唯一，替换式
  → macOS: muda → NSMenuItem.keyEquivalent  ← 系统在按键前就吃掉它
     其他平台: zgx 自己画菜单栏
  → 同一份 menus 又被 app_menu::keymap() 变成 zgx Keymap 绑在窗口 root
     （focus-first 分发：焦点里的 widget 先吃，没人吃才到 root）
```

要点：

- **命令就是菜单项**。`menu_bar.rs` 的注释写得很直白：*"A shortcut reaches the app
  only that way … this bar **is** the app's keyboard"*。
- **一个键全局只能属于一条命令**。`Bar::of` → `Menus::claim` 会拒收重复的
  accelerator；zgx-desktop 更是**整条 bar 拒收**（`AppMenuError`），Nia 自己
  又实现了一遍「逐项拒收」兜底（`menu_bar.rs`）。
- **`key` 可以是函数**（`keys.key(id)`），所以重绑定能实时生效——这是
  `apps/zgx/zgx-asks/runtime-command-keys/ASK.md` 里那个 ask 的落地。
- **`reserved`**：命令上带 `reserved = true` 时，它的键会从原生 view
  （WebView / 终端）手里抢过来（`set_reserved_shortcuts`）。

### 通道 B：组件自己的 `on_key`（局部，焦点优先）

`ds/` 和 `screens/` 里散落着几十个 `on_key` / `capture_keys` / `ui.modifiers` 处理器。
它们**不经过菜单栏**，但因为 zgx 的分发是 focus-first，焦点在组件里时组件先拿到键。

代价是：**同一个键在不同组件里各写一遍**，`cmd+/`、`cmd+f`、`cmd+w`、
`ctrl+tab`、`cmd+0` 都出现了 2～3 份互相冲突的实现，且**没有一个统一的地方能改键**。

### 通道 C：宿主原生热键

`appshots` 的 `ctrl+alt+space`（`screens/chat/appshots.luau:31`），是宿主注册的系统级
全局热键，别的 app 在前台也生效。不是菜单命令，所以在 Settings → Shortcuts 里
单独列了一节。

---

## 2. 全量清单

### 2.1 全局命令（通道 A，35 条）

`screens/shell/keys.luau` 的 `LIST` 是**唯一一张手写表**，共 **32 行**，
由 `screens/shell/init.luau:331-353` 循环生成 `ui.command`。

> `LIST` 里 `shell.dictate` 有行但 shell 不生成它（由 `screens/chat/dictation.luau` 生成）；
> `panel.*` 四条由 `screens/panel/browser.luau` 生成；
> `panel.zoom_*` 三条**不在 `LIST` 里**（硬编码 key）。

| # | 命令 id | 标题 | 默认键 | 菜单 | 声明处 | 在 `LIST` |
|---|---|---|---|---|---|---|
| 1 | `shell.new_chat` | New chat | `cmd+n` | File | `shell/init.luau:335` | ✅ |
| 2 | `shell.new_project` | New project | `cmd+shift+n` | File | 同上 | ✅ |
| 3 | `shell.archive` | Archive session | `cmd+shift+a` | File | 同上 | ✅ |
| 4 | `shell.pin` | Pin or unpin this session | `cmd+shift+p` | File | 同上 | ✅ |
| 5 | `shell.model_picker` | Choose model | `cmd+/` | View | 同上 | ✅ |
| 6 | `shell.toggle_sidebar` | Toggle sidebar | `cmd+b` | View | 同上 | ✅ |
| 7 | `shell.toggle_files` | Toggle panel | `cmd+r` | View | 同上 | ✅ |
| 8 | `shell.toggle_files_tab` | Toggle files | `cmd+e` | View | 同上 | ✅ |
| 9 | `shell.toggle_terminal` | Toggle terminal | `cmd+j` | View | 同上 | ✅ |
| 10 | `shell.next_session` | Next session | `ctrl+tab` | Go | 同上 | ✅ |
| 11 | `shell.previous_session` | Previous session | `ctrl+shift+tab` | Go | 同上 | ✅ |
| 12–20 | `shell.session_1` … `shell.session_9` | Session 1…9 | `cmd+1` … `cmd+9` | Go | 同上 + `:288` | ✅ ×9 |
| 21 | `shell.palette` | Search | `cmd+k` | File | 同上 | ✅ |
| 22 | `shell.check_updates` | Check for Updates… | *(无)* | Application | 同上（后随一条分隔线） | ✅ |
| 23 | `shell.settings` | Settings | `cmd+,` | Application | 同上 | ✅ |
| 24 | `shell.find` | Find | `cmd+f` | Edit | 同上 | ✅ |
| 25 | `shell.dictate` | Hold to dictate | `cmd+d` | Edit | `chat/dictation.luau:173` | ✅ |
| 26 | `shell.close` | Close | `cmd+w` | File | 同上 | ✅ |
| 27 | `shell.reload` | Reload Nia | *(无)* | View | 同上 | ✅ |
| 28 | `shell.reload_interface` | Reload interface | *(无)* | View | 同上 | ✅ |
| 29 | `panel.annotate` | Annotate Element | `cmd+shift+i` | View | `panel/browser.luau:154` | ✅ |
| 30 | `panel.new_browser_tab` | New Browser Tab | `cmd+t` | File | `panel/browser.luau:157` | ✅ |
| 31 | `panel.new_tab` | New Tab | `cmd+t` | File | `panel/init.luau`（`M.new_tab`，`when = "panelFocus"`） | ✅ |
| 32 | `panel.focus_address` | Open Location | `cmd+l` | View | `panel/browser.luau:163` | ✅ |
| 33 | `panel.reload_page` | Reload Page | `cmd+shift+r` | View | `panel/browser.luau:178` | ✅ |
| 34 | `panel.zoom_in` | Zoom In | `cmd+=` | View | `panel/browser.luau:211` | ❌ **硬编码** |
| 35 | `panel.zoom_out` | Zoom Out | `cmd+-` | View | `panel/browser.luau:212` | ❌ **硬编码** |
| 36 | `panel.zoom_reset` | Actual Size | `cmd+0` | View | `panel/browser.luau:213` | ❌ **硬编码** |

**35 条里只有 32 条出现在 Settings → Shortcuts**，三条 zoom 因为 key 是字面量
（`browser.luau:200` `key = key`）而不是 `keys.key(id)` 函数，既**不可重绑定**、
也不在列表里。

### 2.2 窗口级局部绑定（通道 B，焦点在窗口任意处就生效，但不在 Settings 里）

| 位置 | 键 | 行为 | 在 Settings 里？ |
|---|---|---|---|
| `shell/init.luau:492-524` | `Esc` | 停止 agent（`store.escape()`） | ❌ |
| `shell/init.luau:492-524` | `i` | 聚焦 composer（vim insert） | ❌ |
| `shell/init.luau:492-524` | 任意键 | 消掉侧栏的 ⌘1–9 提示 | ❌ |
| `shell/init.luau:440-446` | `Esc` | 退出设置页 | ❌ |
| `shell/sidebar.luau:1052-1090` | `⌘` 单独按住 | 显示 ⌘1–9 跳转提示 | ❌ |
| `panel/init.luau:1654-1692` | `Esc` | 聚焦 panel 的 tab 条 | ❌ |
| `panel/init.luau:1654-1692` | `⌘W` | 关掉 panel 当前 tab | ❌ 与 `shell.close` 撞 |
| `panel/init.luau:1654-1692` | `Ctrl+Tab` / `Ctrl+⇧+Tab` | panel 内切 tab | ❌ 与 `shell.next_session` 撞 |
| `panel/home.luau:55-75` | `B` `F` `T` `S` `K` | 打开 Browser / File / Terminal / Side chat / Fork | ❌ 裸字母 |
| `ds/files_pane.luau:63,324` | `⌘⇧E` | 折叠/展开文件树 | ❌ |
| `chat/session.luau:227-233` | `Esc` | 停止 agent | ❌ 与 shell 的 Esc 重复 |
| `chat/dictation.luau:160-171` | 松开 `⌘D` 的修饰键 | 结束听写 | ❌ |
| `chat/dictation.luau:183-191` | 按住 `Enter` / `Space` | 开始听写 | ❌ |
| `chat/dictation.luau:221-234` | `⌘D` | composer 里吞掉最后一个键 | ❌ |
| `ds/shortcut_recorder.luau:162-181` | 任意键 | 录制快捷键时全吞 | ❌ |
| `settings/appshots.luau:121-135` | 任意键 / `Esc` | 录制 Appshot 热键 | ❌ |
| `chat/appshots.luau:31` | `Ctrl+Alt+Space` | 截取前台窗口 | ✅ 单独一节 |

### 2.3 组件级绑定（通道 B，在焦点组件内生效）

| 组件 | 键 | 行为 |
|---|---|---|
| `ds/command_palette.luau:1363-1420` | `↑↓` `Ctrl+N/J` `Ctrl+P/K` `⌘↑↓` `PgUp/PgDn` `Enter` `⇧Enter` `Tab` `⇧Tab` `→` `←` | 命令面板导航 |
| `ds/dropdown.luau:1273-1296` | `↑↓` `Enter` `Esc` `Tab` | 下拉 |
| `ds/context_menu.luau:422,453` | 字母首字母跳转、`Esc` | 右键菜单 |
| `ds/tab_strip.luau:90-107` | `←→` `Home` `End` | tab 条 |
| `ds/composer_mentions.luau:371-403` | `Tab/⇧Tab` `↑↓` `Enter` `Esc` | @ 提及选择器 |
| `ds/composer.luau:2203-2280` | `Enter` 发送（可改成 `⌘Enter`） `⇧Enter` 换行 `⌘Enter` 队列 `1-9` 回答问题 `Esc` 停止 | composer |
| `ds/code_editor.luau:2354-2441` | `⌘C` `⌘A` `⌘↑↓` `⌘L` `⌘Z` `⌘X` `⌘/` `⌘⇧K` `⌘[` `⌘]` `⌘Enter` `⌥↑↓` `Tab` `Enter` `PgUp/PgDn` | 编辑器正文 |
| `ds/code_editor.luau:2443-2468` | `⌘F` `⌘G` `Ctrl+G` `⌘S` `⌥Z` `Esc` | 编辑器框架（查找/保存） |
| `ds/code_editor.luau:2333-2352` | `⌘⌥[` `⌘⌥]` `⇧⌘⌥[` `⇧⌘⌥]` | 折叠/展开 |
| `ds/file_tree.luau:1818-1905` | `↑↓` `PgUp/PgDn` `Home/End` `→←`（`⌥` 深开） `⌘Enter` `Enter/Space` `F2` `⌘⌫` `⌘A` `⌘⌥C` `Esc` 字母首字母 | 文件树 |
| `ds/file_tree.luau:3070-3078` | `/` `⌘F` | 打开树的过滤框 |
| `ds/file_viewer.luau:536-566` | `⌘=` `⌘-` `⌘0` `⌘1` | 图片缩放 |
| `ds/lightbox.luau:855-876` | `←→` `⌘=` `⌘-` `⌘0` `⌘1` `⌘C` `Esc` `Space` | 灯箱 |
| `ds/markdown.luau:1509` | `Enter`/`Space` | 激活链接 |
| `ds/mermaid.luau:348` | `Enter`/`Space` | 激活图节点 |
| `ds/dialog.luau:249-253` | `Enter` | 确认 |
| `ds/emoji_picker.luau:465-470` | `Enter` | 选中 |
| `ds/private_text.luau:167-172` | `Enter`/`Space` | 显示明文 |
| `ds/date_picker.luau:287-295` | 方向键 `Enter` `Esc` | 日期选择 |
| `ds/sidebar.luau:1417-1424,3609` | `Enter` `Esc` | 重命名 |
| `ds/sidebar.luau:5062-5070` | `⌥↑` `⌥↓` | 分组排序 |
| `ds/panel_home.luau:131-138` | `Enter`/`Space` | 激活 tile |
| `ds/*.luau`（picker/switch/checkbox/select/segmented/slider/stepper…） | `Space`/`Enter`/方向键 | 通用控件 |
| `settings/search.luau:315-332` | `↑↓` `Enter` | 设置搜索 |
| `settings/rename_row.luau:94` | `Enter` `Esc` | 重命名 |
| `chat/find.luau:245-260` | `Enter/⇧Enter` `↑↓` `Esc` | 会话内查找 |
| `panel/browser.luau:988-1010` | `Enter` `Esc` | 地址栏 |
| `panel/browser.luau:1450-1460` | `Enter/⇧Enter` `Esc` | 页内查找 |
| `panel/browser.luau:1690-1695` | `Esc` | 关掉页面错误 |
| `shell/page.luau:1313-1320` | `←→`（`⇧` 粗调） | 分隔条拖动 |
| `chat/lane_tab.luau:1372` | — | lane transcript |

### 2.4 纯展示的快捷键标签（写死在文案/tooltip 里，改键不会跟着变）

这些是**重构时最容易漏掉**的：它们向用户宣称了一个键，改了实际绑定却不改文案。

| 位置 | 宣称的键 |
|---|---|
| `ds/editor_menu.luau:66,73,80,87` | `⌘X` `⌘C` `⌘V` `⌘A` |
| `ds/selection_menu.luau:84,92` | `⌘C` `⌘A` |
| `ds/file_tree.luau:1660,1666,1689,1696,1703,1706,1732` | `⌘Enter` `⌥⌘R` `⌥⌘C` `⌥⇧⌘C` `⌥→` `⌥←` `⌘⌫` |
| `ds/code_editor.luau:3417-3519`（15 处） | `⌘X/C/V/A/F` `Ctrl+G` `⌘/` `⌥↑` `⌥↓` `⇧⌥↓` `⌥⌘[` `⌥⌘]` `⇧⌥⌘[` `⇧⌥⌘]` `⌥Z` |
| `ds/file_viewer.luau:1192,1204,1278-1324,1438-1468` | 缩放/复制等 |
| `ds/lightbox.luau:977,982,1007,1011,1064` | `⌘=` `⌘-` `⌘0` `⌘1` |
| `panel/browser.luau:838,841,844,848` | `⌘=` `⌘-` `⌘0` `⌘F` |
| `panel/init.luau:940` | `⌘W` |
| `shell/palette.luau:427-525` | `⌘N` `⌘⇧N` `⌘B` `⌘⇧A` `⌘,`（命令面板里列出命令时带的键） |
| `shell/sidebar.luau:1385` | `⌘⇧P` |
| `ds/composer_dock.luau:893` `ds/comment.luau:249` `ds/files_pane.luau:297` `ds/file_viewer.luau:1196` `ds/lightbox.luau:982` `ds/sidebar.luau:2281,2295` `ds/session_row.luau:334` `ds/kbd.luau:8` `ds/search_field.luau:6` `ds/context_menu.luau:35` `ds/split_button.luau:8` `shell/title_bar.luau:152` `settings/files.luau:62` `settings/browser.luau:155` `settings/prefs.luau:164` | 各种提示 |

### 2.5 模板与 demo 里的副本（不影响运行时，但要一起改）

| 位置 | 说明 |
|---|---|
| `ui/templates/nia-v2/screens/shell/init.luau:311` | 模板里 shell 的**另一份拷贝**，同样从 `@app/screens/shell/keys` 读 `LIST` |
| `ui/demos/files.luau:41` | demo 的 `files.tree` 用 `⌘⇧E`，正式 app 里这个键是 `ds/files_pane.luau` 的 `on_key` |
| `ui/demos/command_palette.luau:313` | demo 的命令 |
| `ui/demos/files_snapshot.luau` | 上面这些的冻结快照 |

---

## 3. 现存问题（为什么「不好扩展」）

### P1 两张表，同一份真相

`keys.LIST` 是**手写**的，而 `ui.command` 是**代码生成的**。
两者靠 id 对齐，但没有任何机制保证它们不漂移：

- 插件作者加一条命令 → 不会出现在 Settings 里（可以接受）。
- Nia 自己加一条命令 → **必须手改 `LIST`**，忘了就静默丢失。
- `keys.LIST` 里 `shell.dictate` 有行但 shell 不生成它；`panel.zoom_*` 是命令但 `LIST` 里没有。

### P2 一把键全局只能属于一条命令

`menu_bar.rs` 的 `Menus::claim` 和 zgx-desktop 的 `set_menus` 都要求 accelerator 唯一。
后果：

- 无法做「全局 `⌘F` 找会话 / 编辑器里 `⌘F` 找文件」——**这正是 t3code 做的事**。
- 想做就必须靠 `reserved` 抢，而 `reserved` 只能表达「焦点在原生 view 里时不抢」，
  表达不了「焦点在编辑器里时换成另一条命令」。
- `shell.find`(`⌘F`) 和 `shell.dictate`(`⌘D`) **没有** `reserved`，
  所以聚焦的终端会先吃掉它们。

### P3 键的显示和键的实际绑定是两套东西

§2.4 那几十处写死的文案，加上 `keys.key(id)` 只对 `LIST` 里的 32 条生效、
`panel.zoom_*` 硬编码——重绑定改不动的部分占了一小半。

### P4 没有「当前上下文」的概念

Nia 不知道「焦点在哪儿」这件事对快捷键意味着什么。
T3 Code 有 `terminalFocus` / `composerFocus` / `editableFocus` / `previewFocus` /
`modelPickerOpen` 这类**上下文键**，用布尔表达式写在每条绑定上。
Nia 现在只有 `reserved`（一个布尔开关，语义是「原生 view 让路」）。

### P5 裸字母键

`panel/home.luau` 的 `B` `F` `T` `S` `K`、shell 根的 `i`、composer 的 `1-9`
都是裸键。`menu_bar.rs` 的 `modified()` 会拒收裸键的命令（`Why::NoModifier`），
所以这些键**没法进菜单栏，也就永远不能被重绑定**。

### P6 插件的键只能被抢，不能共存

`apps/zgx/zgx-asks/plugin-shortcut-dropped/ASK.md`：插件命令的键和 app 撞了，
键被悄悄摘掉，插件作者不知道。zgx 侧还有 `runtime-command-keys`、
`bare-modifier-keys` 两个相关 ask。

---

### P7 必须靠「上下文」才能解决的冲突（按键排序）

这是重构的真正动机：下面每一行都是**同一个键、两个主人**，
今天靠「谁先拿到焦点谁赢」或者「硬编码优先级」糊过去。

| 键 | 主人 A（全局） | 主人 B（局部） | 现状 |
|---|---|---|---|
| `⌘F` | `shell.find`（聊天查找） | 代码编辑器 `:2448`、文件树 `:3071` | 编辑器用 `on_key` 抢；**原生菜单仍会把 `⌘F` 派给 `shell.find`** |
| `⌘/` | `shell.model_picker` | 代码编辑器「切换注释」`:2403` | 同上；只读编辑器才让路 |
| `⌘W` | `shell.close`（关窗口/会话/panel tab） | panel 关当前 tab `:1672` | panel 的 `on_key` 先抢 |
| `⌃Tab` `⌃⇧Tab` | `shell.next_session` / `previous_session` | panel 内切 tab `:1679` | 同上 |
| `⌘0` | `panel.zoom_reset`（面板缩放） | 文件查看器 `:560-566`、灯箱 `:865` | 三处各写一遍 |
| `⌘1` | `shell.session_1`（第 1 个会话） | 文件查看器/灯箱的「实际大小」`:867` | **直接撞** |
| `⌘=` `⌘-` | `panel.zoom_in/out` | 文件查看器、灯箱 | 三处各写一遍 |
| `⌘⇧E` | —— | `ds/files_pane.luau:324`（折叠文件树） | **不在 `keys.LIST`，Settings 里改不了** |
| `Esc` | —— | 25+ 处（对话框、下拉、右键菜单、编辑器、树、浏览器、composer、会话…） | 各写一遍，谁先拿到焦点谁处理 |
| `Enter` | —— | composer、编辑器、对话框、面板、调色板、文件树、日期选择器… | 同上 |
| `Space` | —— | 所有开关/勾选/列表行/面板磁贴 | 同上 |
| `Tab` `⇧Tab` | —— | 命令面板、菜单、下拉、提及选择器、编辑器缩进 | 同上 |
| `↑↓←→` | —— | tab 条、调色板、菜单、下拉、文件树、日期选择器、滑块、步进器、面板分栏 | 同上 |
| 裸字母 | —— | shell 根的 `i`；panel 首页的 `B F T S K` | **永远不能重绑定**（`menu_bar.rs` 拒收裸键） |
| 数字 `1-9` | —— | composer 回答问题 | 同上 |

**最要紧的三条**：`⌘1`（会话 vs 图片实际大小）、
`⌘⇧E`（文件树折叠，隐形且不可改）、
以及 `Esc`/`Enter`/`Space` 这一大片——它们今天**每一处都是硬编码**，
既进不了 Settings，也进不了任何统一的规则表。

---

## 4. 重构要决的点（交给人拍板）

下面这些是清单里**只能由人决定**的部分，我列出选项，不预设答案。

### 4.1 命令表：合并还是拆开？

- **A. 一张表**：所有命令（含 `panel.zoom_*`、插件命令）都进同一张注册表，
  Settings 页面从它生成。消除 P1。
- **B. 表 + 上下文变体**：每条命令可以有 N 个「上下文变体」，
  每个变体有自己的键和自己的 `when`（t3code 的做法）。

### 4.2 分发：留在原生菜单栏，还是搬进 zgx？

- **A. 留在菜单栏**（现状）：改动最小，但一把键只能一条命令，做不了上下文。
- **B. 搬进 zgx 自己的 keymap**：zgx **已经**有全套机制
  （`Keymap` / `KeyBinding::when` / `ContextPredicate` / 作用域绑定 / focus-first 分发），
  但**没有暴露给 Luau**（`zgx-script` 只暴露了 `capture_keys` 和 `on_key`）。
  需要给我们自己维护的 zgx fork 加一个 ask（见 `apps/zgx/zgx-asks/`）。

### 4.3 菜单栏还留不留？

原生菜单栏的 accelerator 在 macOS 上**在按键到达应用之前就被系统吃掉**——
即使应用内部有更精确的上下文判定，也轮不到它。
所以「上下文快捷键」和「原生菜单栏显示 ⌘F」这两件事在 macOS 上是互斥的，
必须选一个：

- **菜单栏只留 OS 标准键**（⌘Q / ⌘W / ⌘C / ⌘V / ⌘X / ⌘A / ⌘Z），
  其余全部由应用自己分发；菜单项右侧的键显示由应用自己画（zgx 在非 macOS
  已经在自己画菜单栏，macOS 上要加一条路）。
- 或者：**菜单栏保留但键随上下文动态换**（AppKit 老办法）——
  焦点进编辑器时，菜单里那条 ⌘F 变成「编辑器查找」。
  这样菜单栏仍是分发者，但「谁拥有 ⌘F」要由 app 在每次焦点变化时重算并重新发布。

### 4.4 配置文件格式

t3code 用 `~/.t3/userdata/keybindings.json`，一个 JSON 数组，
每条 `{key, command, when?}`，**最后匹配的那条赢**。
Nia 原来用 `ui.persist("shell_keymap", {})`，一张 `id → 组合` 的表，**没有上下文维度**。

**现在**：`{data_dir}/keybindings.json`（`~/.nia/`，开发构建 `~/.nia-staging/`），
一个 JSON 数组，每条 `{command, key?, when?}`，放的是**用户自己的规则**（覆盖项）；
Nia 的默认规则仍在 `keymap.luau` 的 `RULES` 里。`mod+` 读作 `cmd+`，写回用 `cmd+`。
读在脚本加载时（Reload interface 可重读），写在 Settings → Shortcuts 每次改动之后；
解析不了的条目忽略，坏文件退回默认。宿主侧在 `apps/zgx/src/keybindings.rs`
（Luau 读不了任意路径），细节见 `shortcuts-design.md` 阶段 3。

---

## 5. 相关文件索引

| 文件 | 作用 |
|---|---|
| ~~`apps/zgx/ui/screens/shell/keys.luau`~~ | **已删除**：全局命令表 `LIST` + 重绑定状态 `shell_keymap`（由 `keymap.luau` 取代） |
| `apps/zgx/ui/screens/shell/keymap.luau` | 规则表 `RULES`、`when` 解析与求值、上下文状态、`keymap.hold` 的持有者语义、规则文件（`parse`/`to_file`/`save`） |
| `apps/zgx/src/keybindings.rs` | `keybindings.json` 的读写（`nia.keybindings.read` / `nia.keybindings.write`，原子写入） |
| `apps/zgx/ui/screens/shell/init.luau:331-353` | 由 `RULES` 生成 `ui.command` |
| `apps/zgx/ui/ds/focus.luau` | 登记「现在哪个能打字的控件拿着键盘」（`editableFocus`） |
| `apps/zgx/ui/screens/settings/shortcuts.luau` | Settings → Shortcuts 页面（能写 `when` 表达式） |
| `apps/zgx/ui/ds/shortcut_recorder.luau` | 录制快捷键的控件 |
| `apps/zgx/ui/ds/kbd.luau` | 显示快捷键的设计系统组件 |
| `apps/zgx/src/menu_bar.rs` | 命令 → 菜单栏 → 平台加速键 |
| `apps/zgx/src/main.rs:1176-1270` | `serve_commands`：命令表变化时重建菜单栏 |
| `apps/zgx/src/shortcut_tests.rs` | 现有的快捷键行为测试（763 行） |
| `apps/zgx/zgx-asks/runtime-command-keys/ASK.md` | zgx 侧「运行时重绑定」的 ask（已落地） |
| `apps/zgx/zgx-asks/menu-bar-robustness/ASK.md` | zgx 侧「菜单栏健壮性」的 ask（部分落地） |
| `apps/zgx/zgx-asks/bare-modifier-keys/ASK.md` | zgx 侧「裸修饰键」的 ask（已落地） |
| `apps/zgx/zgx-asks/plugin-shortcut-dropped/ASK.md` | zgx 侧「插件快捷键被抢」的 ask（未落地） |

zgx 框架侧（`~/.cargo/git/checkouts/zgx-*/ae4ca88/`）：

| 文件 | 作用 |
|---|---|
| `crates/zgx/src/actions.rs` | `Keymap` / `KeyBinding`（含 `when` / `reserved`） |
| `crates/zgx/src/action_context.rs` | `ContextPredicate` 解析器：`!` `&&` `\|\|` `>` `==` `!=` |
| `crates/zgx/src/input.rs:1262` | `InputDispatcher::bind_keys`（**作用域** keymap 绑定） |
| `crates/zgx-desktop/src/app_menu.rs:522-560` | 菜单 → zgx keymap |
| `crates/zgx-desktop/src/application.rs:2450-2470` | 菜单 keymap 绑在窗口 root |
| `crates/zgx-script/src/command.rs:23-35` | `Command` 结构（**没有 `when` 字段**） |
