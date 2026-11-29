# OpenGear

<img src="assets/io.github.opengear.OpenGear.svg" width="80" align="right" alt="OpenGear 应用图标">

OpenGear 是一款面向 Linux 的开源鼠标配置应用，支持 **Endgame Gear OP1 8k v2**
有线游戏鼠标。它使用 Rust 与 GTK 4 / libadwaita 编写，通过 `hidraw` 直接与鼠标的
厂商 HID 接口通信——不需要内核模块、不抢占输入设备、也没有后台守护进程。

[English](README.md) | 简体中文 · [安全模型](docs/safety.md) ·
[架构说明](docs/architecture.md) · [固件更新](docs/firmware-update.md) ·
[测试与验证](docs/testing.md) · [软件更新](docs/updates.md) ·
[真机验证清单](docs/hardware-validation.md) ·
[固件代码审阅](docs/review-firmware.md)

> **项目状态（0.1.5）：** 功能已完成，并通过无硬件模拟器验证（198 项协议 / 设备 /
> 配置档 / 固件更新单元测试，以及脚本化的端到端界面自检）。真机验证为手动步骤：
> 配置写入与**固件更新**需要维护者安装 udev 规则、审阅固件代码并明确批准设备测试
> 后才能进行 —— 参见 [docs/firmware-update.md](docs/firmware-update.md)。

## 功能

**配置档（Profiles）**

- 鼠标固件只保存一份当前配置（1024 字节载荷）；OpenGear 在本地保存任意多个
  命名配置档，一键下发到鼠标。
- 支持快速切换、复制、重命名与排序。
- 下发配置采用**读—改—写**流程：先读回设备当前载荷，只修改应用建模过的字段，
  因此保留字段与未知的新字段不会被破坏。
- 配置档与设置以原子方式写入 XDG 配置目录。

**传感器与轮询率**

- 轮询率：软件可选 125 / 250 / 500 / 1000 / 2000 / 4000 / 8000 Hz
  （鼠标底部的硬件切换键只在 1 / 2 / 4 / 8 kHz 之间循环）。
- 4 档 CPI，范围 10–30000 CPI，可对称或 X/Y 分别设置；10000 CPI 以下按 10 步进、
  以上按 50 步进，与官方工具一致。
- 静默高度（LOD）0.7–1.7 mm，步进 0.1 mm；玻璃模式（Glass Mode）下为 1.0 mm 或
  2.0 mm。
- 角度捕捉（Angle Snapping）、Motion Sync、传感器角度调整（±127°）、
  抖动滤波（Motion Jitter Filter）、Slamclick 过滤、强制最高传感器帧率、
  Smoothing / Ripple Control 与 CPI Downshift 调优。
- 抬起时 LED 行为。

**按键**

- 8 个可重映射槽位：左键、右键、中键、前进、后退、底部 CPI 键、滚轮上、滚轮下。
- 可绑定鼠标点击、滚轮、多媒体按键、打开浏览器 / 文件管理器、任意 HID 键盘按键
  （支持 Ctrl/Shift/Alt/Win 修饰键）、CPI 循环、固定 CPI，或禁用按键。
- 每个按键可设多击过滤（去抖）0–25 ms；左/右键支持 GX Speed / GX Safe
  光微动模式。
- 左手模式（交换左/右键绑定）。

**应用体验**

- 跟随系统浅色/深色外观（libadwaita），也可在设置中手动选择浅色/深色/跟随系统。
- 实时反映硬件变更：按下鼠标的 CPI 键或轮询率键时，界面通过厂商事件报告同步更新。
- 英文与简体中文界面，跟随系统语言，也可在设置中手动切换；切换后窗口立即重建。
- 无硬件模拟模式（`--simulate`）：界面与设备工作线程均针对进程内模拟鼠标运行，
  不产生任何 USB I/O。脚本化自检（`--self-test`，更新器构建下另有
  `--firmware-self-test`、`--firmware-failure-test`、`--stress-test`）会验证配置档、
  写入配置、恢复出厂、持久化、完整的模拟固件更新流程及其失败恢复路径，以及反复
  重建界面时的稳定性。

**固件更新器（需编译特性）**

