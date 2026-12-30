# P0｜统信 UOS ARM64（麒麟 990）基线实测结果表

> 仅使用虚构合成样例（`fixtures/A.xlsx`、`fixtures/B.xlsx`）。个人主目录路径已脱敏为 `/home/<user>`。

## 1. 目标机实测环境（2026-12-30 / 2026-12-31）

| 项目 | 实测值 |
|---|---|
| 软件包 | `shenqianqian_1.2.0_uos20_arm64.deb`（`dpkg-deb -Zxz`，11 MB） |
| 操作系统 | `UnionTech OS Desktop 20 Pro` |
| 内核与架构 | `Linux 4.19.71-arm64-desktop aarch64`（Rust `aarch64`，8 核） |
| CPU / 内存 | `HUAWEI Kirin 990` / 总计 7.63 GB |
| glibc | `glibc 2.28` |
| 动态库 (`ldd /usr/bin/shenqianqian`) | 共 7 项，缺失 0 项（`linux-vdso.so.1`、`/usr/lib/libzfh.so`、`libm.so.6`、`libc.so.6`、`libpthread.so.0`、`libdl.so.2`、`/lib/ld-linux-aarch64.so.1`） |
| 会话环境 | `XDG_SESSION_TYPE=wayland`，`DISPLAY=:0`，`WAYLAND_DISPLAY=wayland-0` |
| 输入法环境 | `QT_IM_MODULE=fcitx`，`GTK_IM_MODULE=fcitx`，`XMODIFIERS=@im=fcitx` |
| Slint 窗口后端与渲染器 | 自动选中 `X11 / XWayland (UOS 兼容优先)` + `纯软件渲染 (winit-software)` |
| 窗口缩放 | `1.25x (125%)` |
| 字体加载 | 随包静态字体 `/usr/share/shenqianqian/fonts/TraceSampleSC.ttf`（系统默认 `sans-serif` 为 `NotoSansCJK-Regular.ttc`） |
| 加密引擎 | `SQLCipher 4.6.1 community` + `vendored-openssl`（静态内嵌，零外部 `libssl/libcrypto` 依赖） |

## 2. P0 验收项结果表

| 验收项 | 状态 | 实测记录与证据 |
|---|---|---|
| 离线 `.deb` 安装与启动 | **通过** | UOS ARM64 成功安装，CLI 与桌面 GUI 均可正常启动，缺失动态库 0 项 |
| 中文字形渲染（无方块字/缺字） | **通过** | 随包 `TraceSampleSC.ttf` 在 125% 缩放下正常显示，无字形缺失 |
| GUI「环境诊断」与文本复制 | **通过** | 在 125% 缩放 XWayland 下正常采集系统/glibc/动态库/缩放/SQLCipher 信息并复制到文本文件 |
| 合成加密库新建、非明文校验、错口令拒绝、正确口令重开 | **通过** | CLI `--crypto-test` 与 GUI「加密库自检」均 PASS；文件头非 `SQLite format 3`，错口令被拒绝，`integrity_check` / `foreign_key_check` / `cipher_integrity_check` 全通过，内容核对 4 条观察 / 3 条边 / `A → B = 700000.00 元` |
| CLI 跨进程加密回归（`A -> A+B -> 错口令拒绝 -> 删 B 恢复 A`） | **通过** | `sh /usr/share/shenqianqian/uos-p0-check.sh` 输出 `CLI 跨进程回归：PASS (A -> A+B -> A)` |
| 关闭后的合成库副本异机恢复与错口令拒绝 | **跨平台通过（第二台 UOS 待实测）** | 麒麟 990 关闭后的 `synthetic-probe.db`（61,440 字节）拷贝至 macOS arm64，执行 `--verify-copy` 校验 PASS（非明文、错口令拒绝、三项完整性通过、数据一致）；两台获准 UOS 机互开保留 **待实测** |
| 中文输入法候选框（fcitx）与输入 | **通过** | 顶部 `LineEdit` 输入中文时 `fcitx` 候选框正常弹出且跟随光标，可正常录入中文 |
| 125% 缩放下 GUI 按钮与镜像逐笔确认 | **通过** | 实测补 B 后第一次「确认本对」确认 60 万，画布即时显示 `A → B 600000.00 · 1 笔`（未确认的 10 万仍在待核区不计入边）；再次点「查看候选」提示 `A → B 100000.00 元`，再确认一次后归并显示 `700000.00 · 2 笔`（4 行双方证据） |
| P1 持久加密工作库 GUI 全流程（麒麟 990 UOS 实机） | **通过** | 已在离线 UOS 实机完成新建空库、遮蔽口令、预检/取消、导入 A、保存锚点、退出重开、补 B、重复补 B、确认双边镜像、删 B 重跑全流程验证，运行正常 |
| P2 质量核验与多候选复核（麒麟 990 UOS 实机） | **通过** | 125% 缩放下 4 行工具栏排版正常；旧 v1 加密库无缝解锁兼容；多候选并列切换/填中文理由/确认同一笔/`(+待核)` 边标签/标为不同笔/撤销均符合预期；`bad.xlsx` 余额断点精准定位全批暂缓；`double.xlsx` 同日同额双笔保留 20 万未压缩 |
| 100/300 节点拖动帧时基准 | **待实测** | 留待 P3 关系图实现缩放/拖拽后在麒麟 990 上补测 |

## 3. 发现的细节与改进记录

- **`--verify-copy` 应对副本保持只读隔离**：当前 `verify_encrypted_copy` 校验时会调用 `db.run("p0-sample")` 回写 `runs` 表，导致校验后文件 SHA-256 变化。后续（P1 或下次发包前）应按架构第 7.3 节第 4 步改为先拷到临时隔离副本再执行重跑，保证源接收件哈希原封不动。
- **待核镜像画布提示可更直观（P2/P3 UX 优化项）**：当 `A → B` 有 2 对镜像、已确认第 1 对（60 万）而第 2 对（10 万）仍在待核区时，边上只显示已确认的 `600000.00 · 1笔`（逻辑正确，防重复计数），后续可在界面提示或边标签上附带待核数量提示，避免审计人员误以为少了 10 万。
