# Relay 加密安全审计（2026-12-07）

> 范围：`relay/`（Node 传输层）、`crates/sync/src/cipher.rs`、`crates/client/src/pairing.rs`、
> `crates/engine/src/{pairing,doc_host,workspace_host}.rs`、`crates/rpc/src/device_room.rs`。
>
> 目标：确认「所有数据只在授权配对的设备之间安全传输」这一性质是否成立，
> 也就是：**relay 运营者（或被攻陷的 relay）能不能读到、篡改或冒充任何用户数据。**
>
> 结论先说：**修复前，chat2 的行 / 推送 / checkpoint 确实端到端加密（AES-256-GCM），
> 但 relay 原本仍能通过四条独立路径拿到明文或群组密钥：公钥替换 MITM、
> `register` 任意入组、三类明文侧车（`/tail`、seed checkpoint、`/diff`）、以及
> 6 位匹配码可离线爆破。除此之外，registry 字段、device room（远程 RPC / 终端 /
> 文件）、附件 blob 也全是明文。以上各条本次均已修复；AES-GCM 信封绑定 chat + seq
> （C9），ACP agent 环境变量不再跨设备转发。传输层（C8）按产品决定**不拒绝**用户自配
> 的明文 `http` relay——地址是部署自己的，自建 relay 很可能就是 http——而是启动/保存时
> 明确警告。剩下的 MEDIUM/LOW（C6 的遗留、C8 的明文暴露、C12、C14）见第 4 节。**

---

## 1. 数据通道与加密覆盖矩阵

| 通道 | 承载内容 | 加密 | relay 看到什么 | 位置 |
| --- | --- | --- | --- | --- |
| chat2 行 / 推送 | Loro 更新（消息、命令） | **AES-256-GCM，组密钥**；v2 信封再见 chat_id 绑进 AAD | 密文、seq、设备 id、字节数 | `crates/sync/src/cipher.rs:47`，`chat_client.rs` |
| chat2 checkpoint | 整份会话快照 | **同上**，AAD 绑定 chat_id + seqCovered | 密文 | `doc_host.rs` → `post_chat2_checkpoint` |
| chat2 **seed** checkpoint（s2→chat2 迁移） | 整份初始会话历史 | 修复前**明文** → 本次**已加密** | 修复前：完整快照 | `doc_host.rs:3607` |
| chat2 `/tail` 侧车 | **最近 64 条消息正文** | 修复前**明文** → 本次**已加密** | 修复前：完整正文 | `doc_host.rs:3926` |
| `/diff/{chat}` 侧车 | **完整 patch + 绝对路径 + branch** | 修复前**明文** → 本次**已加密** | 修复前：完整 diff | `diff_sync.rs:1002` |
| registry 行 | 会话标题、`lastMessagePreview`（最近消息前 120 字）、`cwd`、`branch`、`harnessSessionId`、`config` | 修复前**明文** → 本次**敏感字段密封** | 其余字段值 + 密封字段的密文 | `relay/src/db.ts:85`，`crates/doc/src/registry.rs` |
| device room（RPC / 终端 / 文件） | 远程 RPC 参数与返回、终端输出、文件内容、ACP 环境变量（API key）、OAuth code、图片字节 | 修复前**明文** → 本次**帧负载密封** | 帧头（kind、from/to、fromDevice）与长度 | `crates/rpc/src/device_room.rs` |
| 附件 blob | 图片 / 文件字节 | 修复前**明文** → 本次**密封后上传** | 密文、size、sha256（对密文） | `crates/sync/src/attachment_store.rs` |
| 配对 `/pair/*` | 匹配码（POST body）、公钥、包裹的组密钥 | 匹配码本身不上行；wrapped key 加密 | 匹配码校验值、公钥、密文 | `relay/src/pair-routes.ts` |
| 设备 sidecar | repos/branches 快照 JSON | 路由已删除（Workers 遗留，无写入方） | — | `relay/src/server.ts` |
| `/metrics` | 聚合计数（设备数、群组数、行数、字节数） | 默认无鉴权；`NIA_RELAY_METRICS_TOKEN` 设置后要求 Bearer | 运营元数据 | `relay/src/server.ts` |

**本次之后，relay 能看到的只有：** 帧头与路由信息（设备 id、会话 id、kind、长度、
时序）、公钥与组成员资格、密封字段之外的 registry 字段（`id`、`updatedAt`、`pinned` 等），
以及 `/metrics` 的聚合计数。正文、终端、文件、附件、标题、路径、预览、API key 都不再以
明文经过 relay。

---

## 2. 已确认漏洞

### C1 [CRITICAL，已修复] relay 可替换 X25519 公钥，透明 MITM 群组密钥协商

**数据流。** 组密钥 = `HKDF(X25519(joiner_priv, opener_kex_pub))`
（`crates/client/src/pairing.rs:403`）。两端各自从 relay 拿对端的 `kex_pub`：

- joiner 从 `POST /pair/join` 的 `peerKexPub` 拿（`relay/src/pair-routes.ts`，`seedRow.kex_pub`）；
- opener 从 `GET /pair/peers` 的 `kexPub` 拿（`d.kex_pub`）。

`kex_pub` 此前**只要求 32 字节、不与 Ed25519 身份绑定**，relay 可随意改写。
攻击（relay 不需要知道匹配码）：

1. 把 joiner 的 `kex_pub` 换成自己的 `R_pub` → opener 算出 `DH(opener_priv, R_pub)`，
   而 relay 知道 `DH(R_priv, opener_pub)`，**同一把密钥**；
2. 把 join 响应里的 `peerKexPub` 换成自己的 `R2_pub` → joiner 算出 `DH(joiner_priv, R2_pub)`，
   relay 同样知道；
3. 两把密钥不同，但 relay 两把都持有，**逐帧解密再重新封装**转发——两端各自都
   「解得开」，同步完全正常，用户无感。

这就是文档 `docs/plans/2026-12-02-device-pairing.md:305` 声称的「relay never sees it」
被绕过的路径：relay 不持有群组密钥，但它可以让两端各拿到一把**它知道的**密钥。
协议里也没有密钥确认，所以两端无法发现。

