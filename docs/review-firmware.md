# 固件更新功能：代码审阅与真机测试授权说明

> 这份文档是**真机固件更新测试**之前的审阅入口。按照项目约定：
>
> 1. 正式进行固件更新测试**之前**，全部代码必须由你（项目所有者）审阅；
> 2. 审阅通过后，你必须明确回复 **“代码无问题可以进行鼠标固件更新测试”**，
>    才可以对真实鼠标执行固件写入；
> 3. 在此之前，任何自动化流程都不会接触真实鼠标的 Bootloader。

截至本文档生成时：

- 默认构建（`cargo build --release`）**不包含**固件更新器，物理上不存在进入
  Bootloader 的代码路径。
- 更新器构建（`--features firmware-updater`）已完成实现，并在模拟器上通过了
  完整的刷写状态机测试与端到端界面自检（见 §4）。
- **尚未对任何真实鼠标执行过固件写入。** 没有打开过 `/dev/hidraw5`，没有进入过
  Bootloader（`3367:1977`），没有调用过任何刷写命令。

---

## 1. 安全设计（为什么可以审阅后再测）

| 约束 | 实现方式 |
|---|---|
| 默认构建无刷写能力 | `Cargo.toml` 中 `firmware-updater` 为 opt-in 特性；`src/app/flash.rs`、`src/ui/firmware_dialog.rs`、固件页面的危险分支均在该特性下编译；默认构建的 `DeviceCommand` 枚举中不存在 `FlashFirmware`。 |
| 只接受官方固件 | 只从 `https://endgamegear.com/pages/op1-8k-v2-downloads` 解析出的官方 ZIP 下载；随后从官方 Windows 更新器 exe 的 PE 资源 `FWFILE #140`（`0x8C`）中提取 66,560 字节镜像；没有本地文件选择、没有第三方镜像、没有内置镜像。 |
| 写前校验 | 校验镜像长度必须为 66,560 字节 = 65×1024 B、32 位字节累加和、SHA-256；任一不符直接拒绝，**不会接触设备**（`firmware::bootloader` 在第一步先 `image.validate()`）。 |
| 显式确认 | 检查更新与开始下载都不会写设备；开始刷写前弹出确认对话框，必须勾选风险确认复选框后 “开始更新” 才可点击（`src/ui/dialogs.rs::confirm_firmware_update`）。 |
| 更新期间禁止操作 | 刷写期间主窗口 `set_sensitive(false)`，弹出不可关闭的模态进度对话框；关闭主窗口的请求被拦截；进度对话框在结果被确认之前不允许关闭（`src/ui/firmware_dialog.rs`）。 |
| 写后验证 | 每个 1024 B 块写入后立即回读，逐字节比较并核对块校验和，不匹配在 2 s 窗口内重试；全镜像 32 位校验和由 Bootloader 返回并比对；提交后等待 App 模式重新枚举，读取并比对固件版本，最后执行恢复出厂以重新初始化配置。任一环节失败都会返回带恢复步骤的错误文本。 |
| 失败恢复 | 失败信息包含重新插拔、重新刷写等具体恢复步骤（`FirmwareError::message_with_recovery`），失败后不会静默放开界面；模态对话框保持显示，主窗口仅在用户确认结果后恢复可操作。 |

## 2. 建议审阅的代码路径（按执行顺序）

| 步骤 | 文件:行 | 说明 |
|---|---|---|
| 发布页解析 | `src/firmware/release.rs:276` `fetch_downloads_page`、`:376` `parse_downloads_page`、`:477` `check_for_update` | 只解析官方下载页中的 Firmware Updater ZIP，并做版本比较（容忍 `V1.10` / `1.10` 等写法） |
| 下载与解压 | `src/firmware/release.rs:288` `download_bytes`、`:498` `extract_updater_exe_from_zip` | 16 MiB 上限、HTTPS、官方 URL |
| PE 资源提取 | `src/firmware/pe.rs:325` `resource_bytes`、`:34` `FWFILE_OFFICIAL_RESOURCE_ID = 0x8C`；`src/firmware/mod.rs:85` `firmware_image_from_updater_exe` | 纯解析，不执行 exe |
| 镜像校验 | `src/firmware/image.rs`（`FirmwareImage::validate`、`parse_firmware_bytes`、`block_checksum16`） | 66,560 B、块数 65、checksum32、SHA-256 |
| 刷写状态机 | `src/firmware/bootloader.rs:416` `flash_firmware`、`:483` `run`、`:730` `enter_bootloader`、`:785` `erase`、`:845` `write_and_verify_block`，以及 `final_checksum` / `commit` | 与逆向文档 `docs/03-firmware-updater-protocol.md` 逐条对应 |
| 命令构造 | `src/firmware/bootloader.rs:340-400` `build_enter_bootloader_report` … `build_bldr_complete_report` | 所有字节偏移单测覆盖 |
| 设备供给 | `src/app/flash.rs:37` `run_flash`、`:105` `RealDeviceProvider`、`:202` `SimulatedDeviceProvider` | 真机 provider 只做 open/wait/version/factory-reset；刷写协议本身在状态机里 |
| Worker 集成 | `src/app/worker.rs:454` `DeviceCommand::FlashFirmware` 分支 | 刷写期间释放工作模式句柄；进度通过 `FirmwareProgress` 消息回传；结束后重新扫描设备 |
| App 动作 | `src/app/mod.rs:954` `firmware_check_for_update`、`:999` `firmware_install_latest`、`:1051` `start_firmware_flash`、`:1076` `firmware_request_install` | 网络/下载在独立线程，结果经 GLib 主循环回到 UI |
| 分阶段 UI | `src/ui/pages/firmware.rs:98/145`、`src/ui/firmware_dialog.rs:35` `show`、`:177` `update`、`:193` `finish` | 阶段中文标签、进度条、结果确认后恢复界面 |

