# 0003: 一台机器一个稳定的本地工作区

- 状态：已实施（2026-12-09）
- 背景：本机会话在一次真正的配对使用中整批"消失"，数据其实都在，只是路径换了。

## 问题

`EngineProfile::paired` 把 relay 的 group id 编进了本地存储路径
（`~/.nia/groups/<group_id>/<device_id>/`）。但 group id 不是本机的属性：

- relay 合并两个组时，存活的是字典序更小的那个 id（`relay/src/db.ts` 的
  `mergeGroups`），客户端跟着把 `pairing.json` 里的 group id 改掉
  （`crates/engine/src/pairing.rs` 的 `sync()`）；
- relay 升级、丢库、被删组时，客户端会把 group id 忘掉（同上）；
- 配对 / 解绑本身也在 Local 与 Synced 两种 scope 之间切换。

每一次都会让引擎打开一个**空目录**：会话"丢了"。数据一直躺在旧目录里，但
没有任何代码会去那里找。

同一次排查里还看到两个相关缺陷：

- `store_holds_content` 只认旧文件名 `chats.sqlite3`，而实际文件名早已是
  `docs.sqlite3`，于是"把本地工作区并入组"的迁移从未真正跑过。
- `drop_foreign_rows` 只要"当前设备不在任何组"就把其他设备的行从本地删掉。
  "不在组里"同时覆盖了 relay 断线、relay 丢库、用户解绑三种情况，与"远端数据
  在 relay 中断时保留、只有解除关联才移除"正好相反。

## 决定

1. **一台安装一个稳定工作区**：`~/.nia/workspace/`。Local 与 Synced（配对）
   共用它；group id 只保留为路由身份（`EngineProfile::org_id`、房间 URL），
   不再出现在任何本地路径里。
2. **一次性迁移**：打开 store 之前，`adopt_workspace_store` 从旧布局里挑
   「内容最多」的一棵树（`groups/*/<device>`、`profiles/local`、
   `orgs/<org>/<user>`）复制进 `workspace/`，旧树原样保留，写
   `workspace-store.json` 记录来源。旧的 `orgs/` → `groups/` 迁移保留，供旧
   账号布局使用；配对环境不再走它。
3. **本地明文，出口才加密**：`RegistryDoc` 的权威行存明文（本地快照、本地
   读取都不需要 group key）。private field 在**上线序列化时**才 seal
   （`RegistryDoc::seal_ops_for_wire`，sync 的 WS/HTTP push 各调用一次），
   收到远端行时在 `put_authoritative` / `apply_state` 里 open 成明文。启动时
   `set_field_codec` 会把旧版本留下的密文行就地打开。
4. **跨端摘要只覆盖路由元数据**：本地明文与 relay 上的密文不可能哈希出同一个
   值，因此新增 `digest_rows_public`（Rust）与 `digestRowsPublic`（relay）：
   私有字段的值不参与哈希，字段名与 clock 仍然参与。relay 在 `state`、
   `probe-ok`、`/registry/{group}/rows` 里同时给 `digest`（旧）与
   `digestV2`（新）。新客户端只在拿到 `digestV2` 时比较；拿不到（旧 relay）
   就不比较，不因为协议差异强行全量重拉。
   代价：同一 clock 下**只**改写某个私有字段的值不会被摘要发现。正常 relay
   不会这样改（它按 clock 合并、从不自己发明值），真正的分歧一定伴随更新的
   clock 或缺失的字段，两者都仍在摘要里。密文摘要不可行：seal 是随机
   nonce，重试会重封，两端无从对齐同一段密文。
5. **解除关联只断关系，不删数据**：删掉"不在组里就清空别人的行"的自动
   逻辑；并且 relay 在离开时**也不再墓碑**被移除设备的行。离开只结束成员关系：
   `/pair/leave`（本机自己发起）与 `/pair/revoke`（同伴发起）都把设备移出成员、
   清掉 key 指针、断开它的 room，但**两边都不删行**。
   - 数据本来就按设备 id 存放，本机永远保留已下载的副本（自己写的、别人的）。
     自己退组或收到别人退组的消息，都只是"这个设备不再和我在同一组"，本地
     数据不动。
   - 不做的删除：连"解除关联才移除"也不做成物理删除。relay 断线、relay 丢库、
     解绑、被踢，全都只影响能不能继续同步；重新配对后按 cursor /
     `resyncEpoch` / 全量 hello 补齐，期间与之后的本地副本都一直可读。

## 兼容与迁移

- 旧目录布局由第 2 条兼容；迁移只复制不移动，出问题可回退。
- 旧 relay：没有 `digestV2`，客户端跳过摘要比较，其余协议不变。
- 新 relay + 旧客户端：relay 同时保留旧的 `digest`（含私有字段值），旧客户端
  的比较行为不变。
- 旧客户端 + 新 relay 的 `digestV2` 只会被忽略。
- **不支持降级**：旧客户端假定磁盘上是密文，它把读到（其实是明文）的行再
  推送时不会 seal。升级后回退旧版本会把明文推上 relay。要回退，得先在
  `workspace/` 之外保留一份旧树的副本（本决定只复制不移动，旧树本就在）。
- 新增 relay 测试（`relay/test/digest.test.ts`）与 Rust 测试
  （`the_public_digest_ignores_private_field_values`）用同一个固定向量锁住两
  边实现，防止以后漂移导致客户端永远全量重拉。

## 后果

- 本地会话不再随 relay 的分组生命周期消失，也不需要"把旧目录搬过去"这类
  人工救援。
- 本地 SQLite 里是明文；relay 与其它设备仍然只看到密文。明文镜像
  （`PlainMirror`）保留，用于读取旧版本留下的、当前 key 打不开的行。
- 一台设备只服务一个安装；同机多账号的旧 `orgs/` 布局仍按账号分目录。
- 两处已知开销暂不处理，条目与做法记在 `docs/registry-sync.md`
  的「Known limits and follow-ups」：全量重拉在 registry 锁内做（几百毫秒的
  停顿）、首次升级的整树拷贝（第一次启动慢，且没有进度可看）。
- 不变量本身有一条回归测试：`crates/engine/tests/local_first.rs` 的
  `local_actions_answer_at_once_while_the_relay_is_a_black_hole` —— relay
  接上连接却不回话时，建会话、改名、归档、pin、入队一条消息都必须在几秒内
  返回；唯一会问 relay 的 `PairingStatus` 也必须在 10 秒内给出本机状态。
- 发给 Cloud 托管会话的带附件消息同样按这条线走：消息和附件引用立刻写进
  本机会话，字节留在 outbox 里后台传到 relay 的附件库，传完才唤醒托管机器。
  托管机器等字节的 15 分钟上限从「附件库第一次说没有这份字节」起算，而不是
  从发送时刻起算——relay 挂一小时后再回来，消息不会一落地就被判过期。