**修复（已落地）。**

- 设备用自己的 Ed25519 私钥为 `kex_pub` 签名：`kex_sig = Ed25519_sign(sign_priv, "nia/kex/v1" ‖ kex_pub)`
  （`crates/client/src/pairing.rs:267`，`relay/src/pair-code.ts` 的 `kexAttestationMessage`）。
- relay 在 `/pair/register`、`/pair/join` **校验签名**后才存
  （`relay/src/pair-routes.ts:334`、`:418`），并把 `kex_sig`/`sign_pub` 随 peers、join、revoke 一起下发。
- 客户端每次使用对端 `kex_pub` 前验证：`JoinReceipt::verified_peer_kex`、
  `Peer::verified_kex`、`GroupMember::verified_kex`（`crates/client/src/pairing.rs:736/871`），
  校验「签名有效」且「`sign_pub` 的指纹等于 `device_id`」（relay 也下发 `sign_pub`，
  所以第二条必须自己算，否则 relay 换一份 `sign_pub` 就绕过了）。
- engine 的四处协商/包裹点全部改用 `verified_kex`
  （`crates/engine/src/pairing.rs` 的 join、`agreed_key`、`hand_over`、`deliver`）。

**代价：** 协议不向后兼容（旧客户端不带 `kex_sig`，会被 400）。与文档里既有的
「客户端必须一起升级」的约束一致。

### C1b [CRITICAL，已修复] `POST /pair/register` 可把任意设备写进已存在的组，并清除撤销

这是与 C1 **完全独立**的第二条路径，由 Rust 侧独立审计发现，比 C1 更直接：
`register` 只验证「调用者拥有它提交的公钥」，**从不检查调用者与 `group_id` 有任何关系**
（`relay/src/pair-routes.ts` 的 `register`），随后无条件
`ensureGroup + addMember + setGroupKeySeed`。而 `addMember` 的 UPSERT 是
`ON CONFLICT ... DO UPDATE SET revoked_at = NULL`——撤销墓碑会被清掉。

**利用：**

1. 拿到 group_id。它出现在 `/registry/{group}/ws?token=…`、`/chat2/{chat}/ws` 等 URL 路径里，
   任何反代访问日志都有；**任何曾被撤销的设备天然知道自己原来的 group_id**；relay 数据库里也有。
2. 攻击者生成自己的 Ed25519+X25519 密钥，签 `aud=relay-register` 的 JWT，
   `POST /pair/register {group_id: 目标的 G, sign_pub, kex_pub, kex_sig, verifier, salt}`。
3. relay 把攻击者写成 G 的 live member（若是被撤销设备，撤销被清空）。
4. 组内任一合法设备下次 `sync()` 时，`hand_over`（`crates/engine/src/pairing.rs:652`）
   看到这个新 peer，主动用攻击者的 `kex_pub` 把**当前组密钥**包好投递。
5. 攻击者 `GET /pair/keys` 取回并解包 → 拿到组密钥。

**后果：** 解密 relay 上该组全部 chat2 行与 checkpoint；因为 `sharedGroup` 成立，还能
dial 组内每一台设备的 device room（C4 的全部明文远程能力）；被撤销的设备可以自己
把自己加回来，撤销机制形同虚设。

**修复（已落地）：**

- `register` 现在要求：组不存在 → 允许创建（这正是「开组」）；组已存在 → 调用者必须是
  live member（也就是已配对的设备换新码）。否则 403 `that group belongs to another device`。
  新增 `groupExists`（`relay/src/db.ts`）。
- `setGroupKeySeed` 只在**首次开组**时写入，成员换码不再把 `key_seed` 改指到自己。
- 回归测试三条：外部设备入组被拒、被撤销设备重新 register 被拒、组内成员可以继续开新码。

注意：C1 的 attestation 修不了这条——C1b 的攻击者用自己的合法签名。

**剩余加固（未做）：** `hand_over` 每次 `sync()` 都会对每个非 seed/peer 成员重新投递一次
组密钥，`key_delivered` 只记账、不跳过。register 修好后这条放大面已经关闭；直接改成
「只发给新成员」有真实风险——投递在 1 小时 TTL 内没被领取的设备将永远收不到密钥
（重装、长时间离线）。作为后续优化，不能顺手改。

### C2 [CRITICAL，已修复] 6 位匹配码可被 relay 爆破 → 以 joiner 身份拿到组密钥

匹配码空间 10⁶，relay 存 `PBKDF2-HMAC-SHA256(code, salt, 120_000)`。

- **离线**：拿到 relay 数据库（运营者、备份、入侵）即可枚举。本机实测
  `pbkdf2Sync(120k)` **8.9 ms/次**（Apple silicon，Node/OpenSSL）：整个空间
  单核 **147 分钟**、16 核 **9 分钟**、GPU 分钟级。文档
  `docs/plans/2026-12-02-device-pairing.md:217-219` 的
  「a leaked verifier table does not yield codes to replay」**不成立**。
- **在线**：`findPairCode` 对每个未命中也会跑 PBKDF2；本次修复前限流在查找**之后**，
  错误猜测不计数 → 未认证者可无限扫。10 分钟 TTL 内，16 核机器可以扫完整个空间。
- **后果**：以 joiner 身份 `POST /pair/join`（自带一对新密钥），relay 回 opener 的
  `kex_pub`，攻击者算出 `DH(attacker_priv, opener_pub)`，opener 也会用攻击者的
  `kex_pub` 算出同一把 → **攻击者成为成员、拿到组密钥、可解密并可注入**。
  这不需要 C1，也不需要篡改任何东西。

**修复（已落地）：先加宽到 18 位（2026-12-07），后改回 6 位 + relay 侧 pepper
（2026-12-08）。**

加宽那一版（18 位，10¹⁸ ≈ 60 bit）：

- `crates/client/src/pairing.rs`：`MATCH_CODE_DIGITS = 18`，生成用拒绝采样
  （`OsRng.next_u64()` 落在 10¹⁸ 内，避免取模偏差），read-back 允许空白 / `-` / `.`；
  `LEGACY_MATCH_CODE_DIGITS = 6` 仍被接受，旧码在 10 分钟 TTL 内可正常加入。
