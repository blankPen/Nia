# Nia 快捷键重构方案（t3code 式上下文快捷键）

> 配套文档：`shortcuts-inventory.md`（现状全量清单）。
> 状态：**方案已落地（阶段 0/1）**，实现见 `apps/zgx/ui/screens/shell/keymap.luau` 与
> `apps/zgx/ui/screens/settings/`（快捷键页）。文中带 ❓ 的条目是当时待拍板的取舍，
> 现状与剩余问题见 `shortcuts-inventory.md` 顶部的状态说明。

---

## 1. 目标

1. **一把命令表**：所有快捷键（全局的、局部的、插件的）在一处定义，Settings 页面
   从它生成，不再有 `keys.LIST` 和 `ui.command` 两张表。
2. **上下文敏感**：同一个键在不同焦点下触发不同的命令
   （编辑器里 `⌘F` 找文件、聊天里 `⌘F` 找消息、终端里 `⌘F` 交给终端）。
3. **可重绑定**：用户在 Settings 里改键，改的是「某条规则」，不是「某个命令」；
   改完立刻生效，菜单栏、命令面板、tooltip 全部跟着变。
4. **可手写配置文件**：`~/.nia/keybindings.json`，和 t3code 一样是一串规则。
5. **不回归**：macOS 的菜单栏要继续显示快捷键，`⌘Q`/`⌘W`/编辑菜单的系统行为不能坏。

---

## 2. 参考：t3code 的模型

t3code（`pingdotgg/t3code`，MIT）的做法是**规则表**，不是「命令 → 键」的映射：

```json
[
  { "key": "mod+g", "command": "terminal.toggle" },
  { "key": "mod+shift+g", "command": "terminal.new", "when": "terminalFocus" }
]
```

规则形状：

| 字段 | 必填 | 含义 |
|---|---|---|
| `key` | ✅ | 修饰符用 `+` 连接：`mod`（macOS ⌘ / 其他平台 Ctrl）、`cmd`/`meta`、`ctrl`/`control`、`alt`/`option`、`shift` |
| `command` | ✅ | 命令 id；项目脚本是 `script.{id}.run` |
| `when` | — | 上下文布尔表达式：`!`、`&&`、`\|\|`、括号 |

优先级：**数组里最后一条匹配且 `when` 为真的规则赢**，跨命令也一样。
所以「具体的规则写在一般的规则后面」。

上下文键（t3code 提供的）：

```
terminalFocus  terminalOpen  previewFocus  previewOpen  rightPanelOpen
modelPickerOpen  usagePageOpen  composerFocus  draftThreadRoute
turnRunning  composerEmpty  editableFocus  isMac  isWeb  isDesktop
```

**未提供的上下文键求值为 false。**

t3code 几个值得抄的细节：

- `mod+1`–`mod+9` 默认带 `isDesktop` 条件，免得在浏览器标签页里劫持数字键。
- 面板关闭键建议用 `alt+w` 之类，因为 `mod+w` 在浏览器里被浏览器自己吃掉。
- 终端里要加 `!terminalFocus`，否则 `tmux` 的 `Ctrl+B` 前缀没了。
- 快捷键配置在 `~/.t3/userdata/keybindings.json`；**启动时把新的默认规则补进文件，
  但不覆盖用户已经改过的命令或键**；非法规则忽略，文件解析不了就退回默认。

---

## 3. 好消息：zgx 框架已经有一大半

Nia 用的 zgx（我们自己的 fork）**已经有 t3code 那套 `when` 的引擎**，
只是没暴露给 Luau：

| zgx 已有 | 位置 | 说明 |
|---|---|---|
| `KeyBinding::when(flag)` | `crates/zgx/src/actions.rs:213` | 绑一个上下文标记 |
| `KeyBinding::when_predicate(pred)` | `actions.rs:218` | 绑一个解析好的表达式 |
| `ContextPredicate::parse(src)` | `crates/zgx/src/action_context.rs:67` | 解析 `!` `&&` `\|\|` `>` `==` `!=` 和括号 |
| `KeyContext::flag/attribute` | `action_context.rs:16,21` | 上下文标记与属性 |
| `Keymap::context(flag)` | `actions.rs:241` | 组件声明自己属于哪个上下文 |
| `InputDispatcher::bind_keys(node, map)` | `crates/zgx/src/input.rs:1262` | **按节点**绑定 keymap（作用域） |
| 分发顺序 | `actions.rs:389` `deciding()` | 沿**焦点路径**从焦点往根，先到先得 |
| `KeyBinding::reserved()` | `actions.rs:194` | 从原生 view（WebView/终端）手里抢键 |

