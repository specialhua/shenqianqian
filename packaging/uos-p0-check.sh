#!/bin/sh
# 审钱钱 (shenqianqian) P0 UOS 离线验收脚本（仅使用虚构合成样例）
set -eu

SHARE="/usr/share/shenqianqian"
OUT_DIR="${HOME}/shenqianqian-p0-test"
REPORT="${OUT_DIR}/p0-report.txt"
COPY_DB="${OUT_DIR}/synthetic-probe.db"
mkdir -p "$OUT_DIR"

{
    echo "============================================================"
    echo "审钱钱 (shenqianqian) P0 UOS 离线基线验证报告"
    echo "时间：$(date '+%Y-%m-%d %H:%M:%S %z')"
    echo "============================================================"
    echo ""
    echo "[1/3] 环境诊断 (--probe)"
    shenqianqian --probe
    echo ""
    echo "[2/3] 合成加密库自检 (--crypto-test)"
    shenqianqian --crypto-test "$COPY_DB"
    echo ""
    echo "[3/3] CLI 跨进程回归 (A -> A+B -> 错口令拒绝 -> 删 B 恢复 A)"
    TMPDIR=$(mktemp -d)
    trap 'rm -rf "$TMPDIR"' EXIT
    lcmd() {
        printf '%s\n' 'synthetic-demo-only' | shenqianqian-ledger "$TMPDIR/flow.db" "$@"
    }
    lcmd add "$SHARE/fixtures/A.xlsx"
    hashA=$(lcmd rows | head -n 1 | cut -d: -f1)
    lcmd task sample "$hashA:2" 3
    lcmd run sample
    lcmd add "$SHARE/fixtures/B.xlsx"
    hashB=$(lcmd preview "$SHARE/fixtures/B.xlsx" | head -n 1 | cut -d' ' -f1)
    lcmd pair "$hashA:3" "$hashB:2"
    lcmd pair "$hashA:5" "$hashB:3"
    lcmd run sample > "$TMPDIR/after"
    cat "$TMPDIR/after"
    grep -q 'B → C  650000.00 元' "$TMPDIR/after"
    if printf '%s\n' 'wrong-key' | shenqianqian-ledger "$TMPDIR/flow.db" show >/dev/null 2>&1; then
        echo "FAIL: 错误口令未被拒绝"
        exit 1
    else
        echo "错误口令拒绝测试：PASS"
    fi
    lcmd delete "$hashB" CONFIRM
    lcmd run sample > "$TMPDIR/removed"
    if grep -q 'B → C' "$TMPDIR/removed"; then
        echo "FAIL: 删除 B 后仍残留 B → C"
        exit 1
    fi
    echo "CLI 跨进程回归：PASS (A -> A+B -> A)"
    echo ""
    echo "============================================================"
    echo "后续人工 GUI 验证项（请启动桌面程序 shenqianqian 逐项确认）："
    echo "  1. 从应用菜单或终端启动 shenqianqian，确认无缺字/方块字；"
    echo "  2. 点击『环境诊断』，核对窗口后端与缩放比例，验证 Ctrl+A / Ctrl+C 复制；"
    echo "  3. 在顶部路径输入框测试中文输入法候选框位置及全选复制路径；"
    echo "  4. 点击 700000.00 核对 2 行原行，再点『补入 B 样例』->『查看候选』->『确认本对』(2次)，点 A→B 核对 4 行；"
    echo "  5. 将下列合成加密库文件拷到第二台获准 UOS 设备运行校验："
    echo "     副本路径：$COPY_DB"
    echo "     第二台设备命令：shenqianqian --verify-copy \"$COPY_DB\""
    echo "============================================================"
} | tee "$REPORT"

echo ""
echo "报告已保存至：$REPORT"
