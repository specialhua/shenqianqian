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

## 90 秒演示、持久加密工作库（P1）、质量复核（P2）与银行原始表引导导入（P2.5）

1. **内存演示（默认入口）**：从根目录或 UOS 应用菜单启动，默认进入内存演示并加载 `fixtures/A.xlsx`（4 条观察、3 条边，关闭清空）。点击 `700000.00` 可核对 2 条原始付款。
2. **显式新建/解锁加密工作库（数据库 v1 + 兼容增量表 `quarantine` / `review_decisions`，向下兼容已有 v1 库及 `ledger` CLI）**：在顶部第 1 行输入库路径与遮蔽口令，点「新建加密库」创建**空白**加密库（绝不自动灌入 A；已存在文件拒绝覆盖），或点「解锁加密库」打开已有库（错误口令拒绝且原文件字节零改动）。
3. **标准合同 XLSX 与银行原始电子流水（XLSX / XLS / CSV）引导导入（P2 / P2.5）**：
   - **标准合同直通**：选择标准合同 v1 `.xlsx` 点击「预览导入」直接进入 P2 预检（展示本方、期间、有效行数、隔离待核数、收支、余额、逐行定位及 SHA-256）。
   - **银行原始表引导映射（独立 `crates/trace-importer`）**：选择非标准 `.xlsx` / `.xls` / `.csv`（含 `fixtures/raw/bank_multisheet.xlsx`、`fixtures/raw/bank_gbk.csv`）点击「预览导入」，自动扫描多 Sheet 角色（如 Sheet1 开户信息自动关联 Sheet2 流水，拆分主账号 `SelfAccount` 与交易卡号 `SelfCard`，支持 `借记卡主账户账号` 提为主账号）、跳过前置抬头与双层分组表头、识别尾部合计行与倒序流水、展示候选列/样本值/冲突、主动排除列（如 `可用余额`/`起息日`）以及自动保留的扩展审计线索列（交易渠道、扩充备注、商户、第三方订单号、对方行名、IP/MAC 等）。**严禁静默落库**：用户可在第 3 行切换工作表、核对并修改「主账号/卡号」「本方户名」「关联卡号」、微调列映射（如 `dir=14`）、开关倒序重排，或点「存标准表」导出标准合同 v1 `.xlsx` 留底；点击「按映射预检」后走同一套 P2 质检与余额链勾稽（支持同日多卡/主账户结息交错时按余额链还原真实入账顺序并保留原表原行号，真差额仍触发余额断点），再点「确认写入」原子提交（点「取消导入」零写入）。
4. **多候选并列复核、锚点任务与删批（P1/P2）**：支持双方镜像与跨批同方重报候选索引（按币种/账户对/金额/日期范围分桶，多候选并列展示、严禁按文件顺序抢占，同批真实双笔不压缩）。点「查看候选」→「上一对/下一对」任选候选，填写复核理由后点「确认同一笔」「标为不同笔」或「撤销复核」；若某方向仍有未决候选，画布边会显示 `(+待核)` 提示。在 A 上保存锚点任务 `sample` 后退出重开、补 B、重复补 B、删 B，结果与 `ledger` 逐字一致。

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