也就是说，zgx 的上下文模型是**基于焦点路径**的（节点声明自己是什么上下文），
这正好能表达「焦点在编辑器里」这类条件。

**但是**：zgx-script 只把 `on_key` 和 `capture_keys` 暴露给了 Luau
（`crates/zgx-script/src/node.rs:4507,4349`），`ui.command` 的结构体
（`crates/zgx-script/src/command.rs:23-35`）只有
`{ id, title, menu, key, separator }`——**没有 `when`**。

---

## 4. 三个硬约束

### 约束 1：macOS 的原生菜单会先吃掉键

zgx-desktop 在 macOS 上把命令做成 muda 的 `NSMenuItem`，并设上**真的**
`key_accelerator`（`crates/zgx-desktop/src/app_menu.rs:796-818`）。
AppKit 的 key equivalent **在按键到达应用之前**就派发到菜单项，
走 `MenuFallback`，**完全绕开 zgx 的 focus-first 分发**。

所以：**只要一个键还是原生菜单的 accelerator，它就不可能是上下文相关的。**

### 约束 2：菜单栏里一把键只能属于一个命令

`apps/zgx/src/menu_bar.rs` 的 `Menus::claim` 会拒收重复的 accelerator；
zgx-desktop 的 `set_menus` 更是**整条 bar 拒收**（`AppMenuError`）。

所以「⌘F 在编辑器里是编辑器的，在外面是聊天的」**在菜单栏里没法同时存在**——
只能**随上下文换主人**。

### 约束 3：Luau 侧没有上下文表达能力

见 §3。Nia 自己的状态（模型选择器开着吗？agent 在跑吗？输入框空吗？）
是 **app 级状态**，不在焦点路径上，zgx 的 `KeyContext` 表达不了
（zgx 只有焦点路径上的 flag 和属性）。

---

## 5. 目标模型

```
                     ┌──────────────────────────────┐
  默认规则  ────────▶│                              │
  用户规则  ────────▶│   规则表 (rules)             │──▶ 求值（当前上下文）
  插件命令  ────────▶│   按顺序，最后匹配的赢       │      │
                     └──────────────────────────────┘      ▼
                                                  ┌──────────────────┐
                                                  │ 有效键表          │
                                                  │ (键 → 唯一命令)   │
                                                  └──────────────────┘
                                                            │
                          ┌─────────────────────────────────┼──────────────┐
                          ▼                                ▼              ▼
                  ui.command { key = fn }          命令面板 / 设置页   tooltip
                  （原生菜单栏拿它）                 （读同一张表）
```

规则形状（Nia 版）：

```lua
{ id = "editor.find", key = "cmd+f", when = "CodeEditor", title = "Find in File" }
```

`when` 用 Nia 自己的**上下文键**求值（见 §7），语法对齐 t3code：
`!` `&&` `||` 括号，外加 zgx 已有的 `==`/`!=`（属性比较，比如 `panel == files`）。

### 5.1 求值

- 规则表 = **默认规则**（代码里声明）＋ **用户规则**（配置文件 / Settings 改的）
  ＋ **插件规则**（插件声明的命令）。
- 求值：从头到尾扫，**最后一条 `when` 为真且键相同的规则赢**。
- 结果是「有效键表」：**一把键 → 唯一一条命令**。
- 有效键表变了 → 重新发布 `ui.command`（`key` 是函数，zgx-script 会跟着重发布）
  → 菜单栏、命令面板、tooltip 全部更新。

### 5.2 上下文从哪来

Nia 自己维护一个**上下文状态**（一组布尔/字符串），由各个界面模块写入：

```lua
keymap.set("CodeEditor", true)      -- 焦点进了代码编辑器
keymap.set("terminalOpen", true)     -- 终端面板开着
keymap.set("turnRunning", agent_busy)
```

现成的 Luau 抓手：

- `on_focus` / `on_blur`（节点 props）——组件知道自己有没有焦点。
  已经在用的地方：`ds/field.luau:290`、`ds/code_editor.luau:3239`、
  `ds/file_tree.luau:2305`、`ds/lightbox.luau:919`、`ds/composer_cargo.luau:201`。
- `ui.modifiers`——修饰键状态（⌘1–9 提示已经在用）。
- 会话状态、`route.current`——面板开没开、agent 在不在跑。