- `relay/src/pair-code.ts`：`MATCH_CODE_LEN = 18`，`parseMatchCode` 接受 18 或 6 位
  （`LEGACY_MATCH_CODE_LEN`），其余宽度 400。
- UI：桌面（Settings → Devices 的三行六位方框、输入框的就绪判定按 6/18）、
  onboarding、Android、iOS、`nia login` 全部改为 18 位展示与接受；移动端大字号按
  `chunked(6)` 分组显示。

**后来（2026-12-08）：宽度改回 6 位，把防线从「码空间大」换成「库不是预言机」。**

加宽解决的是枚举成本，但 18 位要人读出、也要人敲进去——这是产品上的硬伤，
而根因不是码有多短，是**拿到库的人能不能验证一个猜测**。改法：

- relay 存 `HMAC-SHA256(pepper, PBKDF2(code, salt))`，pepper 是 relay 自己的
  密钥（`NIA_RELAY_PEPPER`，或 `<database>.pepper`，0600），**不在库里**。
  库因此没有预言机：谁拿到库都验不了猜测，10⁶ 的码空间也无从枚举。离线这一半
  从「贵」变成「不可能」。
- 客户端密码学一行没动：仍算 `PBKDF2(code, salt)` 并上传，仍看不见明文码；
  「relay 从不持有配对码」这条约定反而更严（注册时 relay 见到的也只是 verifier）。
- 代价：pepper 是 relay 唯一的秘密，必须与数据库分开备份；否则「库泄漏无害」
  这条保证作废。轮换 pepper 只作废当时开着的那几分钟的码，组成员与组密钥不受影响。
- 在线猜测仍由 IP 桶 + 错guess计费挡着（10 次/分钟/IP），与本次改动无关。

**仍然成立的边界：** relay 主机被打穿时，pepper 与库同处一台机器，离线枚举重新
可行（PBKDF2 120k ≈ 9 ms/次，GPU 更快）。要覆盖那一档需要 PAKE（opener 在线）
或人工审批，两者都与现有设计决定冲突，未做。
- 为什么保留 PBKDF2：高熵之后枚举已不可行，PBKDF2 不再是安全边际，但它同时是
  「relay 只能存校验值」的既有约定，去掉它需要同时改两端与旧数据兼容，收益不大；
  代价（C6 的 PBKDF2 阻塞）仍在，见下。

**没有采用：** PAKE（SPAKE2/OPAQUE）能保留 6 位，但要求 opener 在线参与握手，
失去「opener 不必在线」的现有性质；恢复审批步骤则与 2026-12-05 的设计决定冲突。

### C3 [HIGH，已修复] registry 明文：标题 + 最近消息正文

`registry_row.fields` 是明文 JSON（`relay/src/db.ts:85`）。写入的 `chats` 行包含：

- `title`（会话标题，通常是用户第一句 prompt 的截断）；
- `lastMessagePreview` = **最近一条消息正文的前 120 字**
  （`crates/engine/src/workspace_host.rs:1046` `note_message`）；
- `cwd`、`branch`、`harnessSessionId`、`harnessSessionCwd`、`config`、`sourceContext`。

文档 `docs/plans/2026-12-02-device-pairing.md:319-327` 说 relay「never a message」——
`lastMessagePreview` 使其不成立。

**修复（已落地）：敏感字段在写入 registry 时封成字符串。**

- `crates/doc/src/registry.rs`：`FieldCodec` 接口（`seal(field, value)` / `open(field, value)`）
  挂在 `RegistryDoc` 上；`private_field(kind, field)` 定义哪些字段属于隐私——
  chats 的 `title` / `cwd` / `branch` / `lastMessagePreview` / `harnessSessionId` /
  `harnessSessionCwd` / `sourceContext` / `checkoutId` / `config`，spaces 的
  `path` / `name` / `githubRepo`，sessions 的 `backgroundTasks` / `waiting`。
  其余字段（`id`、`updatedAt`、`pinned` 等 relay 与路由需要的）保持明文。
- 封在**唯一写入口**：`write()`、`seed_from_workspace()`、`repository_looks::write_look_field()`
  在入 op 前封；读侧 `parse_row` / `row_value` / `chat()` 解开后再交给类型化读取。
- 关键是 `digest_rows` 的整表 FNV-1a 对比：客户端本地副本必须与 relay 存**同样的字节**，
  所以本地副本存密文，只在类型化读取时解。`update_changed()` 比较的是解开后的值，
  避免每次同步都以为字段变了。
- 信封格式 `nseal1:<base64(AES-256-GCM)>`，明文是 `field ‖ 0x00 ‖ value`，
  AAD = 版本字节。带字段名是为了防止 relay 把 `title` 的密文换到 `branch` 下。
  解不开（没有组密钥、密钥不对、字段不符）时返回 `null`，不 panic。
- 兼容：不带 `nseal1:` 前缀的值按明文原样读出——旧数据、旧客户端仍工作，
  下次写该字段时自然变成密文。
- `crates/sync/src/registry_seal.rs`：`GroupFieldCodec` 用一个 `GroupKeySource`
  实现上述编解码，engine（`workspace_host.rs`）与 client（`client.rs`）
  在有组密钥时安装。**设备在组内但还没拿到密钥时（等待 wrapped key 的成员）
  写字段返回 `null`，不再回退成明文**（`in_group() && group_key().is_none()`）。
  这和读侧遇到无密钥时返回 `null` 一致：该窗口内设备本来就看不到这些值。

**第三轮补强（已落地）：非字符串的隐私字段也曾以明文过网。**

- 第一版的 codec 只封字符串：`sourceContext`（仓库绝对路径、分支、commit）、
  `config`（模型与选项）、sessions 的 `backgroundTasks`（后台任务的命令行，
  可能带 token）都是对象或数组，于是原样写进 `registry_row.fields`。
- 现在 `seal` 把**任何** JSON 值写成 JSON 再封，解开时按 JSON 解析回原值，
  字段名仍然一起封（防止跨字段搬运）。
