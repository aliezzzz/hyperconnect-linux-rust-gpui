# HyperConnect Continuity for Linux（GPUI 版）

> 非官方社区兼容项目：在 Linux 桌面上通过 GPUI 客户端 + 独立 Rust 守护进程，对接小米 HyperOS 的局域网互联协议（Lyra / mDNS / 小米互传 / 跨设备剪贴板）。

本仓库不再包含 Electron 客户端。当前实现聚焦五个核心功能：

- 小米账号登录与设备证书
- 局域网设备发现
- 双向文件互传
- 跨设备剪贴板
- 设置与后台运行

妙享桌面、最近应用、云相册、云笔记、查找设备和超级小爱不在当前范围内。

---

## 架构

```text
┌─────────────────────────────┐
│ hyperconnect-gpui (GPUI)    │
│ 登录 / 设备 / 传输 / 剪贴板  │
└──────────────┬──────────────┘
               │ Unix Socket JSON-RPC 2.0
┌──────────────▼──────────────┐
│ mi-continuity-linux (Rust)  │
│ 账号证书 / mDNS / Lyra      │
│ 文件互传 / 剪贴板 / 设置     │
└─────────────────────────────┘
               ▲
               │ passToken（一次性）
┌──────────────┴──────────────┐
│ xiaomi-login-webkit         │
│ WebKitGTK 登录小窗           │
└─────────────────────────────┘
```

设计要点：

- **守护进程常驻**：关闭 GPUI 窗口后，文件接收和剪贴板同步仍可继续。
- **一次性登录窗口**：WebKitGTK 使用 ephemeral 上下文，登录完成或取消后整个 helper 进程退出，不会常驻内存。
- **凭据保存**：优先写入系统 Secret Service（通过 Rust `keyring`），不可用时回退到 `0600` 权限的本地文件。

---

## 目录结构

```text
.
├── Cargo.toml                         # workspace
├── continuity-runtime-linux/          # Rust 互联守护进程（原有协议实现）
│   └── src/
├── hyperconnect-gpui/                 # GPUI 客户端
│   └── src/
│       ├── main.rs                    # 界面与状态
│       ├── rpc.rs                     # Unix Socket JSON-RPC 客户端
│       ├── model.rs                   # 设备/传输/设置模型
│       ├── login.rs                   # 登录 helper 调度
│       └── credentials.rs             # Secret Service / 本地凭据
├── xiaomi-login-webkit/               # WebKitGTK 登录助手
├── vendor/gpui/                       # 稳定工具链补丁后的 GPUI 0.3.0
├── vendor/gpui-macros/
├── assets/hyperconnect-gpui.svg
├── assets/hyperconnect-gpui.png
├── build-*.sh                         # deb/rpm/Arch/AppImage/tar.gz
└── docs/images/                       # 旧版截图（仅作历史资料）
```

---

## 环境要求

- Linux（X11 或 Wayland）
- Rust stable（edition 2024）
- GTK3
- WebKitGTK 4.1
- 字体：建议安装 `fonts-noto-cjk` 或类似中文字体

Debian / Ubuntu：

```bash
sudo apt install build-essential pkg-config libgtk-3-dev libwebkit2gtk-4.1-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-dev libvulkan-dev \
  libsecret-1-dev ca-certificates fonts-noto-cjk
```

Fedora：

```bash
sudo dnf install gcc gcc-c++ pkgconf-pkg-config gtk3-devel webkit2gtk4.1-devel \
  libxkbcommon-devel libxkbcommon-x11-devel wayland-devel libX11-devel vulkan-loader-devel \
  libsecret-devel ca-certificates google-noto-sans-cjk-fonts
```

---

## 编译与运行

```bash
# 构建三个组件
cargo build --release \
  -p hyperconnect-gpui \
  -p xiaomi-login-webkit \
  -p mi-continuity-linux

# 启动 GPUI 客户端（会自动拉起同目录的 mi-continuity-linux）
./target/release/hyperconnect-gpui
```

开发时可直接：