上下文一变 → 有效键表重算 → 命令列表重发布 → 菜单栏更新。

**关键机制**：`ui.command` 的 `key` 可以是**函数**
（`apps/zgx/ui/screens/shell/keys.luau:103` 的 `keys.key`），
zgx-script 会把它包成一个响应式源（`crates/zgx-script/src/command.rs:164-192`），
函数读到的信号一变，命令列表就重新发布，菜单栏跟着更新——**不需要重载**。
所以「有效键表 → `key` 函数 → 菜单栏」这条链今天就是通的。

---

## 6. 实现分层

### 阶段 0：把现状照抄进一张表（不动行为）

- `apps/zgx/ui/screens/shell/keymap.luau`：**唯一的**规则表。
  把 `keys.LIST` 的 32 行 + 3 条 zoom + 现在散在 `ds/` 里的组件级绑定
  （先只登记，不接管）搬进来。
- `keys.LIST` 改为从这张表生成（保留旧接口，先不改调用方）。
- Settings → Shortcuts 改为从这张表生成；补上现在漏掉的 3 条 zoom。

**产出**：P1（两张表）解决，命令清单有了唯一出处。

> ✅ **已落地（2026-12-07）**。`keys.luau` / `keys.test.luau` 删除，
> `keymap.luau` 的 `RULES` 是 35 条命令（含 `panel.zoom_*`）的唯一出处，
> `shell/init.luau`、`panel/browser.luau`、`settings/shortcuts.luau`、
> `settings/voice.luau`、`chat/dictation.luau`、`shell/palette.luau` 与
> `templates/nia-v2` 的副本全部改读它。旧持久化键 `shell_keymap`
> （`{ id -> combo }`）会在首次启动时搬进新的 `nia_keybindings`
> （`{ id -> { key, when } }`），已重绑定的人不会丢设置。组件级绑定
> （§2.3 那 33 处）仍由组件自己管，没有搬进来——它们本来就不经过菜单栏。

### 阶段 1：规则求值 + 上下文（核心）

- `keymap.luau` 里实现规则表、`when` 表达式解析与求值、上下文状态。
- `ui.command { key = ... }` 改成「按有效键表给命令发键」：
  一把键只给当前上下文里赢的那条命令，其余命令发空串。
- 上下文键先做最小集：
  `editableFocus` `composerFocus` `codeEditorFocus` `terminalFocus`
  `terminalOpen` `browserFocus` `modelPickerOpen` `turnRunning`
  `composerEmpty` `fileTreeFocus` `sidebarFocus` `panelOpen` `isMac`。
- **不改动任何现有键的默认行为**——先让所有命令在「无上下文」时保持今天的键，
  验证新旧行为一致（回归测试见 §11）。

> ✅ **已落地（2026-12-07）**。`keymap.luau` 里有：`when` 的递归下降解析器
> （`!` `&&` `||` 括号，`==` / `!=` 值比较，解析失败缓存为「永不成立」）、
> `holds(rule, context)`、纯函数 `resolve(rules, context)`（按顺序求值，
> 最后命中者拥有该键）、上下文状态 `keymap.context`（`set` / `clear`，写相同的值不改任何东西）、
> 以及按 `context` 与 `overrides` 的**对象身份**记忆化的有效键表——
> `ui.command` 的 `key` 返回的是信号函数，所以上下文一变菜单栏与
> Settings 会一起重绘，不需要 reload。
>
> **上下文已经接上第一批**（见下节「已接的上下文」）。默认规则里只有
> `shell.find` 带 `when = "!browserFocus"`：浏览器页自己有 `⌘F` 的页内查找
> （`screens/panel/browser` 的 `on_key` → `M.open_find`），菜单栏不再把它
> 抢走。其余键值一个没动。
>
> 测试：`tests/keymap.test.luau` 17 个用例（解析、求值、一键一命令、
> 上下文取键、名字表、持有者语义）、`tests/focus.test.luau` 2 个
> （可编辑区登记）、`tests/settings_in_place.test.luau` 2 个（写条件、
> 写错的条件被拒）、`tests/composer_focus.test.luau` 1 个（composer
> 的焦点进了上下文）、`apps/zgx/src/shortcut_tests.rs` 20 个（全过）。
>
> ✅ **第二轮（2026-12-07）：输入型上下文接上**。`composerFocus`、
> `composerEmpty`、`modelPickerOpen`、`turnRunning`、`editableFocus`
> 五个上下文都有了可信的信号源（见下节）；设置页能写整条表达式
> （`A && !B`），写的时候校验；`keymap.hold` 让焦点类上下文有「持有者」
> 语义。默认键值仍然一个没动。