- 默认构建**不包含**固件更新器。需要重新编译才能加入更新页面：
  `cargo build --release --features firmware-updater`。
- 只有在用户明确确认后，才会从厂商下载页获取官方 Windows 更新器 ZIP、提取其中
  内嵌的固件镜像、校验并经由 Bootloader 刷写，逐块回读校验并做全量校验和。
- 不会自动更新、不会后台检查、不接受第三方固件镜像。
  详见 [docs/firmware-update.md](docs/firmware-update.md)。

## 截图

截图来自模拟器（浅色与深色，GTK 4.24 / libadwaita 1.10，Adwaita 主题；运行时自动跟随系统主题）。

| 概览（浅色） | 概览（深色） |
|---|---|
| ![概览，浅色主题](docs/screenshots/overview-light.png) | ![概览，深色主题](docs/screenshots/overview-dark.png) |

| 性能 | 按键 |
|---|---|
| ![性能页](docs/screenshots/performance-light.png) | ![按键页](docs/screenshots/buttons-light.png) |

| 配置方案 | 设置 |
|---|---|
| ![配置方案页](docs/screenshots/profiles-light.png) | ![设置页](docs/screenshots/settings-light.png) |

| 固件更新页 | 固件更新对话框（模拟） |
|---|---|
| ![固件页](docs/screenshots/firmware-light.png) | ![固件更新对话框](docs/screenshots/firmware-dialog.png) |

| 对官方下载页执行实时更新检查后的结果 |
|---|
| ![实时检查更新后的固件页](docs/screenshots/firmware-check.png) |

| 固件更新确认门 | 更新进行中（模拟） |
|---|---|
| ![固件更新确认对话框](docs/screenshots/firmware-confirm.png) | ![固件更新进度对话框](docs/screenshots/firmware-progress.png) |

| 配置方案快速切换 |
|---|
| ![配置方案快速切换菜单](docs/screenshots/profile-menu.png) |

生成方式（不截屏、不接触真机）：
`cargo run --features firmware-updater -- --simulate --screenshot docs/screenshots`
通过 GTK 自身的快照 API 渲染各页面的浅色/深色版本；
`--simulate --firmware-self-test --screenshot <目录>` 在模拟更新过程中捕获模态更新对话框；
`--dialog-preview --screenshot <目录>` 捕获确认门、配置方案切换菜单与关于窗口等对话框。

## 支持的硬件

| | |
|---|---|
| 设备 | Endgame Gear OP1 8k v2，有线 |
| USB ID（工作模式） | `3367:1978` |
| USB ID（Bootloader / ISP） | `3367:1977`——仅在启用固件更新特性时可访问 |
| 配置通道 | 厂商 HID 集合，Usage Page `0xFF01`，Usage `0x02` |
| Feature 报告 | `0xA1`（64 字节，命令）与 `0xA0`（1041 字节，配置载荷） |
| 异步事件 | 同一接口上的 Input 报告 `0x03`（8 字节） |
| 验证过的固件版本 | V1.10（`bcdDevice = 0x0110`，与 Configuration Tool v1.07 配套） |

