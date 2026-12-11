# 使用说明（HyperConnect GPUI）

## 1. 启动

```bash
cargo build --release \
  -p hyperconnect-gpui \
  -p xiaomi-login-webkit \
  -p mi-continuity-linux

./target/release/hyperconnect-gpui
```

客户端会自动启动同目录下的 `mi-continuity-linux`。关闭窗口后守护进程继续运行，文件接收和剪贴板同步不会中断。

桌面支持系统托盘时，关窗后界面留在托盘。点击双向箭头图标可重新打开主窗口。GNOME AppIndicator 通常是双击打开，单击后也可以从菜单选「打开 HyperConnect」。再次运行 `./launch.sh` 同样会打开已有界面。没有可用托盘时，关窗会退出界面。

更新后如需重启后台，先完成正在进行的传输。有托盘时，从菜单选「退出界面」；没有托盘时，关闭窗口即可。再运行 `./launch.sh --restart-daemon`。托盘的「退出界面」只退出界面，普通 `./launch.sh` 会复用已运行的后台。

从源码安装且桌面还在显示旧应用图标时，运行 `./install-desktop.sh` 更新启动器图标。

主窗口采用 1:2 竖屏布局。拖动窗口四角可等比缩放。内容区可纵向滚动，底部导航固定。比例约束适用于普通浮动窗口，系统平铺和全屏由桌面环境管理。

## 2. 登录

1. 点击「登录小米账号」。
2. 在独立的 WebKitGTK 窗口中完成登录、验证码或二次验证。
3. 登录成功后窗口自动关闭，helper 进程退出，主程序只保存登录凭据。
4. 首次登录后守护进程需要申请设备证书，设备列表可能要等几秒才会出现。

如果系统没有可用的 Secret Service，凭据会回退保存到：

```text
~/.local/share/hyperconnect-gpui/credentials.json  (0600)
```

## 3. 发现设备

手机端准备：

- 登录与电脑相同的小米账号；
- 与电脑处于同一局域网；
- 打开「设置 → 更多连接 / 设备互联」中的小米互传、互联互通、跨设备剪贴板。

客户端通过 mDNS 自动发现设备。若路由器屏蔽了多播，可暂时在另一台已能正常发现的客户端上使用，或直接调用守护进程 RPC：

```json
{"jsonrpc":"2.0","id":1,"method":"interconnect.probeDeviceIp","params":{"ip":"192.168.1.8"}}
```

socket 路径为 `$XDG_RUNTIME_DIR/hyperconnect-continuity.sock`。

## 4. 文件互传

- 电脑 → 手机：在「设备」页选中设备，点击「发送」或「选择文件」，也可把文件拖到虚线区域。
- 手机 → 电脑：在手机相册/文件管理中选择「发送到电脑」，选择对应设备。
- 默认保存目录：系统下载目录下的 `HyperConnect`，可在「设置 → 文件互传」修改。
- 窗口打开时，传输完成会发送系统通知。后台在本地保留最近 80 条已结束的收发记录，关闭窗口或重启后仍可查看；接收成功的记录可直接打开当时的接收目录。

## 5. 跨设备剪贴板

- 在「剪贴板」页或「设置 → 内容同步」中开启。
- 手机复制文本/图片后，电脑可直接 `Ctrl+V`。
- 电脑复制文本、图片或在文件管理器复制文件后，可在手机输入框粘贴。
- 关闭开关只会暂停同步，不影响文件互传。

## 6. 设置与数据

| 路径 | 内容 |
|---|---|
| `~/.local/share/hyperconnect-continuity/` | 证书、会话、设置、端点缓存 |
| `~/.local/share/hyperconnect-continuity/transfer-history.json` | 本机传输记录（文件名、设备名、时间、状态和接收目录） |
| `~/.local/share/hyperconnect-gpui/` | 凭据回退文件 |
| 系统下载目录下的 `HyperConnect` | 接收目录 |

## 7. 常见问题

**登录窗口打不开**
确认已安装 `libwebkit2gtk-4.1-0` 和 `libgtk-3-0`，并检查 `xiaomi-login-webkit` 是否与 `hyperconnect-gpui` 在同一目录。

**设备一直不出现**
检查两端是否同网段、是否登录同一小米账号；确认手机端小米互传/互联互通已开启；关闭全局代理 TUN 或 AP 隔离。

**手机把电脑显示成 MacBook**
默认沿用设备类型 `14` 和 `macOS standalone`，以保持原有连接兼容性。`HYPERCONNECT_DEVICE_TYPE`（`4` 或 `21`）和 `HYPERCONNECT_PLATFORM` 是实验选项，可能导致认证失败。遇到连接失败时，去掉这两个覆盖项并重启守护进程。设备证书和类型不匹配时，客户端同步账号后会重新申请设备证书，无需手动删除登录文件。

在「设置 → 设备名称」中点击「更改」，输入别名并保存。新名称在设备重新连接时生效，留空恢复默认名称。也可用 `HYPERCONNECT_DEVICE_NAME` 设置默认别名，界面保存的名称优先。HyperOS 的设备分类或图标仍可能显示为 MacBook。

**文件接收失败**
检查接收目录权限和磁盘空间；接收目录可在「设置」中重新选择。

**界面文字/中文显示异常**
安装 `fonts-noto-cjk` 或发行版对应的中文字体包。
