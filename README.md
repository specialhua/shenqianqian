# 审钱钱（shenqianqian）｜财政资金追踪 v1.2 研发验证包

**只使用虚构数据。** 本包可编译，未通过实际审计业务、UOS 实机或安全验收。先读 ARCHITECTURE-v1.2.md 的实现矩阵，再参照 AGENTS.md 按阶段开发。docs/preview.png 是 Slint 软件渲染结果。

[P4 补充计划｜分析工作台与穿透审计记录](docs/P4-workbench.md) 已分阶段完成 **P4.5（独立原型 `workbench-proto` + 正式主窗口 `shenqianqian` 分栏工作台接入）** 与 **P4.6（项目/流水/人员信息库免内部 ID 管理页、独立身份核实与撤销挂起、数据库升级至 v4）**；P4.7～P4.8 待后续按阶段推进。

## 在 Mac 或 Linux 上打开

进入工程根目录，使用 Rust 1.88+、系统 C 编译器、pkg-config 和 OpenSSL 开发库。Mac 可使用 Xcode 命令行工具与 Homebrew 的 OpenSSL（如 `OPENSSL_DIR=$(brew --prefix openssl)`，或启用 `--features trace-store/vendored-openssl` 静态内嵌 OpenSSL）。Linux 构建机需正常字体和窗口后端。

