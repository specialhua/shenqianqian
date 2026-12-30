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

## 90 秒演示

1. 从根目录启动，自动读 fixtures/A.xlsx，右上显示 4 条观察、4 笔可画事件、3 条关系。点击 700000.00 核对 2 条原始付款。
2. 点击“补入 B 样例”。4 条疑似镜像暂不进入确认边。点“查看候选”，核实两条观察，再点“确认本对”。重复一次。现在共 7 条观察、5 笔可画事件、4 条边。点 A → B 的金额，能看到双方 4 行。重复补 B 无新增。
3. 用路径框导入 fixtures/bad.xlsx 测余额异常，再点全部关系，原数据未变。fixtures/double.xlsx 是同日同额两笔，建议独立用命令行空库验证。旧表在 fixtures/legacy，只有命令行显式传 legacy 才启用。
4. 窗口是内存演示，关闭即清空，固定大小，点击金额标签或节点查看明细。当前不支持任意图形避让、拖动、保存画布或真实业务资料。查看候选后若点击图形，必须重新查看再确认。

## 运行完整回归

```sh
sh check.sh
```

脚本先执行 cargo test 与 build，再在临时加密库中跨进程测试 A、保存任务、B、两次确认、重跑和移除 B。只操作脚本新建的临时目录。错误口令用例可能打印 SQLCipher HMAC 错误，这是预期的拒绝，仍应看到每项测试通过和末尾 PASS。需要可用系统字体，离屏测试不启动真实窗口。docs/verification.txt 为验证记录。

## 持久化命令行

从根目录运行 target/debug/ledger DB路径 命令 参数。除 preview 外，口令从标准输入读取一行，拒绝直接在终端回显输入。仅对合成数据运行 check.sh 查看完整例子。请勿将生产口令、数据或个人路径写进脚本、配置及终端历史。样例临时口令不具有业务保密性。

| 命令 | 行为 |
|---|---|
| preview 文件 [legacy] | 不开库，预览并验证，DB路径可填 - |
| add 文件 [legacy] | 首次建库，整批提交，输出 SHA-256 |
| rows / show | 逐观察查看 ID，或查看聚合与未决 |
| pair 行ID1 行ID2 / undo 行ID | 手动建立或解除两端对应，行 ID 形如文件摘要:物理行号 |
| task 名称 锚点行ID 最大跳数 | 新建命名任务，最大跳数 1 至 8，锚点另计 |
| run 名称 | 读当前库重算候选，输出前次修订及结果 |
| delete 批次摘要 CONFIRM | 删除批次及配对，清空运行摘要，失去锚点的任务报错 |

命令行一个文件仅供一个实验范围。不要把新旧两套样例叠加到同一库；同方不同文件的重复尚不能判定。不要对任意已有库执行命令。脚本不依赖 Python。开发时可用 cargo run --locked --offline -p trace-store --example fixtures 重新生成 5 份标准工作簿；新生成文件字节和摘要可能变化，应使用新测试库。

## 目录

- crates/trace-core：金额、镜像、边、路径、布局、区间。
- crates/trace-store：XLSX 读取、SQLCipher、命令行、回归和样例生成器。
- crates/trace-desktop：Slint 界面和 CPU 连线层。
- fixtures：标准空表及合成用例，legacy 下两份保留原 ZIP 的输入。
- fonts：由 Google Fonts 的 [Noto Sans SC](https://github.com/google/fonts/tree/main/ofl/notosanssc) 可变字体实例化为字重 450 的静态字形，改名 Trace Sample SC，源版权和 SIL OFL 1.1 见 fonts/OFL.txt。
- docs：测试记录、界面图、原型对照。未分发循迹源码或资产。正式发布前按锁定版本审查 Slint、加密库及全部第三方组件许可和目标机运行环境。