- 为此信封分了两版：`nseal1:` 的明文是裸文本，无法区分「文本」与「看起来像
  JSON 的文本」；`nseal2:` 的明文一律是 JSON。`open` 认两版，旧信封照旧读成文本。
- `private_field` 同时扩到 `sourceContext` / `checkoutId` / `config` 与
  `backgroundTasks` / `waiting`。

### C4 [HIGH，已修复] device room（远程 RPC / 终端）全程明文

`crates/rpc/src/device_room.rs` 原本没有任何加密（`crates/rpc/Cargo.toml` 无 `aes-gcm`）：
`k == "rpc"` 的 payload 直接被 `String::from_utf8_lossy` 当成 JSON 处理（`:734`），
`term` 流同理。relay 因此能看到远程终端输出、命令、RPC 参数与返回值。

而 peer 可调的 RPC 面相当宽（`crates/engine/src/rpc.rs:2450-2592` 的 `forwardable()`，
均不在 `local_only`）：读工作区文件/图片、写文件、读 command 输出、读 tool output、
订阅终端、取 diff、读附件分片、上传分片，以及 **`GET_ACP_AGENT_ENV`——它返回
`KEY=VALUE` 全文、不脱敏（`crates/harness/src/acp_registry.rs:534-544`）**，和
`RELAY_AGENT_LOGIN_CALLBACK`（OAuth `code` 在 path 里）。也就是说 relay（或与 C1b 组合后的
任意「组成员」）能拿到用户的 API key、源码、终端历史与登录 code。

**另：`GET_ACP_AGENT_ENV` / `SET_ACP_AGENT_ENV` 已从 `forwardable()` 移除（已落地）。**
环境变量就是凭证，不该因为「另一台也是配对设备」就跨设备可读可写：远程调用现在
直接被拒，桌面 UI 仍能在本机读写。device room 密封则保证其余 RPC 内容 relay 看不到。

**修复（已落地）：device room 的帧负载用组密钥封，relay 仍是字节管道。**
`nia-rpc` 已依赖 `nia-sync`，直接用 `cipher::seal_with` / `open_with`：

- `HostRelayConfig.group_key` / `LinkCacheConfig.group_key`（`Option<Arc<dyn GroupKeySource>>`，
  默认 `None` 保持旧测试路径）：engine 从 `doc_host.edge()` 拿，client 从
  `credentials.group_key_source()` 拿——两端都读本地 `pairing.json`，不需要在
  device-room URL 上多带 `group`。
- host 侧：`handle_host_frame` 先解 `rpc` / `rpc-chunk` 的 payload 再解析；
  `reply_frames`（含分片与拒绝回应）逐帧封。
- Dial 侧：`DeviceLink` 发 `rpc` 文本前封、收 `rpc` / `rpc-chunk` 后解。
  分片也逐片封，每片各自带 nonce。
- **保持明文**：relay 自己生成/消费的 `" relay"`（错误帧）、`nudge` / `nudgeAck`、
  `echo`，以及帧头（`k`、`from`、`to`、`fromDevice`）——relay 需要它们路由。
- 拿不到组密钥（`awaiting_key`、未配对）时 `group_key` 为 `None`，行为与之前一致；
  正式组内两端都有密钥，因此实际传输总是密封的。
- 回归测试：`crates/rpc/tests/device_room.rs` 的假 relay 记录客户端发出的 payload，
  `peer_rpc_crosses_the_relay_sealed` 断言 `"Echo"` / `"hunter2"` 不出现在线上字节里，
  且往返仍然正确。

### C5 [HIGH，已修复] `/tail` 侧车明文存了最近 64 条消息

`crates/engine/src/doc_host.rs:3926` 把 `materialize_tail` 的 `SessionTail` JSON
**原样 PUT** 到 `/chat2/{chat}/tail`，relay 存进 `chat_blob`。而 `SessionTail.messages`
就是消息正文（`crates/doc/src/schema.rs:2449`）。且这个侧车**当前没有任何读取方**
（`Room::tail()` 标着 `#[allow(dead_code)]`，`ChatTail` RPC 走的是本地
`materialize_tail`），等于纯泄漏。

**修复（已落地）：** 发送前用组密钥封（`doc_host.rs:3934`），读取侧注释改为
「密封信封，先解再解析」。

### C5b [HIGH，已修复] s2→chat2 迁移的 seed checkpoint 明文上传

`crates/engine/src/doc_host.rs:3607` 的 `seed_chat2` 把整份会话 `export_snapshot()`
**原样 POST** 到 `/chat2/{id}/checkpoint?seqCovered=0`，没有 seal；而稳态 checkpoint 走的是
封好的路径。效果是**每一个从旧存储迁移过来的会话，整份初始历史以明文进 relay 的
`chat_blob`**。

修复：seed 与稳态 checkpoint 用同一个信封（`seal_with(group_key, snapshot)`）。
拿不到组密钥时 seed 失败、会话留在 s2 重试——与「组内无密钥必须失败而不是明文发送」
的既有约定一致。

### C5c [HIGH，已修复] `/diff/{chat}` 侧车明文：完整 patch + 绝对路径

`crates/engine/src/diff_sync.rs:1002` 的 `DiffSidecar` 含 `checkout_path`（绝对路径）、
`branch`、`head_sha`、`patch`（完整 diff 文本）与 `files`，原样 POST 到 `/diff/{chat}`，
relay 存进 `chat_blob`（`relay/src/chat-room.ts:586`）。这个侧车与 `/tail` 一样**当前没有
Rust 读取方**，纯泄漏面。

修复：序列化后用组密钥封，content-type 改为 `application/octet-stream`。

### C6 [MEDIUM，已修复] 未认证的 CPU 耗尽 / 在线扫码

- 限流在 `findPairCode` **之后**，错误码不计费 → 无限扫（见 C2）。
- `findPairCode` 对**每个**未过期 code 行跑一次 PBKDF2，且 `pbkdf2Sync` 阻塞
  relay 唯一的线程 → 一个未认证请求就能让所有房间卡住。