#### 已接的上下文（`keymap.context` 的写入方）

| 名字 | 谁写 | 什么时候 |
|---|---|---|
| `panelOpen` | `screens/panel/init` 的 `tell` | 面板开着 / 关了 |
| `panelFocus` | 同上 + 面板根节点的 `on_focus`、`M.focus_moved` / `press_moved` | 键盘进了面板 / 离开 |
| `fileTreeOpen` / `terminalOpen` / `browserOpen` | `tell` | 面板前台的标签是哪种 |
| `fileTreeFocus` / `terminalFocus` / `browserFocus` | `tell` | 面板有焦点且前台标签是那种 |
| `composerFocus` | `screens/chat/composer` 的 `on_focus_change` | composer 的编辑器拿到 / 交出键盘 |
| `composerEmpty` | 同上（`shared.text`） | 草稿是空的 |
| `modelPickerOpen` | 同上（`model_open`） | 模型选择器开着 |
| `turnRunning` | 同上（`running`） | 这一局的回合在跑 |
| `editableFocus` | `ds/focus`（设计系统） | 任何能打字的控件有键盘 |
| `isMac` / `isWindows` / `isLinux` | `keymap.platform()`（shell 启动时） | 平台 |

`tell` 由一个 `ui.effect` 盯着 `view.files` 与 `panel_sessions` 重算；
`keymap.set` 对「已经是这样」的写入直接返回，所以频繁的焦点事件不会
反复重算键表、也不会反复重建菜单栏。

**焦点这类上下文的「持有者」语义**：`keymap.hold(name, token, focused)`——
最后拿到键盘的那个东西持有这个上下文；后来的失焦事件不会把它清掉
（失焦可能排在别的东西拿到焦点之后）。`keymap.held_by(name)` 看现在是谁拿着。

**输入型上下文的信号源**（这一轮接上的）：

- `composerFocus`：`ds.Composer` 新增 `on_focus_change` prop，
  编辑器的 `on_focus` / `on_blur` 叫它；app 层（`screens/chat/composer`）
  把它写进上下文。零件层（`ds/`）不认识 `@app`，所以 prop 是中性的回调。
- `editableFocus`：设计系统新增 `ds/focus`，登记「现在哪个能打字的控件
  拿着键盘」。`ds/field` 的输入框、以及设计系统自己直接建的输入框
  （命令面板的搜索、文件树的过滤、侧栏的搜索、下拉的过滤、代码编辑器）
  都包一层 `Focus.editable(props)`。一次只有一个输入框拿着键盘，
  所以只记一个持有者。

#### 没接的（t3code 有，Nia 还没有）

`codeEditorFocus`、`sidebarFocus`（这两个 Nia 有对应物，但还没有单独的
上下文名）、`usagePageOpen`、`draftThreadRoute`（Nia 没有这两样东西）。
`isWeb`（Nia 只有桌面端）。

其余「没接的」不是忘了，是**没有可信的信号源**：宁可缺席，也不放一个
恒为 false 的名字进去——那会让规则「写了条件却永不成立」。

#### 配置界面

- 每条规则的键仍由录制器改（单击、按新键、Esc 取消）。
- **有条件**的规则，行里多一个下拉：`Everywhere` / 每个上下文 / 每个
  `不是 …`；选 `Everywhere` 即清除。
- 没条件的规则，用页面右上角的 **Add a condition**：选一条快捷键、选一个
  上下文、Add。一个对话框，不在每一行都摆一个下拉（35 行各摆一个既吵，
  也会拖慢设置页的重建——这页的测试盯着「改一处，其它行还是原来那些节点」）。
- 对话框里还有一个**输入框**，可以直接写整条条件
  （`terminalOpen && !terminalFocus`）：写的时候边校验，解析不过就在字段下
  标红、确认键不生效（对话框不关）。写好的表达式就是那条规则的条件。
- 条件写成表达式（表里的，或 `keymap.set_when` 手写的）时，下拉把它原样
  显示，直到选中别的为止。

### 阶段 2：真正的上下文变体（开始改语义）

这一阶段才开始改键、改语义。典型改动：