协议逐字节对照请同时参阅：

- `/home/arrendar/Project/EndGameGear鼠标驱动逆向/docs/03-firmware-updater-protocol.md`
  （权威：命令码、块地址 `0x34 + index`、校验和、等待时间、失败恢复）
- `/home/arrendar/Project/EndGameGear鼠标驱动逆向/docs/02-op1-8k-v2-hid-protocol.md`
  （工作模式进入 Bootloader 的 `0x3A` + 魔数 `00 5A A5 32`）

## 3. 与官方工具关键数值的对照

| 项目 | 官方工具 | OpenGear 实现 |
|---|---|---|
| 进入 Bootloader | `0xA1` 64 B，`[1]=0x3A`，`[4..7]=00 5A A5 32` | 相同（`build_enter_bootloader_report`） |
| 块总数 / 大小 | 65 × 1024 B = 66,560 B | 相同，常量 `FIRMWARE_SIZE / BLOCK_COUNT / BLOCK_SIZE` |
| `BLDR_START` | `0xA0`，`[1]=0x03`，`[16]=65`，`[17..20]=sum32(LE)`，等待 3000 ms | 相同 |
| 写块 | `0xA0`，`[1]=0x06`，`[2..3]=0x34+index`，`[4..5]=sum16(block)`，`[16..1040]=data` | 相同，写后回读逐字节比较 |
| 回读 | `0xA0`，`[1]=0x07`，`[2]=addr & 0xFF`；GET 1041 B 比对 `[6..8]` 校验和与数据 | 相同 |
| 全量校验 | `0xA1`，`[1]=0x08`，`[2]=0x34`，`[3]=0x74`；GET 64 B `[16..20]` | 相同 |
| 提交 | `0xA1`，`[1]=0x09`，最多 10 次重试 | 相同 |
| 完成判定 | 重新出现 PID `0x1978`，读取版本，恢复出厂 | 相同（并比对期望版本） |
| 块间延时 / 重试窗口 | 90 ms / 2000 ms | 相同（`Timing::official()`） |

## 4. 已在模拟器上验证的内容（无硬件）

- `cargo test --features firmware-updater`：198 项测试全部通过，其中 `firmware::` 61 项，
  包括真实官方 exe 的 `FWFILE #140` 提取（66,560 B / checksum `0x0081D57D` /
  `sha256 8148ebe9…f66754d0`，与本地参考实现一致）。
- `cargo run --features firmware-updater -- --simulate --firmware-self-test`：
  完整刷写状态机（擦除 → 65 块写入+回读 → 全量校验 → 提交 → 重新枚举 → 版本校验
  → 恢复出厂）通过；进度上报、模态对话框锁定、结果确认后恢复界面均通过。
- 失败路径有独立单测：块回读不一致重试、重试窗口耗尽、全量校验失败、提交重试、
  进入 Bootloader 被拒、超时、镜像损坏在接触设备前被拒、取消等。
- **失败路径（模拟）**：`--simulate --firmware-failure-test` 让模拟 Bootloader 在
  全量校验和环节返回错误值，验证：失败被正确上报、失败对话框在用户确认前不可关闭、
  恢复文案已中文化、确认后主窗口才恢复可操作；同时对失败对话框截图人工检查。