**修复（已落地）：** 限流前移到查找之前并计入错误猜测；`MAX_OPEN_CODES = 64`
限制单次请求的扫描量；每次 register/join 先清理过期 code 行（`purgeExpiredCodes`）。
**仍然遗留**：单线程 + 同步 PBKDF2 意味着 64 行 × 8.9 ms ≈ 0.57 s 的最坏阻塞；
根治要把 `pbkdf2` 改成异步（线程池），或按 code 前缀分桶再验证（O(1) 查找）。

### C7 [MEDIUM，已修复] 被撤销设备仍能取走包裹的组密钥

`GET /pair/keys` 只按 `device_id` 过滤，不查组成员资格。撤销后到 TTL（1 小时）之间，
被撤销设备仍能拿到旧组密钥，并用它解密 relay 上所有历史 chat2 行。

**修复（已落地）：** 按 `isMember(group_id, device_id)` 过滤，非成员的投递直接删除
（`relay/src/pair-routes.ts:707`）。

### C8 [MEDIUM，接受的取舍] 明文 relay：配对码与 JWT 可被路径上的人读到

`relay/` 只用 `node:http`（`relay/src/server.ts`），TLS 靠反代。客户端默认地址是
`http://49.235.61.172:27641/`，而 relay 地址本身是**用户/部署可配置**的：自建 relay
在后面挂一条隧道、或跑在私有网络里时，几乎不会自己终止 TLS。所以明文 `http` 必须能用。

**决定（2026-12-07，按产品）：不拒绝，明确警告。**

- 所有客户端路径都按配置连：配对 HTTP（`crates/client/src/pairing.rs::relay_endpoint`
  只校验 scheme 是 http(s)）、WebSocket dial（`nia_sync::dial`）、registry/chat 的
  HTTP 退路、桌面设置页写盘（`apps/zgx/src/auth.rs::checked_relay`）都不再拒绝明文。
  默认地址保持 `http://49.235.61.172:27641/`（见下面的实际状态）。
- 明文时明确说出代价：`nia_sync::dial::warn_if_plaintext` 在构造客户端和引擎启动时
  各警告一次「匹配码与设备令牌明文过网」；桌面 Settings → Devices 在保存明文地址后
  显示警告 Callout；`relay/DEPLOY.md` 有一节讲清暴露面。
- loopback（`localhost` / `127.0.0.0/8` / `::1`）不算明文：流量不出机器。
- 原来的 `NIA_ALLOW_INSECURE_RELAY` / `relay-insecure` 开关已删除（不再需要）。

**为什么可以接受：** 群组密钥、chat2 行/推送/checkpoint、registry 敏感字段、device-room
帧、附件都在应用层用组密钥加密（C1–C5c、C9、C13）。明文传输泄露的是**控制面**：
匹配码（10 分钟内一次有效）与设备 JWT（≤5 分钟）。攻击者拿到能在窗口内入组或冒充设备，
读不到历史密文——但能作为组员读到之后的一切。因此：

- 部署到公网时应让反代终止 TLS（`relay/DEPLOY.md`）；警告就是为此。
- 若要「默认安全」，更好的做法是**默认地址用 https**，而不是拒绝用户输入——本分支
  曾被改成 https 默认，但实测该 relay（`49.235.61.172:27641`）没有 TLS，改成 https
  只会让默认配置连不上，于是回退为 http 默认。

### C9 [MEDIUM，已修复] AES-GCM 的 AAD 只有版本号，密文未绑定上下文

原信封 AAD 只有 `[version]`。同一组内所有 chat 共用一把密钥，所以 relay 可以：

- 把 chat A 的行搬到 chat B（解封成功，内容落错会话）；
- 用旧的 checkpoint 覆盖新的（客户端回滚、丢消息）；
- 重放旧行（Loro 幂等，基本无害）。

**修复（已落地）：v2 上下文绑定信封，旧 v1 只读兼容。**

- `crates/sync/src/cipher.rs`：`CONTEXT_VERSION = 2`，`seal_for(key, context, plaintext)` /
  `open_for`；AAD = `[2] ‖ context`。上下文：
  `chat2_row_context(chat_id)` = `"nia/chat2/row/v1\0" ‖ chat_id`；
  `chat2_checkpoint_context(chat_id, seq_covered)` =
  `"nia/chat2/checkpoint/v1\0" ‖ chat_id ‖ 0x00 ‖ 十进制 seq`。
  `is_sealed` 同时认 v1/v2。
- 客户端 `Actor` 带 `room`；行与推送用 row 上下文封/解，checkpoint 用 checkpoint
  上下文（`seqCovered` 取自服务端 state 的 `checkpointSeq`）。`ChatClient::connect`
  从 URL `…/chat2/{id}/ws` 解析 room；生产路径（engine `doc_host`、client
  `live/room`）显式传 chat id。**WebSocket 与纯 HTTPS 退路（`spawn_offline_sync` 的
  POST/GET）都按同一上下文封/解**——否则只改 socket 一侧会让无 socket 网络上的
  设备读不到 v2 行。
- engine 的稳态 checkpoint（`chat2_checkpoint.rs`）与 s2→chat2 的 seed
  checkpoint（`doc_host.rs`，seqCovered=0）用同一上下文封。
- 兼容：v2 解不开且 payload 看起来是信封时回退按 v1 解一次——升级不能把房间已有
  历史作废。**代价**：v1 旧行/旧 checkpoint 仍可被跨会话搬运，直到房间里全部
  重写一遍；新流量不再有此问题。
- 测试：`cipher.rs` 三条（跨 chat、旧 checkpoint 当新的、两版都像信封）；
  `chat_client` 的端到端密封测试改为按上下文校验。

### C10 [LOW，已修复] `/metrics` 未鉴权

`relay/src/server.ts` 暴露设备数、群组数、成员数、chat 行数/字节数。
本身不含 id 或 payload，但泄露运营规模。

**修复（已落地）**：relay 支持 `NIA_RELAY_METRICS_TOKEN`（或 `RelayOptions.metricsToken`）。
设了就必须带 `Authorization: Bearer <token>`（常数时间比较），没设仍然开放
——私有网络里的自建 relay 不需要再多一道门。

### C11 [LOW，已修复] `/device/{id}/sidecar/*` 明文且无写入方