协议来自对官方 Windows 工具的逆向分析；其他 Endgame Gear 型号（以及其他固件
代际）使用不同的协议，**不受支持**。参见[致谢](#致谢)。

## 工作原理

OP1 8k v2 暴露两个 USB HID 接口。一个是标准 Boot Mouse 接口，由内核驱动用于
正常指针输入；另一个是复合接口，其中包含厂商配置集合。OpenGear **只打开厂商
配置接口**，并通过 HID Feature 报告与其通信：

- 64 字节短报告（`0xA1`）：命令与状态。
- 1041 字节长报告（`0xA0`）：携带 1024 字节配置载荷。
- 8 字节输入报告（`0x03`）：固件用于通知硬件切换 CPI / 轮询率。

协议层是纯函数、无副作用；设备层在 `/dev/hidraw*` 上执行
`HIDIOCSFEATURE` / `HIDIOCGFEATURE` ioctl，并复现官方工具的重试与忙等时序。
OpenGear 从不打开、抢占或消费 Boot Mouse 接口，因此应用打开时鼠标仍可正常使用。

应用标识：应用 ID `io.github.opengear.OpenGear`，可执行文件 `opengear`，
配置目录 `~/.config/opengear`。

## 构建

### 依赖

- 较新的 Rust 稳定版工具链。锁定的 `gtk4` 0.11 绑定要求 **Rust 1.92 或更高**
  （`Cargo.toml` 中 `rust-version = "1.80"` 是本 crate 自身的最低版本；工具链过旧时
  `cargo build` 会给出明确错误）。推荐使用 [rustup](https://rustup.rs) 安装。
- **GTK 4.12+** 与 **libadwaita 1.5+** 开发文件。`Cargo.toml` 启用了 gtk4 的
  `v4_12` 与 libadwaita 的 `v1_4` 特性，因此这是硬性下限。
- `pkg-config` 与 C 工具链（`gcc` 或 `clang` 及 libc 头文件）。
- **libcurl** 开发文件；同时需要 OpenSSL 开发文件，因为 `curl` crate 默认启用
  TLS。（不需要 libusb、hidapi、libudev 或 libinput 开发包：设备层通过 libc ioctl
  直接操作 `hidraw`。）
- 可选的系统集成工具：`udevadm`、`gtk-update-icon-cache`、`update-desktop-database`。

各发行版安装示例：

```bash
# Debian / Ubuntu
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev \
                 libcurl4-openssl-dev libssl-dev

# Fedora
sudo dnf install gcc gcc-c++ make pkgconf-pkg-config gtk4-devel \
                 libadwaita-devel libcurl-devel openssl-devel

# Arch Linux
sudo pacman -S --needed base-devel pkgconf gtk4 libadwaita curl openssl
```

凡是提供 GTK 4.12 / libadwaita 1.5 或更新版本的发行版均可，例如 Ubuntu 24.04+、
Fedora 40+、Debian 13+ 以及当前的 Arch。

### 构建命令

```bash
# 默认构建：固件更新器被编译排除（安全默认值）。
cargo build --release

# 可选构建：启用应用内固件更新页面（刷写前仍必须由用户明确确认）。
cargo build --release --features firmware-updater
```

从源码树运行：

```bash
cargo run --release
cargo run --release --features firmware-updater   # 启用更新器页面
```

编译产物为 `target/release/opengear`。

### 模拟模式

无硬件模拟模式（`--simulate`）会让完整界面与设备工作线程针对进程内模拟鼠标运行：

```bash
cargo run --release -- --simulate
```

它使用进程内的 OP1 8k v2 模拟器（固件 V1.10、出厂配置）替代 hidraw 传输层，
可以在没有鼠标的情况下浏览和测试界面，且完全不进行 USB I/O。

### 只读硬件诊断

任何构建都可以在不写入的情况下检查鼠标状态：

```bash
./target/release/opengear --diagnose
```

它会打印检测到的 hidraw 接口、固件版本与当前配置；如果设备节点无法打开，会输出
udev/权限提示。建议在安装 udev 规则后先运行该命令确认权限。

## 系统级安装

安装脚本会复制可执行文件、图标、桌面项、AppStream 元数据与 udev 规则，并自动通过
`sudo` 提权；它不会触碰你的个人配置档。

```bash
cargo build --release              # 或加 --features firmware-updater
./scripts/install.sh --dry-run     # 先看看会做哪些操作
./scripts/install.sh
```

常用参数与环境变量：

```bash
./scripts/install.sh --help
sudo ./scripts/install.sh --prefix /opt/opengear
./scripts/install.sh --binary /path/to/opengear
```

默认前缀下安装的文件：

| 文件 | 用途 |
|---|---|
| `/usr/local/bin/opengear` | 应用程序 |
| `/usr/local/share/icons/hicolor/scalable/apps/io.github.opengear.OpenGear.svg` | 图标 |
| `/usr/local/share/applications/io.github.opengear.OpenGear.desktop` | 桌面项 |
| `/usr/local/share/metainfo/io.github.opengear.OpenGear.metainfo.xml` | AppStream 元数据 |
| `/etc/udev/rules.d/60-opengear.rules` | 鼠标 hidraw 权限 |

卸载：`sudo ./scripts/uninstall.sh`；你的 `~/.config/opengear` 数据会被保留。

## 权限与 udev

读写厂商 HID 接口需要访问鼠标的 `/dev/hidraw*` 节点。默认系统上该节点属于 root，
因此普通用户无法直接让 OpenGear 与鼠标通信。

推荐方案是使用 [`data/60-opengear.rules`](data/60-opengear.rules) 中的单条 udev
规则。它对上述两个产品 ID 的 hidraw 节点应用 `TAG+="uaccess"` 与 `MODE="0660"`，
由 systemd-logind 给**当前活动的本地会话**授予访问权限，并在注销时回收：

```udev
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="3367", ATTRS{idProduct}=="1978", TAG+="uaccess", MODE="0660"
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="3367", ATTRS{idProduct}=="1977", TAG+="uaccess", MODE="0660"
```

`scripts/install.sh` 会安装该规则并重载 udev。之后需要注销重新登录（或拔插一次
鼠标）才会生效。

`TAG+="uaccess"` 由 systemd-logind 实现。在没有 systemd-logind 的系统上，可以把
该标签换成给当前用户的静态属主赋值（例如用 `OWNER="你的用户名"` 代替
`TAG+="uaccess"`），此时节点权限由 udev 直接管理，不再随登录会话变化。

请**不要**用 `chmod 0666`、把用户加入 `input` 组或整个应用以 root 运行来"解决"
权限问题：这些做法授予的权限远超 OpenGear 的实际需要。参见
[docs/safety.md](docs/safety.md)。

## 配置与配置档

| 路径 | 内容 |
|---|---|
| `$XDG_CONFIG_HOME/opengear/profiles.json`（`~/.config/opengear/profiles.json`） | 命名配置档及当前活动配置档 ID |
| `$XDG_CONFIG_HOME/opengear/settings.json`（`~/.config/opengear/settings.json`） | 主题、语言、窗口与行为设置 |

- 文件以原子方式写入（同目录临时文件 + `fsync` + `rename`），权限 `0600`，
  目录权限 `0700`。
- 文件损坏时会被改名为 `*.corrupt-<Unix 时间戳>` 保留，应用以默认值启动而不是
  崩溃，避免一次坏写入丢失全部数据。
- 配置档保存在本机；鼠标本身只保存一份当前配置，应用配置档就是把该配置下发给鼠标。
- 删除配置档时不会允许删除最后一个配置档。

## 安全模型

OpenGear 在设计上刻意保守，概括如下：

- **没有内核模块、没有守护进程、不抢占输入设备。** 标准鼠标接口从不被打开，
  指针始终正常工作。
- **只写厂商配置接口**，使用与官方 Windows 工具相同的 HID Feature 报告；
  写入前先读取，保留字段与未知字段不会被破坏。
- **不会自动写入。** 除非你明确应用某项修改，否则不会向鼠标发送任何内容；
  恢复出厂设置需要单独确认。
- **没有全局热键，也不监听输入。** OpenGear 唯一异步读取的数据是固件自己发出的
  厂商事件报告（用于硬件切换 CPI / 轮询率）。
- **没有遥测。** 只有在使用 `firmware-updater` 构建并主动点击固件检查时才会联网。
- **默认构建在物理上无法进入固件 Bootloader**：Bootloader 支持只在
  `firmware-updater` 特性下编译，并且只在明确确认后才运行。

完整的威胁模型、固件刷写风险与恢复指引见 [docs/safety.md](docs/safety.md)。

## 固件更新（可选特性）

固件更新是 OpenGear 唯一真正有风险的操作，因此在编译期可选、在运行期双重确认：

1. 使用 `cargo build --release --features firmware-updater` 重新构建。
2. 在更新页面中明确发起检查/下载，并在风险提示后再次明确确认刷写。

更新器从 [Endgame Gear OP1 8k v2 下载页](https://endgamegear.com/pages/op1-8k-v2-downloads)
下载**官方** Windows 固件更新器 ZIP，提取其中内嵌的固件镜像（PE 资源 `FWFILE`
`#140`，66,560 字节），校验大小与校验和后进入 Bootloader，擦除并分 65 个 1 KiB
数据块写入，逐块回读校验，再做全量校验和，提交后校验新固件版本并恢复出厂配置。

官方更新器压缩包是固件的权威来源。OpenGear 不会修改镜像、不接受第三方镜像，
没有明确确认也不会刷写任何内容。细节见
[docs/firmware-update.md](docs/firmware-update.md)。

## 测试

```bash
cargo test                              # 默认特性
cargo test --features firmware-updater  # 包含更新器测试
```

测试套件完全离线、无需硬件：

- 协议黄金样本（`tests/fixtures/default_payload.hex`）、CPI 量化、LOD 与按键动作
  编解码测试。
- 两个已知 HID 报告描述符的解析测试，以及传输层使用的 hidraw ioctl 常量。
- 针对合成 sysfs 树的设备发现，以及经进程内模拟器的传输往返。
- 在临时目录中验证配置档与设置的读写，包括损坏文件与未知字段 JSON。
- 固件镜像提取与完整刷写状态机针对模拟 Bootloader 测试；没有任何测试会打开
  `/dev/hidraw*`、打开输入设备或访问网络。

真机测试是手动、可选的一步：连接鼠标并安装好 udev 规则后运行应用。

## 故障排查

| 现象 | 可能原因 / 解决方式 |
|---|---|
| 提示找不到受支持的设备 | 用 `lsusb -d 3367:1978` 确认设备存在。优先直连 USB 口/换线；部分集线器可能有问题。Bootloader PID `3367:1977` 只在固件更新期间出现。 |
| 打开 hidraw 节点提示权限不足 | udev 规则未安装或尚未生效。安装 `data/60-opengear.rules`，执行 `sudo udevadm control --reload-rules && sudo udevadm trigger`，然后注销重登或拔插鼠标。`ls -l /dev/hidraw*` 应能看到表示 ACL 的 `+`。 |
| 安装后没有图标或菜单项 | 执行 `sudo gtk-update-icon-cache -f -t /usr/local/share/icons/hicolor` 与 `sudo update-desktop-database /usr/local/share/applications`，或注销重登。 |
| 没有固件更新页面 | 默认构建即如此。使用 `--features firmware-updater` 重新编译。 |
| 应用无法启动 / GTK 版本错误 | 确认已安装 GTK 4.12+ 与 libadwaita 1.5+。 |
| 崩溃后配置档不见了 | 在 `~/.config/opengear/` 中查找 `profiles.json.corrupt-<时间戳>`；应用会以默认值启动而不是崩溃。 |

## 项目结构

```
assets/            应用图标与概览页插图（SVG）
data/              桌面项、AppStream 元数据、udev 规则
docs/              安全、架构与固件文档
scripts/           install.sh 与 uninstall.sh
src/
  main.rs          入口 / CLI
  lib.rs           crate 根与模块映射
  app.rs           应用装配与设备工作线程
  protocol/        纯 HID 协议编解码与数据模型
  device/          hidraw 发现、传输、控制器与模拟器
  profiles.rs      多配置档存储（profiles.json）
  settings.rs      应用设置（settings.json）
  firmware/        固件镜像处理与更新状态机
  ui/              GTK4 / libadwaita 页面与控件
  i18n.rs          消息目录 / 语言选择
tests/             离线测试套件与黄金样本
```

数据流、线程模型、持久化格式与测试策略见
[docs/architecture.md](docs/architecture.md)。

## 许可证

OpenGear 以 **MIT 许可证**发布（`Cargo.toml` 中 `license = "MIT"`）。

## 致谢

- HID 配置协议与 Bootloader 协议通过对官方 *Endgame Gear OP1 8k v2
  Configuration Tool v1.07* 与 *Firmware Updater 1.10* Windows 可执行文件的静态
  逆向分析还原，详细协议笔记位于本项目的逆向工程工作区
  （[HID 协议](../EndGameGear鼠标驱动逆向/docs/02-op1-8k-v2-hid-protocol.md)、
  [固件更新器协议](../EndGameGear鼠标驱动逆向/docs/03-firmware-updater-protocol.md)）。
- Rust 实现、打包资源与文档由 OpenGear 贡献者原创。
- Endgame Gear、OP1 及相关名称是其各自权利人的商标。OpenGear 是独立的社区项目，
  **与 Endgame Gear 没有隶属、赞助或背书关系**。