| 键 | 今天 | 改成 |
|---|---|---|
| `⌘F` | 聊天查找（编辑器里被编辑器抢） | 聊天查找 / 编辑器查找 / 浏览器页内查找 / 终端交给终端 |
| `⌘/` | 模型选择器（编辑器里是「注释」） | 模型选择器 / 编辑器注释 |
| `⌘W` | 关窗口（其实是关 panel tab → 聊天 tab → 窗口） | 关当前焦点的那一层 |
| `⌃Tab` | 下一个会话（panel 里是 panel 的 tab） | 会话 / panel tab |
| `⌘1`–`⌘9` | 第 n 个会话（图片查看器里是「实际大小」） | 会话 / 图片查看器缩放 |

### 阶段 3：用户规则文件

**已实现**（`apps/zgx/src/keybindings.rs` + `ui/screens/shell/keymap.luau`）：
`{data_dir}/keybindings.json`（Nia.app 是 `~/.nia/`，开发构建是 `~/.nia-staging/`，
跟着这台机器这次启动的引擎的数据目录走），格式和 t3code 一样：

```json
[
  { "command": "shell.palette", "key": "cmd+shift+k" },
  { "command": "shell.find", "key": "cmd+f", "when": "!browserFocus" }
]
```

文件里放的是**用户自己的规则**（和 Settings 里的覆盖项同一份东西），不是
Nia 的全部默认规则：

- 一条 `{ command, key?, when? }` 给那个命令换键、换条件，或两样都换；文件里
  没提到的命令，用 Nia 的默认规则。`key` 写成 `""` 表示「这个命令不要键」。
- `mod+…` 和 `cmd+…` 等价（zgx 的 `cmd` 本来就是「macOS ⌘ / 其它平台 Ctrl」，
  正合 t3code 的 `mod`）；**写回文件时用 `cmd`**（和 Settings 里显示的一致）。
- 条件解析不了的条目**整条忽略**（留着会变成一条「永不成立」或「无条件」的规则，
  都比忽略更糟）；指向 Nia 不认识的命令的条目（插件的 `plugin/id`，或写错的）
  原样保留，下次写回还在。
- 文件存在就以文件为准（哪怕里面是空数组）；文件不存在时，把之前
  `ui.persist("nia_keybindings")` 里的覆盖项（以及旧 `shell_keymap` 迁移来的键）
  **一次性写进文件**。文件读不了（不是 JSON、不是数组）就退回 Nia 的默认规则，
  下次 Settings 改动时写一个好的覆盖上去。
- 读的时机：脚本加载时（`ui.call_sync("nia.keybindings.read")`），所以手改完文件
  执行一次 **Reload interface** 就生效；改的时机：Settings → Shortcuts 每次改键或
  改条件之后（`ui.invoke("nia.keybindings.write", rules)`，宿主原子写入——先写
  `keybindings.json.tmp` 再 rename）。Settings 页脚会显示这个文件的路径
  （`keymap.file_path`）。

zgx 的 Luau 读不了任意路径（`ui.read_file` 只读对话框选中的文件，
`ui.json.load` 只在 app 目录/包内解析），所以文件读写归宿主（Rust）：
`nia.keybindings.read` / `nia.keybindings.write` 两个动作，插件调不到。

剩下的（以后）：
- 启动时把**新的默认规则**补进文件（t3code 的做法：文件里列出全部规则，新版本
  的默认规则只在命令没被改过时补）。现在文件只放覆盖项，新默认规则天然生效，
  没有「补」这一步；代价是文件不能当「全部快捷键一览」看。
- 插件命令进这张表（`plugin/id`），插件声明自己的 `when`。

---

## 7. 上下文键（初稿）

### 7.0 现成的「作用域」抓手

Nia 已经有三套可以当上下文用的东西，不必新造：

