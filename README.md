# 审钱钱（shenqianqian）｜财政资金追踪 v1.2 研发验证包

**只使用虚构数据。** 本包可编译，未通过实际审计业务、UOS 实机或安全验收。先读 ARCHITECTURE-v1.2.md 的实现矩阵，再参照 AGENTS.md 按阶段开发。docs/preview.png 是 Slint 软件渲染结果。

## 在 Mac 或 Linux 上打开

进入工程根目录，使用 Rust 1.88+、系统 C 编译器、pkg-config 和 OpenSSL 开发库。Mac 可使用 Xcode 命令行工具与 Homebrew 的 OpenSSL（如 `OPENSSL_DIR=$(brew --prefix openssl)`，或启用 `--features trace-store/vendored-openssl` 静态内嵌 OpenSSL）。Linux 构建机需正常字体和窗口后端。

```sh
cargo fetch --locked
cargo build --locked --offline --workspace
cargo run --locked --offline -p trace-desktop
```

## UOS ARM64 离线兼容包（P0 / M0）

参考 `pdf-ofd-pages` 实测方案，在 macOS/Linux 上可通过 `cargo-zigbuild`、`zig`、`dpkg-deb` 与 `aarch64-unknown-linux-gnu` target 本地交叉构建面向统信 UOS V20（glibc 2.28、纯软件渲染、静态内嵌 OpenSSL/SQLCipher）的离线 `.deb`：

```sh
COMPAT_ARCH=arm64 bash packaging/build_deb.sh
# 产物：dist/shenqianqian_<版本>_uos20_arm64.deb
```

拷至离线 UOS 目标机后的安装与 P0 验证命令（仅使用合成样例）：

```sh
sudo dpkg -i shenqianqian_*_uos20_arm64.deb
sh /usr/share/shenqianqian/uos-p0-check.sh      # 采集环境、SQLCipher 自检与 CLI 回归，生成 ~/shenqianqian-p0-test/
shenqianqian                                    # 启动桌面界面测试中文字形、输入法、点击金额与环境诊断
# 将 ~/shenqianqian-p0-test/synthetic-probe.db 拷至第二台获准 UOS 设备后执行：
shenqianqian --verify-copy /路径/synthetic-probe.db
```

默认在统信 UOS 同时存在 `DISPLAY` 与 `WAYLAND_DISPLAY` 时优先走 `X11 / XWayland`（失败自动回退 Wayland），也可用 `SHENQIANQIAN_WINDOW_BACKEND=wayland|x11` 手动对比。若系统后端未选中软件渲染，可在启动前执行 `export SLINT_BACKEND=winit-software`。若系统默认 sans-serif 只有 WOFF2，可参考 `docs/fontconfig-linux.example`。

## 90 秒演示、持久加密工作库（P1）、质量复核（P2）、引导导入（P2.5）、内核加固（P2.6）与关系图查证（P3）

1. **内存演示（默认入口）**：从根目录或 UOS 应用菜单启动，默认进入内存演示并加载 `fixtures/A.xlsx`（4 条观察、3 条边，关闭清空）。点击 `700000.00` 可核对 2 条原始付款。
2. **显式新建/解锁加密工作库（数据库版本 v2，兼容 v1 事务迁移与回滚，拒绝未知版本）**：
   - 新建库直接初始化 v2 结构（含结构化 `batch` / `obs`、`quarantine`、`review_decisions`、`review_history`、`schema_migrations`）；
   - 打开已有 v1 库时在单一 `BEGIN IMMEDIATE` 事务内自动升级至 v2，任意步骤失败自动回滚且不留半迁移表；遇到未知高版本（如 `v99`）立即拒绝且原文件字节零改动；
   - 全部写入与任务重跑均做跨进程修订号原子校验，口令框遮蔽且错误口令绝不覆盖文件。