```sh
cargo fetch --locked
cargo build --locked --offline --workspace
cargo run --locked --offline -p trace-desktop           # 默认启动正式主程序 shenqianqian（default-run）
cargo build --release --locked --offline -p trace-desktop --bin shenqianqian
./target/release/shenqianqian                                   # 启动正式主程序（P4.5 分栏工作台 + P4.6 项目/资料/人员核实管理）
./target/release/shenqianqian --screenshots docs/p45-formal-screenshots  # 离屏生成 7 张正式窗口验收 PNG（含分栏/全屏/窄窗/流水管理/人员核实）
# 保留的 P4.5 资金分析工作台独立交互原型（合成模拟数据）：
cargo build --release --locked --offline -p trace-desktop --bin workbench-proto
./target/release/workbench-proto                                # 启动交互原型窗口
./target/release/workbench-proto --screenshots docs/p45-screenshots      # 离屏生成 6 张原型验收 PNG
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

## 90 秒演示、持久加密工作库（P1）、质量复核（P2）、引导导入（P2.5）、内核加固（P2.6）、关系图查证（P3/P3.1）与跨年项目/人员库/任务差异（P4）

1. **内存演示（默认入口）**：从根目录或 UOS 应用菜单启动，默认进入内存演示并加载 `fixtures/A.xlsx`（4 条观察、3 条边，关闭清空）。点击 `700000.00` 可核对 2 条原始付款。
2. **显式新建/解锁加密工作库（数据库版本 v4，兼容 v1 / v2 / v3 原子迁移与回滚，拒绝未知版本）**：
   - 新建空库直接初始化 **v4** 结构（在 v3 基础上新增 `identity_history` 身份审计留痕表，为 `principals` / `accounts` 增加独立 `identity_status / identity_basis / identity_verified_at / identity_revoked_at / identity_revoke_reason`，为 `review_decisions` 增加 `status / suspended_reason` 挂起复核字段，为 `batch` 增加 `source_filename / quality_summary`）；
   - 打开已有 **v1 / v2 / v3** SQLCipher 库时，在单一 `BEGIN IMMEDIATE` 事务内原子升级至 **v4**（保留全部旧批次、旧复核、旧任务与旧运行，且**旧记录绝不凭已挂接人员或 `confirmed=1` 自动升级为已核实身份**），任意步骤或外键检查失败完整回滚且不留半迁移表；遇到未知高版本（如 `v99`）立即拒绝且原文件字节零改动；
   - 全部写入、人员登记、身份核实/撤销、跨年引用、解除引用、任务保存与重跑均做跨进程修订号原子校验，口令框与证件号框均遮蔽输入，错误口令绝不覆盖文件。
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
   - **碰撞体拖动、避让路由、分级标签与交互控制**：任意节点（含已固定节点）均可自由拖动且保留抓取偏移，仅动被拖节点、他点保持不动，重叠时就近自动避让并保证松手不重叠，补入新批次不移固定点；连线绕开无关节点并尽量减少交叉重合，双向边 `A → B` 与 `B → A` 沿各自右侧法线分离绝不净额抵消；边标签展示金额/笔数/时间（多笔日期范围）并按缩放与拥挤度分级简化，避开节点、其他标签与无关连线；35%~250% 缩放按实际屏幕矩形处理，命中顺序与绘制顺序严格逆序一致；拖动仅做纯几何重排与视口重绘（缓存投影与按需详情）；提供单点「解固此点」、「全解固」、「撤销移动」、主动「整理布局」及「最大化画布 / 恢复画布」。
6. **跨年多项目、四级人员库、任务快照差异与单任务画布持久化（P4）**：
   - **SQL 查询层项目严格隔离与跨年引用**：每个项目仅通过 `project_batches` 显式引用获准批次，候选/复核、身份、稳定事件、任务、运行、画布与派生缓存均按 `project_id` 在 SQL 查询层硬隔离，严禁加载无关项目。跨年引用历史批次时保留原始来源项目与取得时间、须填写引用目的并确认，绝不改写原来源。
   - **解除项目引用与物理删除严格分开**：操作前先预估受影响项目、任务、失效锚点、复核与仍有独立来源支持的共享事件；「解除引用」仅移出当前项目并清本项目派生与运行明细，本机批次仍保留供其他项目使用；「物理删除」彻底清除底层观察并抹净关联运行事件明细（`invalidated_input_deleted` + “输入已删除，无法重现”），严禁历史明细泄露已删数据，失效锚点明确标出。
   - **四级人员库（人员/机构 → 银行账户 → 1账号N卡号 → 原始观察）**：完整证件号仅保存在 SQLCipher 加密库中用于精准同人比对，界面输入遮蔽，公开视图、报告、CLI 与日志全程脱敏且加密库磁盘无明文；同证件号强提示人工确认归并，仅同名无一致证件号严禁自动合并；支持仅给卡号先建账、后续补全主账号且 **零篡改 `obs` 原行**；支持卡有效起止日、来源依据、确认/撤销、空卡号/无卡账户级流水（结息等）单筛；仅已确认且在有效期内的卡-账归属才参与跨卡/主账号候选召回（仍须人工复核）与可选「按人折叠」视图。
   - **任务固定范围、补录影响预检、稳定事件与实算差异、每任务画布恢复**：任务固定批次范围、锚点、规则版本与待补对手；补入新批次（如 B）时先标记待刷新并提示影响（如命中待补对手 B），绝不静默覆盖旧运行；用户显式重跑后写入独立历史快照、保持稳定事件 ID，并实算差异（如新增 `B → C 650000.00 元`、两处证据增加、`A → B` 两笔 `700000.00 元` 金额与笔数不变）；每个任务独立保存与跨重启恢复固定节点坐标、隐藏节点、缩放平移与按人折叠状态，恢复后依然可自由拖动。

7. **正式分栏工作台（P4.5）与免内部 ID 项目资料/强身份核实管理（P4.6）**：
   - **正式主窗口分栏工作台（`shenqianqian`）**：接入真实 `worker / project / scene / 流水事件表 / 任务`，零模拟数据污染；顶栏提供平级双模式（资金往来分析 / 资金穿透分析）与布局切换（上下 / 左右 / 画布全屏 / 流水全屏 / 还原 Esc / 窗口全屏 / 收右栏）；左栏三态收折并在窄窗自动收为图标条，管理子页返回完整恢复分析现场；中央仅保留画布 + 独立可拖动分隔线（双击复位、严禁触发节点拖动）+ 真实流水事件表（独立字号、列宽拖动、横纵滚动）+ 底部单行提示栏；未手动平移缩放时按真实视口含固定宽边标签自动完整适配，并提供一键「适配」按钮，手动调整后切换布局/全屏严格保持原视口与固定点；本机布局偏好与最近工作库路径持久保存于本地配置文件（绝不存口令或业务证据）。
   - **项目/流水/人员免内部 ID 管理与强身份核实（P4.6）**：项目管理支持最近工作库、原生文件选择器、项目列表点击切换与可读名称建项目；流水管理展示原文件名、期间、本方、行数、质量与来源，支持按需加载历史目录勾选引用，解除引用与物理删除分开并预估影响；人员信息库与身份核实严格分离「身份核实状态」与「流水覆盖状态」，新增独立主体/账户核实与撤销留痕（`identity_history`），仅完整证件核验并逐账户确认归属后方允许主体视图按交易日折叠，撤销身份/卡归属立即恢复分列、挂起受影响人工判断（`status='suspended'`）且原始 `obs` 零篡改；对手账户线索基于已解析事件去重、待决单列、逐笔按交易日核验（覆盖跨期换绑与单笔越期）、区分已核主体数/未核本方账户数及收付方向，保留前导零且同号异名/开户行冲突进待核，缺号/缺名/掩码/仅尾号绝不自动串联。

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
| delete 批次摘要 CONFIRM | 物理删除本机批次、观察及全部关联派生明细，失效锚点明确标注 |
| delete-impact 批次摘要 | 预估物理删除对全部项目、任务、失效锚点与共享事件的影响（只读） |
| projects / project-create ID 名称 [年份] [说明] | 查看全部项目或新建跨年隔离项目 |
| project-add 项目ID 文件 [legacy] | 向指定项目导入新批次并建立项目引用 |
| project-batches 项目ID / project-ref-catalog 目标项目 | 查看项目已引用批次或按需查看最小可引用历史批次目录 |
| project-ref-preview / project-ref 目标项目 唯一批次前缀 目的 | 预检或执行跨年显式引用（严禁空前缀或歧义前缀） |
| project-unlink 项目ID 批次摘要 [CONFIRM] | 预估或执行仅从当前项目解除引用（保留本机批次供其他项目使用） |
| project-rows 项目ID [all\|blank\|card:卡号] | SQL 隔离查项目观察行，支持 `blank` 单筛空卡号账户级流水 |
| project-show 项目ID [fold] / project-pair 项目ID 行A 行B [理由] | 查看项目聚合（支持 `fold` 按交易日已确认主体折叠）或项目内复核确认 |
| project-task / project-impact / project-run / project-runs | 项目内保存任务、重跑前影响预检、重跑输出实算差异、查看历史运行 |
| principal-add 项目 名称 person\|org [证件类型] [--id-stdin] [归并ID] | 登记自然人/机构（严禁命令行明文参数传证件号，须 `--id-stdin` 标准输入第二行传入且输出全程脱敏） |
| principals / account-add / account-backfill / account-unlink-principal | 人员库脱敏聚合报表、登记账户、仅卡补主号不改 `obs`、撤销人员-账户关系 |
| card-bind / card-confirm / card-revoke | 1 账号 N 卡号有效期绑定、人工确认（启用跨卡召回）与撤销 |
| canvas-save / canvas-show | 持久化保存或查看单任务画布状态（固定点/隐藏/缩放平移/折叠） |

命令行默认旧命令均作用于 `default` 默认项目以保持向后兼容；多项目、跨年引用与人员库命令通过 `项目ID` 在 SQL 查询层严格隔离。不要把新旧两套样例叠加到同一项目；不要对任意已有生产库执行实验命令。脚本不依赖 Python。开发时可用 cargo run --locked --offline -p trace-store --example fixtures 重新生成 5 份标准工作簿；新生成文件字节和摘要可能变化，应使用新测试库。

## 目录

- crates/trace-core：金额、镜像、边、路径、布局、区间。
- crates/trace-importer：独立电子流水读取与引导映射（XLSX / XLS / CSV、多 Sheet 发现、双声明式规则库 `rules/ledger-rules.toml` + `rules/account-rules.toml` 支持内置与 `SHENQIANQIAN_RULES_DIR` 外置热加载、脱敏银行表头回归库 `tests/bank_profiles/` 与标准合同 v1 导出）。
- crates/trace-store：标准合同校验、SQLCipher、命令行、回归和样例生成器。
- crates/trace-desktop：Slint 界面、后台单写线程、CPU 连线层及 P4.5 独立工作台原型（`src/workbench/`、`src/bin/workbench_proto.rs`）。
- fixtures：标准空表及合成用例；`fixtures/raw/` 下含合成多 Sheet 银行表与 GB18030 CSV 测试样例；`legacy` 下两份保留原 ZIP 的输入。
- fonts：由 Google Fonts 的 [Noto Sans SC](https://github.com/google/fonts/tree/main/ofl/notosanssc) 可变字体实例化为字重 450 的静态字形，改名 Trace Sample SC，源版权和 SIL OFL 1.1 见 fonts/OFL.txt。
- docs：测试记录、界面图、原型对照。未分发循迹源码或资产。正式发布前按锁定版本审查 Slint、加密库及全部第三方组件许可和目标机运行环境。