| 抓手 | 是什么 | 在哪 |
|---|---|---|
| `on_focus` / `on_blur` | 组件知道自己有没有焦点 | 节点 props；`ds/field.luau:290`、`ds/code_editor.luau:3239`、`ds/file_tree.luau:2305` 等已在用 |
| `focus_group` | **roving tabindex**：一组控件只有一个 Tab 停靠点，方向键在组内移动 | 6 处：`ds/settings.luau:757`、`ds/file_tree.luau:3069`、`ds/markdown.luau:1380`、`ds/mermaid.luau:264`、`ds/radio.luau:127`、`ds/date_picker.luau:490` |
| `ui.modal` / `ui.overlay` | 模态 / 浮层（焦点困在里面，关闭时还给原来那个） | `ds/dialog.luau:127`、`ds/lightbox.luau:1021` |
| 焦点作用域栈 | zgx 内部：`pop_focus_scope` / `next_focus` | `apps/zgx/src/focus_tests.rs:121-125` 明确点名「上下文系统必须和它共存」 |
| `active_descendant` | 焦点在输入框、但高亮在列表里（@ 提及） | `ds/composer.luau:2154`、`ds/composer_mentions.luau:421` |
| `ui.window.active` | 这个窗口是不是正在被输入的那个 | `screens/shell/sidebar.luau:1077` |
| 终端 / 浏览器的焦点 | 各有各的（`term.focused` / `web.focused`），zgx 的 `focused()` 看不见 | `screens/panel/init.luau:209`、`screens/panel/browser.luau:233` |
| `pointer_modality` | 指针操作过（此时不画焦点环） | zgx 内部；焦点归还后的行为依赖它 |

**「焦点在哪」的现成答案**（Nia 已经在维护的几处）：
`screens/panel/init.luau:199-247`（panel 抢焦点：`claimed`、`terminal_focused`、
`press_moved`）、`screens/chat/shared.luau:156`（composer 的焦点计数）、
`screens/panel/home.luau:48-55`（panel 首页的裸字母）。

### 7.1 上下文键表

左边是 t3code 的，右边是 Nia 的对应物。「来源」列写谁负责维护它。

| t3code | Nia | 值 | 来源 |
|---|---|---|---|
| `editableFocus` | `editableFocus` | 任意可编辑控件有焦点 | 输入框/编辑器/搜索框的 focus 回调 |
| `composerFocus` | `composerFocus` | 聊天输入框有焦点 | composer |
| — | `composerEmpty` | 输入框是空的 | composer |
| — | `codeEditorFocus` | 代码编辑器有焦点 | `ds/code_editor` |
| — | `fileTreeFocus` | 文件树有焦点 | `ds/file_tree` |
| — | `sidebarFocus` | 侧栏有焦点 | `screens/shell/sidebar` |
| `terminalFocus` | `terminalFocus` | 终端有焦点 | `ds/terminal` |
| `terminalOpen` | `terminalOpen` | 终端面板开着 | panel 的 tab 状态 |
| `previewFocus` | `browserFocus` | 浏览器页有焦点 | `screens/panel/browser` |
| `previewOpen` | `panelOpen` | 右侧面板开着 | shell |
| `rightPanelOpen` | `panelOpen` | 同上（Nia 只有一个面板） | shell |
| `modelPickerOpen` | `modelPickerOpen` | 模型选择器开着 | `ds/model_picker` |
| `turnRunning` | `turnRunning` | agent 在跑 | 会话状态 |
| `usagePageOpen` | — | Nia 没有这一页 | |
| `draftThreadRoute` | — | Nia 没有草稿路由 | |
| `isMac`/`isWeb`/`isDesktop` | `isMac`/`isWindows`/`isLinux` | 平台 | 静态 |

❓ **待定**：这些上下文是「谁打开谁设」还是「由焦点路径自动推出」。
建议**焦点路径自动推**（zgx 已经有 `KeyContext` 的机制），app 级状态
（`turnRunning`、`modelPickerOpen`）单独由信号驱动。

---

## 8. Settings → Shortcuts 的新 UI

今天是「一个命令一行，一个键」。规则模型下应该是**「一条规则一行」**：

```
┌──────────────────────────────────────────────────────────────────┐
│ Find in File                                    ⌘F      [Reset]  │
│ When: CodeEditor                                                │
├──────────────────────────────────────────────────────────────────┤
│ Find in Chat                                      ⌘F      [Reset]  │
│ When: !CodeEditor && !terminalFocus                             │
└──────────────────────────────────────────────────────────────────┘
```

- 列表按**命令**分组，组下列**规则**（一条命令可以有多条规则）。
- 每条规则显示：键、`when` 表达式（可读形式）。
- 改键：点一下，录一把新键（同今天）。录的时候显示「这把键在当前上下文会被谁抢」。
- 改 `when`：点开编辑框，写表达式，**边写边校验**（解析失败给错误提示）。
- 「Restore defaults」把默认规则找回来（用户规则留着）。
- 顶上一个筛选器：`All` / `Conflicts` / `Modified`。
- 另外单独列出**没有规则的命令**（现在 3 条 zoom 这种），可以给它们新建规则。