3. **标准合同 XLSX 与银行原始电子流水（XLSX / XLS / CSV）统一质检与引导导入（P2 / P2.5 / P2.6）**：
   - **统一质检与余额链判定**：标准合同 XLSX 与银行原始表内存直检共用同一套校验与同日余额链引擎，明确区分原序 (`orig_seq`) / 时间 (`stamp`) / 账面序 (`ledger_seq`) 且持久化重开一致；严格区分「顺序/唯一闭环」「缺余额未验 `Unverified`」「多解 `BALANCE_CHAIN_AMBIGUOUS`（含原序可闭合但同日缺时有可交换回路）」「真实断点 `BALANCE_BREAK`」「步数预算耗尽 `BALANCE_CHAIN_BUDGET_EXHAUSTED`」，绝不对无余额或顺序未证记录宣称闭环并赋 `ledger_seq`。
   - **红线拦截与防绕过**：逐行强制单币种 CNY（混币阻断）、金额与余额列单位一致、文本与 Excel 浮点超分精度拒绝（`SUB_CENT_PRECISION`）、未确认多卡禁止自动合账（`UNCONFIRMED_MULTI_CARD`）、含公式或阻断项时严禁借「存标准表 / `convert`」导出纯值绕过质检；`SHENQIANQIAN_RULES_DIR` 配置错误时显式报错（禁止静默回退内置规则）并记录实际规则 SHA-256 摘要。
   - **批次来源分离与防重入**：独立记录原件摘要 (`source_hash`)、工作表 (`sheet_name`)、解析批次 ID、映射版本与规则摘要，支持同文件多 Sheet 独立入库、重复导入幂等，以及防止“原表直导 + 转标准 XLSX 重导”造成重复；结构化保存来源定位、卡号、对方行、银行参考号与扩展字段。
4. **分层多证据复核、复核历史追踪与索引优化（P2 / P2.6）**：
   - 同方跨批重报与双方镜像分层，单笔事件支持 1/2/3/4+ 条证据：`A+B` 已确认镜像后保留确定边 100 元 1 笔，仅额外单条跨批重复 `A2` 待核（`A2` 先导与后补一致），确认重报后 3 证据只计 100；先确认同方重报而尚未确认镜像时双方保守待核；正反序确认、撤销、删批、四证据及同批真实双笔均正确；
   - 所有确认、标不同笔、撤销与删批级联影响均持久留痕至 `review_history`；
   - 候选桶采用日期窗口滑窗扫描，`forward` 采用按付款方日期升序索引 + 二分定位（合成 6,000 行/事件与 1,200 行持久化规模测试已通过；UOS 实机大规模耗时待实测）。
5. **关系图三层独立投影与交互查证（P3 / P3.1）**：
   - **三层独立投影与截断一致统计**：状态栏独立统计「全项目 → 任务命中 → 筛选 → 已绘制 / 未绘制」按事件 ID 去重后的笔数与发生额；超限截断（默认 40 点 / 120 边）时同时显示实际已绘制与未绘制的点数、边数、笔数与金额，点击节点展开的收支明细与画布已绘制/未绘制口径严格一致；选中节点点「隐节点」仅从画布可见视图隐藏，绝不改变全项目、任务输入或账簿取得状态。
   - **账簿取得状态与组合筛选校验**：节点“已取得本方账簿 / 本方账簿待调取”状态严格取自项目全量证据，不随筛选、任务范围或隐藏节点改变；第 6 行支持关键字、起止公历日期、最小/最大金额组合筛选并保留匹配理由（绝不用姓名自动连边），日期非法（如 `2025-02-30`）、起日晚于止日或最小金额大于最大金额时拦截提示并完整保留原画布。
   - **碰撞体拖动、避让路由、分级标签与交互控制**：任意节点（含已固定节点）均可自由拖动且保留抓取偏移，仅动被拖节点、他点保持不动，重叠时就近自动避让并保证松手不重叠，补入新批次不移固定点；连线绕开无关节点并尽量减少交叉重合，双向边 `A → B` 与 `B → A` 沿各自右侧法线分离绝不净额抵消；边标签展示金额/笔数/时间（多笔日期范围）并按缩放与拥挤度分级简化，避开节点、其他标签与无关连线；35%~250% 缩放按实际屏幕矩形处理，命中顺序与绘制顺序严格逆序一致；拖动仅做纯几何重排与视口重绘（缓存投影与按需详情）；第 7 行提供单点「解固此点」、「全解固」、「撤销移动」、主动「整理布局」及「最大化画布 / 恢复画布」。长期事件 ID 与跨重启画布持久化留待 P4（本阶段不改数据库 `v2` 结构）。

