#!/bin/bash
# 审钱钱 (shenqianqian) 信创 UOS 离线兼容包构建脚本
# 复用 pdf-ofd-pages 实测方案：cargo-zigbuild + glibc 2.28 + vendored-openssl + dpkg-deb -Zxz
# 用法：COMPAT_ARCH=arm64 bash packaging/build_deb.sh
set -euo pipefail
cd "$(dirname "$0")/.."

NAME="shenqianqian"
ARCH="${COMPAT_ARCH:-${UOS_ARCH:-arm64}}"
GLIBC=2.28
FLAVOR=compat

case "$ARCH" in
    arm64|aarch64)
        TARGET="aarch64-unknown-linux-gnu"
        DEB_ARCH="arm64"
        FLAVOR=uos20
        ;;
    amd64|x86_64)
        TARGET="x86_64-unknown-linux-gnu"
        DEB_ARCH="amd64"
        ;;
    *)
        echo "不支持的架构：${ARCH}（可选 arm64 / amd64）" >&2
        exit 1
        ;;
esac

VERSION=$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\(.*\)"$/\1/p' Cargo.toml | head -n 1 | sed 's/-/~/')
if [[ -z "$VERSION" ]]; then
    echo "无法从 Cargo.toml 解析版本号" >&2
    exit 1
fi

echo "==> 目标架构：${TARGET}.${GLIBC} (deb: ${DEB_ARCH})，版本：${VERSION}"
cargo zigbuild --release --locked \
    -p trace-desktop -p trace-store \
    --features trace-desktop/vendored-openssl,trace-store/vendored-openssl \
    --target "${TARGET}.${GLIBC}"

GUI_BIN="target/${TARGET}/release/${NAME}"
CLI_BIN="target/${TARGET}/release/ledger"
for bin in "$GUI_BIN" "$CLI_BIN"; do
    if [[ ! -f "$bin" ]]; then
        echo "未找到编译产物：$bin" >&2
        exit 1
    fi
done

ROOT=$(mktemp -d)
trap 'rm -rf "$ROOT"' EXIT

install -d \
    "$ROOT/DEBIAN" \
    "$ROOT/usr/bin" \
    "$ROOT/usr/share/applications" \
    "$ROOT/usr/share/$NAME/fixtures" \
    "$ROOT/usr/share/$NAME/fixtures/raw" \
    "$ROOT/usr/share/$NAME/rules" \
    "$ROOT/usr/share/$NAME/fonts" \
    "$ROOT/usr/share/doc/$NAME"

install -m 755 "$GUI_BIN" "$ROOT/usr/bin/$NAME"
install -m 755 "$CLI_BIN" "$ROOT/usr/bin/${NAME}-ledger"
install -m 644 "packaging/${NAME}.desktop" "$ROOT/usr/share/applications/"
install -m 755 "packaging/uos-p0-check.sh" "$ROOT/usr/share/$NAME/uos-p0-check.sh"
install -m 644 fixtures/A.xlsx fixtures/B.xlsx fixtures/bad.xlsx fixtures/double.xlsx fixtures/template.xlsx \
    "$ROOT/usr/share/$NAME/fixtures/"
install -m 644 fixtures/raw/bank_multisheet.xlsx fixtures/raw/bank_gbk.csv \
    "$ROOT/usr/share/$NAME/fixtures/raw/"
install -m 644 crates/trace-importer/rules/ledger-rules.toml crates/trace-importer/rules/account-rules.toml \
    "$ROOT/usr/share/$NAME/rules/"
install -m 644 fonts/TraceSampleSC.ttf "$ROOT/usr/share/$NAME/fonts/TraceSampleSC.ttf"
install -m 644 fonts/OFL.txt "$ROOT/usr/share/doc/$NAME/OFL-fonts.txt"
install -m 644 README.md "$ROOT/usr/share/doc/$NAME/README.md"

cat > "$ROOT/DEBIAN/control" <<EOF
Package: $NAME
Version: $VERSION
Section: utils
Priority: optional
Architecture: $DEB_ARCH
Depends: libc6 (>= $GLIBC), libgcc-s1 | libgcc1, libfontconfig1, libx11-6, libx11-xcb1, libxcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0
Maintainer: specialhua <54681988+specialhua@users.noreply.github.com>
Description: 审钱钱（shenqianqian）离线财政资金追踪工具（UOS 基线验证版）
 面向审计人员的离线单机财政资金追踪工具，支持标准 XLSX 流水核验、
 SQLCipher 加密工作库、双边镜像复核与有向关系图证据下钻。
 本安装包为 P0/M0 UOS 纯软件渲染验证包，仅用于合成样例测试。
EOF

chmod 755 "$ROOT"
mkdir -p dist
OUT="dist/${NAME}_${VERSION}_${FLAVOR}_${DEB_ARCH}.deb"
# UOS 的 dpkg 需要 xz 压缩，不兼容 zstd
dpkg-deb --root-owner-group -Zxz --build "$ROOT" "$OUT"
echo "==> 已生成 UOS 兼容安装包：$OUT"
ls -lh "$OUT"