```bash
cargo run -p hyperconnect-gpui
```

调试 JSON-RPC：

```bash
HYPERCONNECT_DEBUG=1 cargo run -p hyperconnect-gpui
```

---

## 使用流程

1. 启动客户端，点击「登录小米账号」。
2. 在弹出的 WebKitGTK 窗口中完成小米账号登录。
3. 登录成功后，守护进程会申请 LV2 与 Lyra 设备证书。
4. 确保手机与电脑在同一局域网，并在手机端开启小米互传 / 互联互通。
5. 客户端会自动发现同账号设备。
6. 选择设备后：
   - 点击「发送文件」选择文件；
   - 或把文件直接拖到设备详情页的虚线区域；
   - 手机发来的文件默认保存到 系统下载目录下的 `HyperConnect`。
7. 在「剪贴板」或「设置」中开启/关闭跨设备剪贴板。

---

## 运行时数据

| 路径 | 内容 |
|---|---|
| `~/.local/share/hyperconnect-continuity/` | 设备密钥、证书、会话、设置、端点缓存 |
| `~/.local/share/hyperconnect-gpui/` | 凭据回退文件（仅在 Secret Service 不可用时） |
| `~/.local/share/hyperconnect-gpui/daemon.log` | 由客户端自动拉起的守护进程日志 |
| 系统下载目录下的 `HyperConnect` | 默认文件接收目录 |
| `$XDG_RUNTIME_DIR/hyperconnect-continuity.sock` | GPUI 与守护进程的 JSON-RPC socket |
| `$XDG_RUNTIME_DIR/hyperconnect-gpui-*.lock` | 单实例锁 |

守护进程日志由客户端自动拉起时写入：

```text
~/.local/share/hyperconnect-gpui/daemon.log
```

需要前台排查时也可以手动运行：

```bash
./target/debug/mi-continuity-linux
```

---

## 打包

```bash
./build-deb.sh          # Debian / Ubuntu
./build-rpm.sh          # Fedora / RHEL
./build-arch.sh         # Arch Linux / Manjaro
./build-appimage.sh     # 单文件 AppImage
./build-tarball.sh      # 便携 tar.gz
./build-all.sh          # 依次构建本机可用的全部格式
```

只支持在目标架构上原生构建。GTK3 / WebKitGTK 是系统原生依赖，不做交叉编译；ARM64 请在 ARM64 Linux 主机上执行同样的命令。

---

## 已知限制

- GPUI 仍处于 pre-1.0，本仓库通过 `vendor/gpui` 打了稳定工具链补丁；升级 GPUI 时需要重新检查补丁。
- 不含妙享桌面、最近应用、云服务、超级小爱。
- 不含 Windows 专有免 ADB 投屏驱动、`aisearch.exe` 本地检索和在线自动更新。
- 默认使用原有的 `14` / `macOS standalone` 兼容配置。部分 HyperOS 版本可能显示为 MacBook；PC 类型仍是实验选项。
- 小米登录页、验证码和接口可能随官方调整而变化，登录窗口是最容易受影响的部分。
- 系统托盘需要桌面提供 StatusNotifierItem 支持（GNOME 可使用 AppIndicator 扩展）。没有可用托盘时，关窗会退出界面，守护进程仍继续运行。
- 手动 IP 探测的守护进程 RPC 已提供（`interconnect.probeDeviceIp`），GPUI 界面暂未提供输入框；mDNS 被屏蔽时可先用其他客户端/脚本调用。

---

## 许可与免责声明

本仓库中的原创 Rust 代码（守护进程、GPUI 客户端、登录助手）及打包/启动脚本沿用 **All Rights Reserved + PolyForm Strict License 1.0.0**，详见 [`LICENSE`](./LICENSE)。未经作者书面授权，禁止修改、二开、二次分发或商业使用。

「小米」、「HyperOS」、「小米互联服务 / HyperConnect」等名称、图标与官方客户端知识产权归小米公司所有。本项目为独立的社区兼容层，与小米公司无官方关联。