`relay/src/server.ts` 的 sidecar 路由存的是 repos/branches 快照 JSON，任何配对设备可读。
当前 Rust 侧没有任何调用方（Workers 遗留），属于潜在明文面。

**修复（已落地）**：路由与 `sidecar` 表一起删掉。relay 手上不该留一份明文
的仓库清单；要交换这类快照，走 device room 的密封帧。

### C12 [INFO，设计取舍] 无前向保密

组密钥是长期对称密钥；撤销设备会轮换密钥，但**历史数据仍可用旧密钥解**
（旧 `key_delivery` 在 relay 留 1 小时，relay 上的历史行长期存在）。
撤销的含义是「以后读不到」，不是「以前读不到」。要解决需要每次会话一个密钥 + 定期轮换，
成本很高，当前应作为已知取舍写进 UI/文档。

### C13 [MEDIUM，已修复] 附件明文：blob 存储与跨设备分片传输两条路

- `crates/sync/src/attachment_store.rs:194-233`：附件 PUT/GET `/blob/{chatId}/attachments/{uploadId}`，零加密，relay 落盘。
- peer RPC `UPLOAD_CHUNK` / `READ_ATTACHMENT_CHUNK` / `READ_CHAT_IMAGE_CHUNK`
  （`crates/client/src/live/relay.rs:241-252`，`crates/engine/src/rpc.rs:2587-2590`）：
  文件切片 base64 后作为 RPC 参数明文走 device room。

**修复（已落地）。**

- blob 路：`attachment_store::put/get` 增加 `Option<&dyn GroupKeySource>`；`put` 先封再算
  sha256 / 长度（relay 拿到的 size 与 digest 都是对密文的），`get` 校验 `SHA256_HEADER`
  后 `open_with`。engine（`doc_host_attachments.rs`）与 client（`live/held.rs`）
  从各自的组密钥源传入。
- device room 路：随 C4 自动消失——分片作为 RPC 参数被整帧密封。
- 兼容：拿不到组密钥时（未配对、测试）不封，保持原有行为；读侧用 `is_sealed` 区分——
  旧明文 blob 原样返回，仍可读；看起来是密封信封但用别的密钥封的，拒绝（`Unauthenticated`）。

### C14 [MEDIUM，部分修复] `mergeGroups` 在 join 时合并双方的所有组

`relay/src/db.ts` 的 `mergeGroups`：join 时把 joiner 已有的所有非撤销组、目标组、
以及字典序最小的 survivor 合并成一个。一次配对可能把远超「出示码 + 输入码」两台设备的
其他成员卷进同一组，`sharedGroup` 与 device room 的可见面随之扩大。与 C2 组合时，爆破成功
还能把攻击者自有的组一起并进目标组。

**修复（已落地，密钥面）。** 合并原本会把组密钥**一起丢掉**：survivor 没有密钥时，
join 路由改成用新的一对设备现算一把新密钥，于是被并进来的老成员此前用旧密钥写的行
全部读不出来——他们自己的历史，在他们自己的设备上。设计文档要求的是
「survivor 的密钥包装给加入方」（`docs/plans/2026-12-02-device-pairing.md`
“Auto-grouping (star membership)”），代码做的是另一回事。现在：

- `mergeGroups` 在合并时**保留有密钥那个组的 key_seed / key_peer**（`carryTheGroupKey`）。
  老成员继续用同一把密钥读写；新来的设备像任何别的加入方一样，等一个成员把密钥
  交接给它（`needs_key`），而不是拿一把谁也读不懂的新密钥。
- `crates/engine/src/pairing.rs`：合并后组 id 会变（老组被删掉），设备必须跟着
  relay 走——之前它会一直拿着已经不存在的组 id，把 registry 推进一个不存在的房间。

**仍未收窄的部分（设计取舍）。** 「合并双方所有组、成员取并集」是文档写明的
星形模型：一个设备配对多次，全部设备最终落进同一组，组内共享一切。代价是**信任可传递**：
输入匹配码的那台设备，等于把「我这一侧的所有设备」一并带进组里；反过来，
它自己已有的搭档（D）也会被卷进新组，从而拿到新组的密钥、看到新组的数据。
这不是加密被绕过，而是授权范围在设计上就是传递的。若要收窄，只能改模型本身
（每设备子密钥 / 一个设备多组多密钥），属于新设计，代价见第 4 节第 8 条。

---

## 3. 本次改动清单

