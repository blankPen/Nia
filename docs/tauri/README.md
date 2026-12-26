# Nia 桌面迁移 · 旧版基准

第一阶段的可执行起点。全量任务见[批准的规划](https://chatgpt.com/space/page_be62237e2d2c81919e4680c65cd88324)。旧版继续发布，新版独立开发，整体切换前必须核对差异。本文记录采样范围，不授予切换许可。

## 复跑

在完整 Git 仓库的根目录执行。索引与测试需要 Python 3.9+ 和本地版本标签。采样另需 Pillow、能运行 ZGX 的 GPU、项目 Rust 工具链和匹配版本的 ~/zgx-cli/bin/zgx。使用新目录，原始帧压缩前约占 2.6 GiB。首次编译可能需要数分钟。采样期间保持工作树稳定。

```bash
python3 -B -m unittest scripts.tests.test_tauri_baseline
python3 -B scripts/tauri_baseline.py index --out "$TMPDIR/nia-index.json"
python3 -B scripts/tauri_baseline.py diff --start v3.18.1 --end v3.19.1
python3 -B scripts/tauri_baseline.py diff
scripts/tauri-sample.sh "$TMPDIR/nia-v401-run-01"
python3 -B scripts/tauri_baseline.py gate
```

只复采画面可执行 `scripts/tauri-capture.sh "$TMPDIR/nia-shots-01"`。按顺序运行 Cargo，避免同一 target 竞争。原始日志和大文件留在输出目录。样例使用离屏测试宿主，未启动用户的桌面应用或生产引擎。

## 基准卡

- B01 固定 v4.0.1 的 `0912375dd626562b82d37e18fbe67b293649cce6`，ZGX 为 `15588da460c03a22cc31c77399f7de43a7c44b5c`。以仓库的 Cargo.lock 和 apps/zgx/Cargo.lock 为准。macOS arm64 从该源码本机构建，画面与动效用 debug，流式用 release。Windows、Linux 只登记了目标源码，尚缺实际构建和系统验收。索引读取 Git 对象，无需切分支。
- B02–B05 的 [scenarios.json](scenarios.json) 记录首批 24 个行为与负责人角色。每条引用原始入口、操作、结果、源码、旧测试、平台、证据。LINK 三种启动状态共用路由逻辑测试，仍需各自原生验证。菜单、窗口、快捷键和外部唤起分别从 src/menu_bar.rs、src/main.rs、src/keybindings.rs、src/links.rs 追踪。
- 索引包含旧树和已知失败清单共 2,059 个文件对象，测试声明候选 2,534 条，其中 Luau 1,569 条。测试 ID 由路径与名称生成，行号变化不影响 ID。移动文件或改名需重新关联。扫描仅覆盖字面量 test 和 Rust 测试属性，宏、动态生成、注释等须复核。59 条已知失败登记保留原类别。它们不构成任何新版豁免。
- 分派时用 `unmapped_screens` 认领文件，依据 `ui`、`system`、`bridge`、`persist` 的路径与行号查阅真实调用方。用 `unlinked_tests` 反查 `tests`。一个行为一个编号，多平台复用。仅供调用的模块关联消费场景。禁止为使检查通过而把整组测试挂到一个场景。仍有 132 个界面文件和 2,504 条测试候选未关联。未关联不代表没有旧测试。

## 持久化抽查 B06

引擎继续拥有稳定 workspace 下的文档、注册表与同步。以下仅为桌面层。索引中 151 个 ui.persist 调用点含模板覆盖与样例，不能等同于唯一键数。读写时保留模块作用域、模板、动态会话标识和缺省值。

| 场景 | 源码，位于 apps/zgx | 读取及回退 |
| --- | --- | --- |
| SAVE-DRAFT | ui/screens/chat/drafts.luau、shared.luau | chat_drafts 默认空表，chat_drafts_seq 为 0，chat_new_draft 为 nil。分别检查新建页、逐会话切换和重启 |
| SAVE-SPLIT | ui/screens/shell/split.luau | inset_split_trees 默认空表，检查旧 shell_session_tabs 的读取及清空顺序 |
| SAVE-KEYS | ui/screens/shell/keymap.luau、src/keybindings.rs | nia_keybindings 默认空表，空时可承接 shell_keymap。核对 keybindings.json 缺失、损坏和原子写回 |
| SAVE-WIDTH | ui/screens/shell/sidebar.luau、fit_policy.luau | shell_sidebar_width 缺省 272，策略范围 242–400。单独核对窄窗自动收起和恢复 |

## 证据与边界

[macOS 采样数据](macos-arm64.json) 记录首次有效配对截图和三轮性能分桶。后续复跑写到独立目录，保留原始样本。

- B07 使用旧版内置字体与本机回退，英语样例、en 字形、2×，深浅背景分别为 #1d1d22、#e9e9ee。主窗口 1200×800，聊天 960×640，输入框画廊 1240×820。shell 和 chat 必须执行 theme_dark 或 theme_light，仅设置 AUDIT_LIGHT 会留下错误前景。每色重复两次。聊天和画廊差异为零，主窗口深色 167、浅色 152 个像素变化，位于侧栏状态图标。不得整区屏蔽。需锁定动画时钟再比对。旧版保留了 material.luau 的 unknown-token 警告。主题工具输出 358 个颜色项，覆盖深浅、玻璃与实底四种组合。
- B08 的 slide/frames.txt 与压缩 RGBA 按 60 Hz 测试时钟记录 400 会话、3 次新消息的置顶动画，首轮 169 帧。ui/ds/motion.luau 与 ui/screens/shell/page.luau 分别定义和使用侧栏 180 ms 与面板 280 ms。独立距离函数的 240 ms 上限不适用于面板。已测内容淡变、减弱动态设置和长草稿。中途反向、减弱动态逐帧截图以及真实合成器帧时间仍缺。
- 流式样例为 41,697 字节、1,738 块。40–44 KiB 桶三轮更新帧 p90 为 3.9612、2.3143、3.5633 ms。测试进程外存在其他负载。该值只描述旧版离屏工作量，不能代替输入到显示延迟。待同机交替测新旧交互、冷启动、全进程内存、空闲 CPU 和完整 AI 修改到验证通过耗时。100 倍为待验证目标。
- B09 待实机验证冷启动、前台、后台的系统唤起，窗口材质、菜单、中文输入法、授权窗关闭后的原窗焦点及快捷键。浏览器截图无法签收这些项目。
- B10 历史回放在受监控路径识别 102 项变更，包括新增 issues_tab、删除 bot_tickets、改动 quote 与 motion。默认 diff 对比固定提交和 HEAD。未映射变更也会阻止通过。gate 默认还检查本地未提交改动。
- B11 的 gate 是覆盖预检。缺少负责人、平台、有效文件、原版和新版独立证据或源码变动都会阻断。可用 `--report 文件` 输入 JSON，按场景 ID、平台两层索引，记录 base、result 为 pass，以及 old、new 各自的相对 path 与 sha256。检查文件完整性，内容仍需评审。当前无新版，预期退出 1。
- B12 的 isolate 子命令生成两套数据目录，各自的 data/templates 和 env.json。端口分配后由引擎最终确认。macOS 后台集成测试已启动两个真实进程，分别授权并订阅插件通道。第二个开始收消息后，第一个仍能收消息。旧 ZGX 和新 Tauri 两个前台窗口同时加载模板还待验收。B13 依赖 RL03 新导入接口，届时再执行旧→新→旧与重复导入测试。