❓ **待定**：Settings 页面是显示**规则**还是显示**命令 + 其有效键**？
建议两者都要：命令视图给普通用户，规则视图给想细调的人。

---

## 9. 需要给 zgx 的 ask

我们的 zgx 是自己的 fork（`apps/zgx/Cargo.toml` 里 pin 的 rev），
所以需要改框架的地方可以走 `apps/zgx/zgx-asks/`。

| # | ask | 为什么 | 优先级 |
|---|---|---|---|
| A | **`update_accelerator` 就地更新**：菜单项的 accelerator 变了时，只改那一项，不重建整条 NSMenu | 阶段 1 后，焦点换 scope 就会改键；每次重建整条原生菜单会闪、会卡 | **高** |
| B | **`ui.command` 支持 `when`**：`Command` 加 `when: Option<String>`，发布时带出去 | 让规则表成为唯一真相，插件也能用 | 中 |
| C | **Luau 能声明节点上下文**：`ui.context { "CodeEditor" }` 挂在节点 props 上 | 让「焦点在编辑器里」由框架自动推，而不是各处手动 `set` | 中 |
| D | **Luau 能绑作用域 keymap**：`ui.keymap { { key = "cmd+f", command = "..." } }` | 阶段 2 想让键**在组件里优先于全局**，需要作用域绑定 | 中 |
| E | 菜单项能只显示键、不真的拦截 | macOS 上做不到（显示的就是拦截的），但值得记一笔 | 低 |

已存在的相关 ask：

- `runtime-command-keys`（已落地）——`key` 可以是函数，实时重绑定。
- `menu-bar-robustness`（部分落地）——菜单栏别因为一条坏项整条被拒。
- `bare-modifier-keys`（已落地）——`ui.modifiers`。
- `plugin-shortcut-dropped`（未落地）——插件的键被抢要说一声。

---

## 10. 兼容性

- **旧配置文件**：`ui.persist("shell_keymap", {})` 里的 `{id → 键}` 是一次性映射，
  迁移成「一条默认规则 + 用户覆盖」的形态。第一次启动时读旧表，
  写成新的 `~/.nia/keybindings.json`。
- **插件**：插件的 `ui.command { key = ... }` 继续能用（当作一条无条件规则）。
  将来可以让插件声明 `when`。
- **模板**：`apps/zgx/ui/templates/nia-v2/screens/shell/init.luau` 里也有 shell 的
  一份拷贝，改规则表时要一起改；更好的做法是模板也读同一张表。

---

## 11. 测试策略

现有 `apps/zgx/src/shortcut_tests.rs`（763 行）已经覆盖了
「快捷键从各种焦点都能到达它的命令」。重构后要保留并扩展：

| 测试 | 断言 |
|---|---|
| 现有全部 | 阶段 1 后行为**一字不变**（回归网） |
| `a_rebound_shortcut_takes_effect_at_once` | 改键立刻生效（规则模型下改成改一条规则） |
| 新增：上下文切换 | 焦点进编辑器，`⌘F` 走编辑器查找；出来，走聊天查找 |
| 新增：菜单栏与有效键表一致 | 菜单里显示的键 = 有效键表算出来的键 |
| 新增：规则优先级 | 最后匹配的赢，跨命令也对 |
| 新增：非法 `when` | 忽略并记日志，不影响其它规则 |
| 新增：插件键冲突 | 插件的键在 Nia 抢走它的上下文里让路，反之亦然 |
| 新增：配置文件 | 启动补默认规则、不覆盖用户改过的、坏文件退回默认 |

Luau 侧：`apps/zgx/ui/tests/keys.test.luau` 补上下文相关的用例
（记得按 `nia-luau-ui-tests-need-english-locale` 的约定加 `require("@app/test_english")`）。

---

## 12. 建议的新默认键（**初稿，请随意改**）

下面是一版按 macOS/VS Code 惯例重排、并且**消除了清单里所有冲突**的方案。
每行右边是它在什么上下文下生效。

### 全局（任何地方都生效）

