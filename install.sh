#!/bin/bash
set -e

GITHUB_REPO="EasyTier-Pro/installer"
GITEE_REPO="easytier/easytier-pro-installer"

# 优先从 gitee 下载，失败回退到 github
RELEASE_API_BASE="https://gitee.com/api/v5/repos"
RELEASE_DOWNLOAD_BASE="https://gitee.com"
REPO="$GITEE_REPO"

# 检测 OS
detect_os() {
    case "$(uname -s)" in
        Linux*)     echo "linux";;
        Darwin*)    echo "macos";;
        FreeBSD*)   echo "freebsd";;
        CYGWIN*|MINGW*|MSYS*) echo "windows";;
        *)          echo "unknown";;
    esac
}

# 读取当前 shell 的 ELF 字节，uname -m 无法区分同一 CPU 的用户态 ABI。
shell_elf_byte() {
    local exe=${BASH:-/proc/$$/exe} value
    value=$(od -An -tu1 -j "$1" -N 1 "$exe" 2>/dev/null) ||
        value=$(hexdump -s "$1" -n 1 -e '1/1 "%u"' "$exe" 2>/dev/null) || return 1
    [ -n "$value" ] || return 1
    printf '%d\n' "$value"
}

arm_uses_soft_float() {
    local flags
    # 32 位小端 ARM ELF 的 e_flags 第二字节。0x02 是 soft-float，0x04 是 hard-float。
    flags=$(shell_elf_byte 37) || return 1
    [ "$((flags & 6))" -eq 2 ]
}

# 检测架构
detect_arch() {
    local arch
    arch=$(uname -m)
    case "$arch" in
        x86_64|amd64)       echo "x86_64";;
        aarch64|arm64)
            if [ "$OS" = "windows" ]; then echo "arm64"; else echo "aarch64"; fi;;
        armv7|armv7l)
            if arm_uses_soft_float; then echo "armv7"; else echo "armv7hf"; fi;;
        armv6l)
            if arm_uses_soft_float; then echo "arm"; else echo "armhf"; fi;;
        armv5tel|armel|arm) echo "arm";;
        i686|i386)          echo "i686";;
        riscv64)            echo "riscv64";;
        loongarch64)        echo "loongarch64";;
        mips)
            # EI_DATA = 1 表示小端，部分内核在小端机器也会返回 mips。
            if [ "$(shell_elf_byte 5 || true)" = "1" ]; then echo "mipsel"; else echo "mips"; fi;;
        mipsel)             echo "mipsel";;
        *)                  echo "unknown";;
    esac
}

OS=$(detect_os)
ARCH=$(detect_arch)

if [ "$OS" = "unknown" ]; then
    echo "错误：不支持的操作系统: $(uname -s)"
    exit 1
fi

if [ "$ARCH" = "unknown" ]; then
    echo "错误：不支持的架构: $(uname -m)"
    exit 1
fi

if [ "$OS" = "freebsd" ]; then
    echo "错误：FreeBSD 暂无预编译二进制文件，请从源码编译安装。"
    exit 1
fi

# 下载工具检测
download_cmd() {
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$1" -o "$2"
    elif command -v wget >/dev/null 2>&1; then
        wget -q "$1" -O "$2"
    else
        echo "错误：需要 curl 或 wget 来下载文件"
        exit 1
    fi
}

# 获取最新版本
echo "正在查询最新版本..."
LATEST=$(download_cmd "$RELEASE_API_BASE/$REPO/releases/latest" /dev/stdout | grep -o '"tag_name":"[^"]*"' | head -n 1 | cut -d'"' -f4)
if [ -z "$LATEST" ]; then
    echo "gitee 获取失败，尝试 github..."
    RELEASE_API_BASE="https://api.github.com/repos"
    RELEASE_DOWNLOAD_BASE="https://github.com"
    REPO="$GITHUB_REPO"
    LATEST=$(download_cmd "$RELEASE_API_BASE/$REPO/releases/latest" /dev/stdout | grep -o '"tag_name":"[^"]*"' | head -n 1 | cut -d'"' -f4)
    if [ -z "$LATEST" ]; then
        echo "错误：无法获取最新版本信息"
        exit 1
    fi
fi

# 确定文件名
if [ "$OS" = "windows" ]; then
    ASSET="easytier-pro-installer-${OS}-${ARCH}.exe"
    BIN_NAME="easytier-pro-installer.exe"
else
    ASSET="easytier-pro-installer-${OS}-${ARCH}"
    BIN_NAME="easytier-pro-installer"
fi

URL="$RELEASE_DOWNLOAD_BASE/$REPO/releases/download/$LATEST/$ASSET"

# 安装目录
INSTALL_DIR="${INSTALL_DIR:-$HOME/.local/share/easytier-pro-installer}"
mkdir -p "$INSTALL_DIR"
DEST="$INSTALL_DIR/$BIN_NAME"
VERSION_FILE="$DEST.version"

# 检查本地缓存
if [ -f "$DEST" ] && [ -f "$VERSION_FILE" ]; then
    LOCAL_VERSION=$(cat "$VERSION_FILE" 2>/dev/null || true)
    if [ "$LOCAL_VERSION" = "$LATEST" ]; then
        echo "本地已是最新版本 $LATEST，跳过下载"
        exec "$DEST" "$@"
    fi
fi

# 下载
echo "目标路径: $DEST"
echo "正在下载 $ASSET ($LATEST)..."
echo "  来源: $URL"

TMP_DEST="$DEST.tmp.$$"
download_asset() {
    if command -v curl >/dev/null 2>&1; then
        curl -fSL --progress-bar "$1" -o "$TMP_DEST"
    else
        wget -q --show-progress "$1" -O "$TMP_DEST"
    fi
}

if ! download_asset "$URL"; then
    if [ "$REPO" = "$GITEE_REPO" ]; then
        echo "gitee 下载失败，尝试 github..."
        download_asset "https://github.com/$GITHUB_REPO/releases/download/$LATEST/$ASSET" || {
            rm -f "$TMP_DEST"
            exit 1
        }
    else
        rm -f "$TMP_DEST"
        exit 1
    fi
fi

mv "$TMP_DEST" "$DEST"
chmod +x "$DEST"
echo "$LATEST" > "$VERSION_FILE"

echo ""
echo "下载完成: $DEST"
echo "正在启动 installer..."
echo ""

exec "$DEST" "$@"