- **中断安全**：正常运行时 SIGINT/SIGTERM 优雅退出（实测退出码 0）；
  **刷写期间这两个信号被忽略**（实测在慢速模拟刷写进行中发送 SIGINT，刷写未中断并
  最终通过）。因此终端 Ctrl+C 或会话注销不会在写入过程中杀死进程。
- 界面：更新中/成功/失败对话框、13 种阶段的中文标签、
  进度条与主窗口禁用状态均通过截图流程人工检查。

**未验证：** 真实 USB 传输、真实 Bootloader 进入/擦写/重启时序、真实设备上的
块回读与版本变化。这些必须通过 §5 的真机测试确认。

> **Linux 长报告帧格式补充（真机发现）**：工作模式下配置**读取**的长报告在
> Linux `hidraw` 上实际以 Report ID `0xA1` 返回（Windows HID 封装会规范化
> Report ID，因此官方工具/逆向记录看到的是 `0xA0`）。驱动已改为读取 `0xA1`
> 长报告并做 5 次重试与合理性校验；写入仍使用 `0xA0` 1041 字节报告。
> Bootloader 的块回读同样增加了 `0xA0` 失败后用 `0xA1` 重试的兜底，以降低
> Linux 上回读帧格式不同的风险。该兜底逻辑已由单元测试覆盖，但尚未在真实
> Bootloader 上验证。

## 5. 真机测试计划（获得授权后执行）

前置条件：

1. 鼠标为 **Endgame Gear OP1 8k v2**（`3367:1978`），固件 V1.10，USB 直连；
2. 已安装 `data/60-opengear.rules` 并重新插拔鼠标（`ls -l /dev/hidraw*` 有 `+` ACL）；
3. `./target/release/opengear --diagnose` 能只读打印出固件版本与全部配置；
4. 不运行官方 Windows 更新器，不连接其他写入工具；
5. 测试期间不拔线、不关机、不切换 USB 口。

测试步骤（预计 2–3 分钟）：

1. 启动由 `cargo build --release --features firmware-updater` 构建的
   `./target/release/opengear`；
2. 打开“固件”页 → 检查更新。当前鼠标已是 V1.10（与官方最新一致），页面会显示
   “固件已是最新版本”，此时点击 **“重新安装当前固件”** —— 它会重新获取官方 ZIP，
   并走同一条“校验 → 勾选确认 → 刷写 → 回读校验 → 版本校验 → 恢复出厂”的完整流程；
   这正是“没有更高版本时”验证刷写路径的方式；
3. 勾选风险确认 → “开始更新”；
4. 观察：主窗口被禁用 → 模态进度对话框 → 阶段提示（进入 Bootloader / 擦除 /
   写入块 / 校验 / 提交 / 等待设备 / 校验版本 / 初始化配置）→ 进度 100%；
5. 完成后对话框显示新固件版本；点击“关闭”后主窗口恢复；
6. 打开“概览”确认固件版本已更新、配置为出厂默认（更新流程最后会恢复出厂）；
7. 重新拔插鼠标，确认设备仍能正常枚举、正常输入、配置可读写。

失败预案：对话框会显示带恢复步骤的错误；保持鼠标连接，按提示重新插拔后重试。
若设备停留在 Bootloader（`3367:1977`），重新运行更新即可；不要运行其他刷写工具。

## 6. 审阅检查清单

请重点确认：

- [ ] 只从官方下载页获取固件，PE `FWFILE #140` 提取路径没有可替换来源；
- [ ] 镜像在接触设备前完成长度 / checksum32 / SHA-256 校验；
- [ ] 进入 Bootloader、块地址、校验和、等待时间与逆向文档一致；
- [ ] 每块写入后回读逐字节校验，失败重试，最终全量校验和 + 版本校验；
- [ ] 更新期间界面锁定、窗口关闭被拦截、失败不静默放开；
- [ ] 默认构建确实不包含任何刷写路径；
- [ ] 失败/中断后的恢复文案可操作。

审阅完成后，请明确回复：

> **“代码无问题可以进行鼠标固件更新测试”**

收到这句话之后，才会安排真机固件更新测试并记录结果。在此之前，本仓库不会执行
任何 Bootloader 写入。

---

## Appendix: English summary

The opt-in firmware updater is implemented and simulator-tested but has **never
touched real hardware**. It only accepts firmware extracted from the official
Endgame Gear updater (`FWFILE` resource `#140`, 66,560 B), validates size /
checksum32 / SHA-256 before opening any device, requires an explicit checkbox
confirmation, locks the UI during flashing, verifies every 1 KiB block by
read-back, compares the whole-image checksum, verifies the post-update version
and performs a factory reset. Hardware flashing may only be tested after the
owner has reviewed the code and explicitly written
“代码无问题可以进行鼠标固件更新测试”.