| 命令 | 键 | 备注 |
|---|---|---|
| `shell.palette` 命令面板 | `⌘K` | 保留 |
| `shell.settings` 设置 | `⌘,` | 保留（系统惯例） |
| `shell.new_chat` 新会话 | `⌘N` | 保留 |
| `shell.new_project` 新项目 | `⌘⌥N` | 原 `⌘⇧N`（很多 app 里 `⌘⇧N` 是「新窗口」，Chrome 里是新隐身窗口） |
| `shell.close` 关闭当前层 | `⌘W` | 语义改成「关焦点那一层」，见下 |
| `shell.find` 查找 | `⌘F` | 保留，但变成「默认的查找」，被更具体的上下文覆盖 |
| `shell.dictate` 按住说话 | `⌘D` | 保留（macOS 语音输入的惯例是 `⌘⇧D` 或 Fn×2） |
| `shell.session_N` 第 N 个会话 | `⌘1`…`⌘9` | 保留 |

### 面板

| 命令 | 键 | 上下文 |
|---|---|---|
| `shell.toggle_sidebar` 侧栏 | `⌘B` | 保留（VS Code 惯例） |
| `shell.toggle_files_tab` 面板显示文件 | `⌘E` | 保留（VS Code 的 explorer） |
| `shell.toggle_terminal` 面板显示终端 | `⌘J` | 保留（VS Code 的 panel） |
| `shell.toggle_files` 开关整个面板 | `⌘⌥P`？ | ❓ 现在是 `⌘R`——`⌘R` 在任何地方都是「重载」，必须换 |
| `panel.new_browser_tab` 新浏览器页 | `⌘T` | 保留（浏览器惯例） |
| `panel.focus_address` 地址栏 | `⌘L` | 保留（浏览器惯例） |
| `panel.reload_page` 刷新页面 | `⌘⇧R` | 保留（浏览器惯例） |

### 会话

| 命令 | 键 | 上下文 |
|---|---|---|
| `shell.archive` 归档 | `⌘⇧A` | 保留（macOS Mail 的惯例）；❓ 但在编辑器里 `⌘⇧A` 常是「全选所有匹配」，需要确认不撞 |
| `shell.pin` 置顶 | `⌘⇧P` → ? | ❓ `⌘⇧P` 是 VS Code 的命令面板，肌肉记忆很强，建议换 |

### 上下文变体（阶段 2）

| 键 | 上下文 | 命令 |
|---|---|---|
| `⌘F` | `CodeEditor` | 编辑器查找 |
| `⌘F` | `Browser` | 页内查找 |
| `⌘F` | `Terminal` | **不绑定**（交给终端） |
| `⌘/` | `CodeEditor` | 切换注释 |
| `⌘/` | 其他 | 模型选择器 |
| `⌘W` | `panelOpen` | 关 panel 的当前 tab |
| `⌘W` | 有会话 | 关会话 tab |
| `⌘W` | 都没有 | 关窗口 |
| `⌃Tab` | `panelOpen` | panel 内切 tab |
| `⌃Tab` | 其他 | 下一个会话 |
| `⌘0` / `⌘1` | 图片查看器 / 灯箱 | 适应窗口 / 实际大小（**和 `⌘1`–`⌘9` 冲突，必须限定上下文**） |
| `⌘=` / `⌘-` | 浏览器页 | 页面缩放 |
| `⌘⇧E` | 文件树 | 折叠/展开（现在是全局的，不可见） |

### 需要处理的裸键

| 键 | 位置 | 建议 |
|---|---|---|
| `I` | shell 根 → 聚焦输入框 | 保留但**只在没有焦点时**；或改成 `⌘I` |
| `B` `F` `T` `S` `K` | panel 首页 | 保留（panel 首页是唯一有焦点的地方，冲突小），但要在 Settings 里能改 |
| `1`–`9` | composer（回答问题） | 保留，但要限定「正在提问时」 |
| `Esc` | 多处重复 | 合并成一条规则，多处实现只留一个 |

---

## 13. 风险

| 风险 | 缓解 |
|---|---|
| 菜单栏频繁重建（焦点每变一次就改键） | zgx ask A：就地改 accelerator，不重建 |
| 上下文状态写漏，导致某处 `⌘F` 没切换 | 阶段 1 先只加不改；加一个「有效键表」的调试视图（`zgx inspect`） |
| 规则表和 `ui.command` 再次漂移 | 规则表是**唯一**来源，`ui.command` 由它生成；加一条测试断言两者一致 |
| 插件作者写的键和上下文规则打架 | 规则表统一求值，插件的键也进表；冲突在 Settings 里显示出来 |
| macOS 上原生菜单的键和有效键表不一致 | 有效键表是唯一来源，菜单从它生成；加测试断言 |