**relay/**

- `src/pair-code.ts`：`KEX_ATTESTATION_DOMAIN`、`kexAttestationMessage`、`verifyKexAttestation`；
  `MATCH_CODE_LEN = 18` + `LEGACY_MATCH_CODE_LEN = 6`。
- `src/pair-routes.ts`：
  - **register 拒绝把非成员写进已存在的组（403）**；`key_seed` 只在开组时写；
  - register/join 校验并保存 `kex_sig`；join 响应带 `peerSignPub`/`peerKexSig`；
    peers 与 revoke 带 `signPub`/`kexSig`；
  - `/pair/join` 限流前移并计入错误猜测；
  - `MAX_OPEN_CODES` + `purgeExpiredCodes`；
  - `GET /pair/keys` 校验组成员。
- `src/db.ts`：`device.kex_sig` 列（含旧库 `ALTER TABLE` 迁移）、`upsertDevice`、
  `groupMembers`、新增 `groupExists`。
- `src/server.ts`：HTTP 路由不再接受 `?token=`；`trustProxy` / `NIA_RELAY_TRUST_PROXY`。
- `DEPLOY.md`：systemd 单元加 `NIA_RELAY_TRUST_PROXY=1`。
- `test/device.ts`、`test/pair.test.ts`：设备生成 `kexSig`；新增
  key-attestation、组成员资格（外部入组、撤销后重注册、成员换码）、撤销取密钥、
  开码上限、错误猜测计费七组用例；匹配码解析同时覆盖 6 / 18 / 错误宽度。
  `npm test` 100/100。

**Rust**

- `crates/client/src/pairing.rs`：`DeviceIdentity::kex_attestation[_hex]`、
  `kex_attestation_message`、`verify_kex_attestation`、`verified_kex`；
  `Peer`/`JoinReceipt`/`GroupMember` 增加 `sign_pub`/`kex_sig` 字段与 `verified_kex()`；
  register/join 请求带 `kex_sig`。
- `crates/engine/src/pairing.rs`：四处使用对端 kex 的地方改走 `verified_kex`；测试 fixture 补齐字段；
  匹配码测试改为 18 位。
- `crates/engine/src/doc_host.rs`：`/tail` 侧车与 s2→chat2 **seed checkpoint** 发送前用组密钥封。
- `crates/engine/src/diff_sync.rs`：`/diff` 侧车用组密钥封。
- `crates/engine/src/workspace_host.rs`、`crates/client/src/client.rs`：有组密钥时给 registry 装
  `GroupFieldCodec`。
- `crates/engine/src/doc_host_attachments.rs`、`crates/client/src/live/held.rs`：附件读写带组密钥。
- `crates/engine/src/lib.rs`、`crates/client/src/live/relay.rs`：host / dial 两条 device-room
  链路都从本地组密钥源配置 `group_key`。
- `crates/rpc/src/device_room.rs`：帧负载封/解（含分片与拒绝回应），relay 生成的帧保持明文。
- `crates/doc/src/registry.rs`（含 `repository_looks.rs`）：`FieldCodec`、`private_field`、
  `nseal1:` 前缀；写封读解，digest 仍对密文。
- `crates/sync/src/registry_seal.rs`：`GroupFieldCodec`；`attachment_store.rs` 封/解；
  `Cargo.toml` 加 `base64`。
- `crates/client/src/pairing.rs`：`MATCH_CODE_DIGITS = 18`（拒绝采样生成）、
  `LEGACY_MATCH_CODE_DIGITS = 6`。
- `crates/mobile/src/client_ffi/pairing.rs`、`crates/engine/tests/pairing_relay.rs`：
  测试与文档改为 18 位；iOS Swift 绑定重新生成。
- `apps/nia/src/auth_cli.rs`：`nia login` 提示十八位。
- `apps/zgx/ui/screens/settings/pairing_code.luau`：三行六位方框；
  onboarding 输入提示；locales 中英文案；测试 fixture 更新。

**传输与会话绑定（第二轮）**

- `crates/sync/src/cipher.rs`：`CONTEXT_VERSION = 2`、`seal_for` / `open_for`、
  `chat2_row_context` / `chat2_checkpoint_context`；`is_sealed` 认两版。
- `crates/sync/src/chat_client.rs`：`Actor.room`；行/推送/checkpoint 按上下文封解，
  v1 只读回退；`ChatClient::connect` 从 URL 取 chat id；`connect_via_relay` /
  `connect_with_*` 增加 room 参数（`connect_full` 保留无 room 的测试入口）。
- `crates/engine/src/{chat2_checkpoint,doc_host}.rs`：稳态与 seed checkpoint 用
  checkpoint 上下文封；engine 连接时传 chat id。
- `crates/client/src/live/room.rs`：连接的 room 用 `room.chat_id`。
- `crates/sync/src/dial.rs`：`relay_url_is_secure`（纯判定）+ `warn_if_plaintext`
  （明文时 `tracing::warn!` 一次）。**不拒绝**：地址是部署自己的（C8）。
- `crates/client/src/pairing.rs`：`relay_endpoint` 只要求 scheme 是 http(s)，明文照连。
- `crates/client/src/client.rs`：`Client::new` 对明文 edge 警告一次。
- `crates/engine/src/lib.rs`：启动时对明文 edge 警告一次，edge 照常开启。
- `apps/zgx/src/auth.rs` + Luau `devices.luau` + locales：设置页接受明文地址，
  保存后显示警告 Callout（`settings.relay.plaintext`）。
- `crates/engine/src/rpc.rs`：`GET_ACP_AGENT_ENV` / `SET_ACP_AGENT_ENV` 移出 `forwardable()`。
- `crates/sync/src/registry_seal.rs`：组内无密钥时写字段返回 `null`（fail closed）。
- `crates/rpc/src/device_room.rs`：测试补新的 `group_key` 参数；注释更新。

验证：`nia-client` pairing 31/31、`nia-engine` pairing 12/12 与 diff_sync 33/33、
`nia-rpc` device_room 17/17、`nia-doc` registry 96/96、`nia-sync` cipher/registry_seal/attachment
全部通过、relay 100/100。第二轮：`nia-sync` 172/172（含 cipher 上下文绑定、dial 明文拒绝、registry_seal fail-closed、
跨会话搬行不落盘）、`nia-client` 78/78、`nia-doc` 227/227、
`nia-rpc` 38/38、`nia-engine` `pairing_relay` 3/3 与 lib 1241/1241、
`nia-client` `relay` 19/19、relay `npm test` 100/100。

**第三轮（registry 覆盖 + 合并保密钥 + relay 收口）**

- `crates/doc/src/registry.rs`：`SEALED_FIELD_PREFIX_V2`（`nseal2:`，明文一律 JSON）；
  `private_field` 扩到 chats 的 `sourceContext` / `checkoutId` / `config` 与
  sessions 的 `backgroundTasks` / `waiting`。
- `crates/sync/src/registry_seal.rs`：任何 JSON 值都封成 `nseal2:`；`open` 认
  `nseal2:`（按 JSON 解析）与旧 `nseal1:`（读成文本）。
- `relay/src/db.ts`：`carryTheGroupKey`——合并保留有密钥那个组的 `key_seed` / `key_peer`；
  删除 `sidecar` 表。
- `relay/src/server.ts`：删除 `/device/{id}/sidecar/*` 明文路由；`/metrics` 支持
  `NIA_RELAY_METRICS_TOKEN`（`RelayOptions.metricsToken`，sha256 + `timingSafeEqual` 比较）。
- `crates/engine/src/pairing.rs`：合并后组 id 变了就跟着 relay 走，不再拿着
  已删除的组 id 推 registry。
- `relay/test/pair.test.ts`：新增「合并不换密钥」「metrics 需要 token」；
  `relay/test/device-room.test.ts`：sidecar 用例改为断言路由已不存在。
- 验证：relay `npm test` 102/102；`nia-sync` 176/176；`nia-doc` 227/227。

**第四轮（C8 方向修正：明文 relay 改为「支持 + 警告」）**

前面的 C8 修复曾把非 loopback 的明文 `http` 一律拒绝（配对、dial、engine 启动、
设置页写盘），并用 `NIA_ALLOW_INSECURE_RELAY` / `relay-insecure` 做例外开关。
产品决定推翻这个方向：**relay 地址是用户/部署自己配的，自建 relay 很可能就是 http，
拒绝会让默认配置和自建部署都连不上。** 于是：

- `crates/sync/src/dial.rs`：删掉拒绝逻辑与进程级开关，只留 `relay_url_is_secure`
  （判定）和 `warn_if_plaintext`（明文时警告一次）。
- `crates/client/src/{pairing,client}.rs`、`crates/engine/src/lib.rs`：全部改为「照连 +
  警告」；`crates/env`、`crates/client/src/config.rs` 里的开关字段/函数删除。
- 默认 relay 地址恢复为 `http://49.235.61.172:27641/`（实测该 relay 没有 TLS，
  改 https 只会让默认值连不上）：`crates/cli/src/env.rs`、`crates/client/src/auth.rs`、
  `crates/engine/src/hosted_models.rs`、iOS 兜底、`INDEPENDENCE.md`、`relay/DEPLOY.md`。
- 设置页：`checked_relay` 接受明文；`devices.luau` 在地址是明文的非 loopback 时
  显示 `tone = "warning"` 的 Callout（`settings.relay.plaintext` /
  `plaintext_detail`，中英文），loopback 不显示。
- 测试：`nia-sync` dial 6/6、`nia-client` 78/78、`nia-cli` env 6/6、zgx `auth::` 13/13、
  Luau `settings_relay` 新增「明文照用并警告」「https 不警告」两条。

**第五轮（老设备的 kex 签名：自动补登记）**

C1 的 kex 签名证明是在 register/join 时写进设备行的。升级前就配好对的设备，
行里的 `kex_sig` 是 `NULL`（旧版客户端根本没有这个字段，新 relay 也会 400 拒绝
它的 register）；而新客户端在发组密钥（新设备首次拿密钥、撤销后的 re-key）时会
跳过「无法验证 kex」的对端——这些老设备会在下一次撤销时拿不到新密钥。之前只能
靠「打开一次匹配码」借 register 的副作用补上，但那会顺手开出一个 10 分钟有效的入组码。

- `relay/src/pair-routes.ts`：新增 `POST /pair/attest`（设备 JWT 认证，
  `kex_pub` + `kex_sig` 用已存的 `sign_pub` 验证，`upsertDevice` 更新，不发码、
  不动成员）；`relay/test/pair.test.ts` 三条用例（补登记不发码、别的签名 400、无 bearer 401）。
- `crates/client/src/pairing.rs`：`attest()`。
- `crates/engine/src/pairing.rs`：`sync()` 开头 `attest_key()`——每次进程运行一次，
  只在该设备已有组时发；失败（例如旧 relay 404）只记 debug，不影响同步。
- 升级顺序因此变成：部署新 relay → 升级设备 → 引擎启动时自动补齐，无需用户操作。
- 验证：relay `npm test` 105/105；`nia-client` pairing 32/32；`nia-engine` pairing 13/13；
  `pairing_relay`（对真实 Node relay 的端到端）3/3。

---

## 4. 剩下的工作

本次之后，relay 运营者（或被攻陷的 relay）能拿到的只剩「元数据 + 尚未加固的
MEDIUM/LOW」，以及下面这些**已知兼容窗口**：

1. **v1 信封的只读兼容**：升级前写下的行与 checkpoint 只有版本字节在 AAD 里，
   仍可被跨会话搬运，直到它们被新数据覆盖。新流量是 v2，绑定 chat + seq。
   要彻底关掉需要一次「房间重写 + 拒绝 v1」的协议升级。附件 blob、`/tail`、
   `/diff` 侧车仍用 v1 信封（未绑定 chat/uploadId）——relay 可以把一份 blob 换到
   另一个 uploadId 下，风险低于行/checkpoint，但同样值得在下次协议升级时一并绑定。
2. **device-room 明文只存在于无密钥端**：未配对/等待密钥的端仍按明文收发（这样
   旧客户端仍能工作）；两端都有组密钥时实际传输总是密封的。要完全强制需要
   relay 拒绝无密钥的 device room（协议版本协商）。同样，**升级前的旧客户端**
   仍会按自己的版本写 registry 明文字段——服务端无法替它加密，只能靠升级覆盖。
3. **C6 的遗留**：PBKDF2 仍是同步、O(N) 扫描。匹配码高熵之后在线枚举已不现实，
   但 64 行 × ~9 ms 的最坏阻塞仍在；改成异步线程池或按 code 前缀分桶即可。
4. **C14（`mergeGroups` 收窄）**：密钥面已经修好（合并保留组密钥，见上），剩下的是
   「成员取并集」这个模型本身带来的信任传递：输入匹配码的设备会把已有的搭档一并
   带进组。要收窄就得改模型（一个设备多组、每设备子密钥），不是加密补丁。
5. **C12（无前向保密）**——设计取舍，写进用户可见说明：撤销是「以后读不到」，
   不是「以前读不到」。
6. **C8 的明文暴露**（接受的取舍）：用户自配的明文 `http` relay 会照常连接，
   引擎日志与设置页明确警告。匹配码和 JWT 在窗口内可被路径上的观察者读到；
   历史数据仍是密文。部署到公网时应让反代终止 TLS（`relay/DEPLOY.md`）。
   默认地址目前是 `http://49.235.61.172:27641/`（该 relay 没有 TLS）。
7. C1b 的 `hand_over` 每次都重投递组密钥（`key_delivered` 只记账）是可优化的放大面，
   但直接改成「只发新成员」会让离线超过 TTL 的设备永远拿不到密钥，需单独设计。
8. **多设备共享一把组密钥**：同一组的任何配对设备都能解开该组的历史与其它设备的
   RPC（这是「授权配对设备」的定义）。若未来要区分「可信桌面」与「手机」，需要
   每设备子密钥或按设备派生，属于新设计。