## 运行完整回归

```sh
sh check.sh
```

脚本先执行 cargo test 与 build，再在临时加密库中跨进程测试 A、保存任务、B、两次确认、重跑和移除 B。只操作脚本新建的临时目录。错误口令用例可能打印 SQLCipher HMAC 错误，这是预期的拒绝，仍应看到每项测试通过和末尾 PASS。需要可用系统字体，离屏测试不启动真实窗口。docs/verification.txt 为验证记录。

## 持久化命令行

从根目录运行 target/debug/ledger DB路径 命令 参数。除 preview 外，口令从标准输入读取一行，拒绝直接在终端回显输入。仅对合成数据运行 check.sh 查看完整例子。请勿将生产口令、数据或个人路径写进脚本、配置及终端历史。样例临时口令不具有业务保密性。

| 命令 | 行为 |
|---|---|
| inspect-raw 文件 [表号] | 不开库，扫描银行原始 XLSX / XLS / CSV 结构、开户信息页与字段映射候选，DB路径可填 - |
| convert 原文件 输出.xlsx [本方账号] [列微调] | 按确认映射将原始表转换为标准合同 v1 XLSX 留底，DB路径可填 - |
| preview 文件 [legacy] | 不开库，预览并验证标准表，DB路径可填 - |
| add 文件 [legacy] | 首次建库，整批提交，输出 SHA-256 |
| rows / show | 逐观察查看 ID，或查看聚合与未决 |
| pair 行ID1 行ID2 / undo 行ID | 手动建立或解除两端对应，行 ID 形如文件摘要:物理行号 |
| task 名称 锚点行ID 最大跳数 | 新建命名任务，最大跳数 1 至 8，锚点另计 |
| run 名称 | 读当前库重算候选，输出前次修订及结果 |
| delete 批次摘要 CONFIRM | 删除批次及配对，清空运行摘要，失去锚点的任务报错 |

命令行一个文件仅供一个实验范围。不要把新旧两套样例叠加到同一库；同方不同文件的重复尚不能判定。不要对任意已有库执行命令。脚本不依赖 Python。开发时可用 cargo run --locked --offline -p trace-store --example fixtures 重新生成 5 份标准工作簿；新生成文件字节和摘要可能变化，应使用新测试库。

## 目录

- crates/trace-core：金额、镜像、边、路径、布局、区间。
- crates/trace-importer：独立电子流水读取与引导映射（XLSX / XLS / CSV、多 Sheet 发现、双声明式规则库 `rules/ledger-rules.toml` + `rules/account-rules.toml` 支持内置与 `SHENQIANQIAN_RULES_DIR` 外置热加载、脱敏银行表头回归库 `tests/bank_profiles/` 与标准合同 v1 导出）。
- crates/trace-store：标准合同校验、SQLCipher、命令行、回归和样例生成器。
- crates/trace-desktop：Slint 界面、后台单写线程和 CPU 连线层。
- fixtures：标准空表及合成用例；`fixtures/raw/` 下含合成多 Sheet 银行表与 GB18030 CSV 测试样例；`legacy` 下两份保留原 ZIP 的输入。
- fonts：由 Google Fonts 的 [Noto Sans SC](https://github.com/google/fonts/tree/main/ofl/notosanssc) 可变字体实例化为字重 450 的静态字形，改名 Trace Sample SC，源版权和 SIL OFL 1.1 见 fonts/OFL.txt。
- docs：测试记录、界面图、原型对照。未分发循迹源码或资产。正式发布前按锁定版本审查 Slint、加密库及全部第三方组件许可和目标机运行环境。
