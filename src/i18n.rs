//! Lightweight, dependency-free internationalization (English / Simplified Chinese).
//!
//! The UI is authored in English keys; every visible string goes through
//! [`t()`]. The active language can be switched at runtime; the main window is
//! rebuilt when that happens. System locale detection uses the usual POSIX
//! environment variables.

use std::sync::atomic::{AtomicU8, Ordering};

/// Concrete UI language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    English,
    Chinese,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Chinese => "zh_CN",
        }
    }
}

static CURRENT_LANG: AtomicU8 = AtomicU8::new(0); // 0 = English, 1 = Chinese

/// Detect the preferred language from the environment (`LC_ALL`, `LC_MESSAGES`, `LANG`).
pub fn detect_system_language() -> Lang {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = std::env::var(var) {
            let lower = value.to_ascii_lowercase();
            if lower.starts_with("zh") {
                return Lang::Chinese;
            }
            if !lower.is_empty() && lower != "c" && lower != "posix" {
                return Lang::English;
            }
        }
    }
    Lang::English
}

pub fn set_language(lang: Lang) {
    CURRENT_LANG.store(
        match lang {
            Lang::English => 0,
            Lang::Chinese => 1,
        },
        Ordering::Relaxed,
    );
}

pub fn current_language() -> Lang {
    if CURRENT_LANG.load(Ordering::Relaxed) == 1 {
        Lang::Chinese
    } else {
        Lang::English
    }
}

/// Translate a key into the current language.
///
/// Unknown keys return the key itself (and log a warning once) so missing
/// translations are easy to spot without crashing the UI.
pub fn t(key: &str) -> &'static str {
    match lookup(key) {
        Some(entry) => {
            if current_language() == Lang::Chinese {
                entry.2
            } else {
                entry.1
            }
        }
        None => {
            log::warn!("missing i18n key: {key}");
            Box::leak(key.to_string().into_boxed_str())
        }
    }
}

/// Translate a key and format it with `format!`-style arguments by replacing
/// `{name}` placeholders. Kept intentionally small (no positional formatting).
pub fn tf(key: &str, args: &[(&str, &str)]) -> String {
    let mut out = t(key).to_string();
    for (name, value) in args {
        out = out.replace(&format!("{{{name}}}"), value);
    }
    out
}

fn lookup(key: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    // Linear scan is fine: the table is small and translations happen on UI
    // construction only, never in a hot loop.
    STRINGS.iter().find(|(k, _, _)| *k == key)
}

/// `(key, english, simplified chinese)` translation table.
#[allow(clippy::type_complexity)]
static STRINGS: &[(&str, &str, &str)] = &[
    // ----- application / navigation -------------------------------------
    ("app.title", "OpenGear", "OpenGear"),
    ("app.subtitle", "OP1 8K V2 Configurator", "OP1 8K V2 配置工具"),
    ("nav.overview", "Overview", "概览"),
    ("nav.performance", "Performance", "性能"),
    ("nav.buttons", "Buttons", "按键"),
    ("nav.profiles", "Profiles", "配置方案"),
    ("nav.firmware", "Firmware", "固件"),
    ("nav.settings", "Settings", "设置"),
    ("nav.about", "About", "关于"),
    ("header.apply", "Apply to Mouse", "应用到鼠标"),
    ("header.applied", "Applied", "已应用"),
    ("header.busy", "Working…", "处理中…"),
    ("header.menu", "Main menu", "主菜单"),
    ("header.profile", "Current profile", "当前方案"),
    ("menu.about", "About OpenGear", "关于 OpenGear"),
    ("menu.reconnect", "Re-scan for device", "重新扫描设备"),
    ("menu.quit", "Quit", "退出"),
    ("menu.settings", "Settings", "设置"),
    ("sidebar.toggle", "Toggle sidebar", "切换侧边栏"),
    // ----- device status -------------------------------------------------
    ("device.connected", "Connected", "已连接"),
    ("device.disconnected", "No device", "未连接"),
    ("device.simulated", "Simulation mode", "模拟模式"),
    ("device.not_found", "No OP1 8k v2 detected", "未检测到 OP1 8k v2"),
    (
        "device.not_found_hint",
        "Connect the mouse via USB and install the udev rule so the interface is accessible.",
        "请通过 USB 连接鼠标，并安装 udev 规则以便应用访问配置接口。",
    ),
    ("device.no_permission", "Permission denied", "没有访问权限"),
    ("device.bootloader", "Bootloader mode", "Bootloader 模式"),
    (
        "device.bootloader_hint",
        "The mouse is in bootloader mode. Re-run the firmware update (or replug the mouse) to return to normal operation.",
        "鼠标当前处于 Bootloader 模式。请重新运行固件更新（或重新插拔鼠标）以恢复正常。",
    ),
    (
        "device.no_permission_hint",
        "The configuration interface is not accessible for your user. Install the provided udev rule (see Settings) and re-plug the mouse.",
        "当前用户无法访问鼠标配置接口。请在“设置”页安装随附的 udev 规则，然后重新插拔鼠标。",
    ),
    ("device.version", "Firmware", "固件版本"),
    ("device.unknown_version", "Unknown version", "未知版本"),
    ("device.interface", "Interface", "配置接口"),
    ("device.interface_value", "Vendor HID 0xFF01:0x02", "厂商 HID 0xFF01:0x02"),
    ("device.reconnect", "Re-scan", "重新扫描"),
    ("device.busy", "Communicating with the mouse…", "正在与鼠标通信…"),
    ("device.apply_ok", "Configuration written to the mouse", "配置已写入鼠标"),
    ("device.apply_failed", "Failed to write configuration", "写入配置失败"),
    ("device.read_ok", "Configuration read from the mouse", "已从鼠标读取配置"),
    ("device.read_failed", "Failed to read the configuration", "读取配置失败"),
    ("device.reset", "Factory reset", "恢复出厂设置"),
    ("device.reset_ok", "Mouse restored to factory defaults", "鼠标已恢复出厂设置"),
    ("device.reset_failed", "Factory reset failed", "恢复出厂设置失败"),
    ("device.reset_confirm_title", "Restore factory defaults?", "恢复出厂设置？"),
    (
        "device.reset_confirm_body",
        "This overwrites the configuration stored in the mouse with the factory defaults. Configurations saved in OpenGear are not affected.",
        "此操作会用出厂默认值覆盖鼠标内部保存的配置。OpenGear 中保存的配置方案不会受影响。",
    ),
    ("device.unsynced", "Mouse differs from this profile", "鼠标配置与当前方案不同"),
    ("device.synced", "Mouse matches this profile", "鼠标与当前方案已同步"),
    ("device.hw_event_cpi", "Hardware switched to CPI stage {n}", "硬件已切换到 CPI 第 {n} 档"),
    (
        "device.hw_event_polling",
        "Hardware switched polling rate to {hz} Hz",
        "硬件已切换轮询率到 {hz} Hz",
    ),
    ("device.event_unknown", "Hardware event: {description}", "硬件事件：{description}"),
    ("device.reading", "Reading configuration…", "正在读取配置…"),
    ("device.writing", "Writing configuration…", "正在写入配置…"),
    (
        "device.invalid_config",
        "This configuration is invalid and cannot be applied. Check the CPI stages, polling rate, LOD and debounce values.",
        "当前配置无效，无法写入。请检查 CPI 档位、轮询率、抬起高度与去抖参数。",
    ),
    ("device.devnode", "Device node", "设备节点"),
    ("device.vid_pid", "VID:PID", "VID:PID"),
    // ----- overview ------------------------------------------------------
    ("overview.hero_title", "OP1 8K V2", "OP1 8K V2"),
    ("overview.hero_subtitle", "Competitive wired gaming mouse · 8 kHz", "轻量级竞技游戏鼠标 · 8K 有线"),
    ("overview.device_card", "Device", "设备"),
    ("overview.quick", "Quick actions", "快速操作"),
    ("overview.profile_card", "Active profile", "当前配置方案"),
    ("overview.current_polling", "Polling rate", "轮询率"),
    ("overview.current_cpi", "Active CPI", "当前 CPI"),
    ("overview.current_lod", "Lift-off distance", "抬起高度"),
    ("overview.sync_status", "Sync status", "同步状态"),
    ("overview.stage_n", "Stage {n}", "第 {n} 档"),
    ("overview.read_device", "Read from mouse", "从鼠标重新读取"),
    ("overview.factory_reset", "Restore factory defaults", "恢复出厂设置"),
    ("overview.open_profiles", "Manage profiles", "管理配置方案"),
    ("overview.no_device", "No mouse connected. You can still edit profiles offline; press “Apply to Mouse” once it is connected.", "未连接鼠标。你仍然可以离线编辑配置方案，连接后点击“应用到鼠标”。"),
    ("overview.manage", "Manage", "管理"),
    ("overview.unsaved_edits", "Unapplied changes", "有未应用的更改"),
    ("overview.ready", "Up to date", "已同步"),
    // ----- performance ---------------------------------------------------
    ("perf.title", "Performance", "性能"),
    ("perf.polling", "Polling rate", "轮询率"),
    ("perf.polling_desc", "How often the mouse reports to the system. Higher is smoother but uses more CPU.", "鼠标每秒向系统上报的次数。越高越平滑，但更占用 CPU。"),
    ("perf.cpi", "Sensitivity (CPI)", "灵敏度（CPI）"),
    ("perf.cpi_desc", "Configure up to four CPI stages. Cycle them with the bottom button on the mouse.", "可配置最多 4 个 CPI 档位，使用鼠标底部按键循环切换。"),
    ("perf.stage_n", "Stage {n}", "第 {n} 档"),
    ("perf.active_stage", "Active stage", "当前档位"),
    ("perf.stage_count", "Enabled stages", "启用档位数"),
    ("perf.split_xy", "Split X / Y", "分开设置 X / Y"),
    ("perf.cpi_x", "X axis", "X 轴"),
    ("perf.cpi_y", "Y axis", "Y 轴"),
    ("perf.sensor", "Sensor", "传感器"),
    ("perf.lod", "Lift-off distance (LOD)", "抬起高度（LOD）"),
    ("perf.lod_desc", "The height at which the sensor stops tracking after the mouse is lifted.", "鼠标离开桌面后传感器停止追踪的高度。"),
    ("perf.glass_mode", "Glass mode", "玻璃模式"),
    ("perf.glass_mode_desc", "Optimises tracking on glass surfaces. Limits the LOD options to 1.0 / 2.0 mm.", "针对玻璃桌面优化追踪，抬起高度仅可选 1.0 / 2.0 mm。"),
    ("perf.angle_snapping", "Angle snapping", "角度捕捉"),
    ("perf.motion_sync", "Motion sync", "运动同步"),
    ("perf.slamclick", "Slamclick filter", "防撞点击过滤"),
    ("perf.force_max_fps", "Force max sensor FPS", "强制传感器最大帧率"),
    ("perf.jitter", "Motion jitter filter", "运动抖动过滤"),
    ("perf.smoothing", "Smoothing tuning", "平滑调优"),
    ("perf.smoothing_desc", "Ripple control level of the sensor.", "传感器 Ripple Control 平滑等级。"),
    ("perf.downshift", "CPI downshift tuning", "CPI 降频调优"),
    ("perf.downshift_desc", "Controls the automatic CPI downshift behaviour of the sensor.", "控制传感器 CPI 自动降频行为。"),
    ("perf.angle_tuning", "Sensor angle", "传感器角度"),
    ("perf.angle_tuning_desc", "Fine-tune the sensor angle in small steps.", "以小步进微调传感器角度。"),
    ("perf.degrees", "{n}°", "{n}°"),
    ("perf.edit_stage", "Edit CPI stage", "编辑 CPI 档位"),
    ("perf.stage_dialog_hint", "The firmware stores up to four CPI stages. Enable split X/Y for independent horizontal and vertical sensitivity.", "固件最多可保存 4 个 CPI 档位。开启“分开设置 X/Y”可分别设置水平和垂直灵敏度。"),
    ("smoothing.ripple_off", "Ripple off", "Ripple 关闭"),
    ("smoothing.ripple_on", "Ripple on", "Ripple 开启"),
    ("smoothing.force_off", "Force off", "强制关闭"),
    ("downshift.default", "Default", "默认"),
    ("downshift.medium", "Medium timer only", "仅中等计时器"),
    ("downshift.force_off", "Force off", "强制关闭"),
    ("downshift.light", "Light timer only", "仅轻度计时器"),
    // ----- buttons -------------------------------------------------------
    ("buttons.title", "Buttons", "按键"),
    ("buttons.desc", "Remap the eight physical buttons and adjust their debounce behaviour.", "自定义 8 个按键的功能与去抖参数。"),
    ("buttons.slot.left", "Left button", "左键"),
    ("buttons.slot.right", "Right button", "右键"),
    ("buttons.slot.middle", "Middle button", "中键"),
    ("buttons.slot.forward", "Forward button", "前进键"),
    ("buttons.slot.back", "Back button", "后退键"),
    ("buttons.slot.cpi_bottom", "Bottom CPI button", "底部 CPI 键"),
    ("buttons.slot.scroll_up", "Scroll up", "滚轮上滚"),
    ("buttons.slot.scroll_down", "Scroll down", "滚轮下滚"),
    ("buttons.debounce", "Debounce / SPDT", "去抖 / SPDT"),
    ("buttons.debounce_desc", "Multiclick filter time, or GX optical switch mode on the left/right buttons.", "多击过滤时间，或左/右键的 GX 光学开关模式。"),
    ("buttons.gx_speed", "GX Speed (SPDT)", "GX Speed（SPDT）"),
    ("buttons.gx_safe", "GX Safe (SPDT)", "GX Safe（SPDT）"),
    ("buttons.ms", "{n} ms", "{n} ms"),
    ("buttons.change", "Change", "更改"),
    ("buttons.choose", "Choose action", "选择功能"),
    ("buttons.group.mouse", "Mouse", "鼠标"),
    ("buttons.group.scroll", "Scroll", "滚轮"),
    ("buttons.group.media", "Media", "多媒体"),
    ("buttons.group.system", "System", "系统"),
    ("buttons.group.cpi", "CPI", "CPI"),
    ("buttons.group.keyboard", "Keyboard key…", "键盘按键…"),
    ("buttons.group.fixed_cpi", "Fixed CPI…", "固定 CPI…"),
    ("buttons.group.none", "Disabled", "禁用"),
    ("buttons.keyboard_title", "Bind a keyboard key", "绑定键盘按键"),
    ("buttons.keyboard_hint", "Press the key to bind. Hold Ctrl / Shift / Alt / Win to add modifiers.", "请按下要绑定的按键；可同时按住 Ctrl / Shift / Alt / Win 作为组合键。"),
    ("buttons.keyboard_waiting", "Waiting for key…", "等待按键…"),
    ("buttons.keyboard_captured", "Captured: {name}", "已捕获：{name}"),
    ("buttons.fixed_cpi_title", "Fixed CPI", "固定 CPI"),
    ("buttons.fixed_cpi_hint", "While this button is held, the sensor uses the CPI value below.", "按住此按键时，传感器将使用下方设定的 CPI 值。"),
    ("buttons.left_handed", "Left-handed mode", "左手模式"),
    ("buttons.left_handed_desc", "Swaps the functions of the left and right buttons.", "交换左键与右键的功能。"),
    ("buttons.mcf_unlock", "Unlock custom MCF / SPDT", "解锁自定义 MCF / SPDT"),
    ("buttons.mcf_unlock_desc", "Allows manual multiclick filter times and SPDT optical switch modes.", "允许手动设置多击过滤时间与 SPDT 光学开关模式。"),
    ("buttons.action.left_click", "Left click", "左键单击"),
    ("buttons.action.right_click", "Right click", "右键单击"),
    ("buttons.action.middle_click", "Middle click", "中键单击"),
    ("buttons.action.forward", "Forward", "前进"),
    ("buttons.action.back", "Back", "后退"),
    ("buttons.action.scroll_up", "Scroll up", "向上滚动"),
    ("buttons.action.scroll_down", "Scroll down", "向下滚动"),
    ("buttons.action.cpi_loop", "CPI loop", "CPI 循环"),
    ("buttons.action.play_pause", "Play / pause", "播放 / 暂停"),
    ("buttons.action.next", "Next track", "下一曲"),
    ("buttons.action.previous", "Previous track", "上一曲"),
    ("buttons.action.mute", "Mute", "静音"),
    ("buttons.action.volume_up", "Volume up", "音量增加"),
    ("buttons.action.volume_down", "Volume down", "音量降低"),
    ("buttons.action.browser", "Browser", "浏览器"),
    ("buttons.action.explorer", "File manager", "文件管理器"),
    ("buttons.action.fixed_cpi", "Fixed CPI {x}", "固定 CPI {x}"),
    ("buttons.action.fixed_cpi_xy", "Fixed CPI {x} × {y}", "固定 CPI {x} × {y}"),
    ("buttons.action.keyboard", "Key: {name}", "按键：{name}"),
    ("buttons.action.raw", "Unknown (preserved)", "未知动作（保留原值）"),
    ("buttons.action.disabled", "Disabled", "已禁用"),
    ("buttons.swap", "Swap left / right", "交换左键与右键"),
    ("buttons.swap_action", "Swap", "交换"),
    ("profiles.invalid", "Invalid configuration", "配置无效"),
    ("buttons.swap_desc", "Exchange the functions of the left and right buttons, for left-handed use.", "交换左键与右键的功能，适合左手使用。"),
    ("buttons.capture_apply", "Bind", "绑定"),
    ("buttons.fixed_cpi_x", "X axis CPI", "X 轴 CPI"),
    ("buttons.fixed_cpi_y", "Y axis CPI", "Y 轴 CPI"),
    ("buttons.fixed_cpi_split", "Separate X / Y", "分开设置 X / Y"),
    ("buttons.debounce_locked_hint", "Enable “Unlock custom MCF / SPDT” to adjust debounce times.", "请先开启“解锁自定义 MCF / SPDT”才能调整去抖时间。"),
    ("buttons.select_action", "Select an action", "选择功能"),
    // ----- profiles ------------------------------------------------------
    ("profiles.title", "Profiles", "配置方案"),
    ("profiles.desc", "The mouse stores a single configuration. OpenGear keeps multiple named profiles on this computer and writes the selected one to the mouse.", "鼠标内部只能保存一套配置；OpenGear 可在本机保存多套命名方案，并将选中的方案写入鼠标。"),
    ("profiles.new", "New profile", "新建方案"),
    ("profiles.new_from_current", "Duplicate current", "复制当前方案"),
    ("profiles.import_device", "Import from mouse", "从鼠标导入"),
    ("profiles.activate", "Apply", "应用"),
    ("profiles.active", "Active", "当前"),
    ("profiles.applied", "Applied", "已应用"),
    ("profiles.rename", "Rename", "重命名"),
    ("profiles.duplicate", "Duplicate", "复制"),
    ("profiles.delete", "Delete", "删除"),
    ("profiles.active_profile", "Current profile", "当前方案"),
    ("profiles.default_name", "Default", "默认方案"),
    ("profiles.new_name", "New profile", "新方案"),
    ("profiles.name_label", "Profile name", "方案名称"),
    ("profiles.name_placeholder", "Enter a profile name", "输入方案名称"),
    ("profiles.delete_confirm_title", "Delete profile?", "删除配置方案？"),
    ("profiles.delete_confirm_body", "Profile “{name}” will be deleted. This cannot be undone.", "将删除方案“{name}”，此操作不可撤销。"),
    ("profiles.delete_last_error", "At least one profile must be kept.", "至少需要保留一个配置方案。"),
    ("profiles.created", "Profile “{name}” created", "已创建方案“{name}”"),
    ("profiles.deleted", "Profile deleted", "已删除方案"),
    ("profiles.renamed", "Profile renamed", "方案已重命名"),
    ("profiles.applied_toast", "Profile “{name}” applied to the mouse", "已将方案“{name}”应用到鼠标"),
    ("profiles.saved", "Profile updated", "方案已更新"),
    ("profiles.empty", "No profiles yet", "还没有配置方案"),
    ("profiles.no_device", "Connect the mouse to apply a profile.", "连接鼠标后才能应用配置方案。"),
    ("profiles.stage_summary", "{cpi} CPI · {hz}", "{cpi} CPI · {hz}"),
    ("profiles.updated_at", "Updated {when}", "更新于 {when}"),
    // ----- firmware ------------------------------------------------------
    ("firmware.title", "Firmware update", "固件更新"),
    ("firmware.current", "Installed firmware", "当前固件"),
    ("firmware.check", "Check for updates", "检查更新"),
    ("firmware.reinstall", "Reinstall current firmware", "重新安装当前固件"),
    (
        "firmware.reinstall_hint",
        "Writes the official firmware again through the same verified update flow. Useful for recovery or testing.",
        "通过同样经过校验的更新流程重新写入官方固件，可用于恢复或测试。",
    ),
    ("firmware.reinstall_waiting", "Fetching the official firmware…", "正在获取官方固件…"),
    ("firmware.checking", "Checking for updates…", "正在检查更新…"),
    ("firmware.up_to_date", "Firmware is up to date", "固件已是最新版本"),
    ("firmware.available", "New firmware available: {version}", "发现新固件：{version}"),
    ("firmware.latest", "Latest version", "最新版本"),
    ("firmware.download", "Download and install", "下载并安装"),
    ("firmware.downloading", "Downloading firmware…", "正在下载固件…"),
    ("firmware.verifying_image", "Verifying firmware image…", "正在校验固件镜像…"),
    ("firmware.confirm_title", "Update mouse firmware?", "更新鼠标固件？"),
    ("firmware.confirm_body", "Do not disconnect the mouse or power off the computer during the update. Once flashing starts it cannot be cancelled.", "更新期间请勿拔下鼠标或关闭电脑。固件写入开始后无法取消。"),
    ("firmware.confirm_checkbox", "I understand the risk and want to update the firmware", "我已了解风险，并确认开始更新"),
    ("firmware.start", "Start update", "开始更新"),
    ("firmware.flash_title", "Updating firmware", "正在更新固件"),
    ("firmware.flash_do_not_close", "Do not close OpenGear or unplug the mouse while the update is running.", "更新期间请勿关闭 OpenGear 或拔下鼠标。"),
    ("firmware.progress", "{percent}%", "{percent}%"),
    ("firmware.done_title", "Firmware update complete", "固件更新完成"),
    ("firmware.done_body", "The mouse reconnected successfully and reports firmware {version}.", "鼠标已成功重新连接，当前固件版本：{version}。"),
    ("firmware.failed_title", "Firmware update failed", "固件更新失败"),
    ("firmware.failed_body", "Keep the mouse connected and follow the recovery instructions in docs/firmware-update.md. Error: {error}", "请保持鼠标连接，并参考 docs/firmware-update.md 中的恢复步骤。错误：{error}"),
    (
        "firmware.failed_recovery",
        "The update did not finish. The mouse may be waiting in bootloader (ISP) mode:\nkeep it connected, wait a few seconds, unplug and replug it once, then run the update again. If it still enumerates as 0x1977 after replugging, replug it once more and retry from the beginning. If failures persist, recover the mouse with the official Endgame Gear Firmware Updater on Windows. Do not leave the mouse sitting in bootloader mode.",
        "更新未完成。鼠标可能停留在 Bootloader（ISP）模式：\n请保持连接，等待几秒后拔下并重新插上鼠标，然后重新运行固件更新。若重新插拔后仍以 0x1977 枚举，请再次重新插拔并从开头重试。如持续失败，请在 Windows 上使用官方 Endgame Gear Firmware Updater 恢复鼠标。不要长期让鼠标停留在 Bootloader 模式。",
    ),
    (
        "firmware.failed_retry",
        "The update was aborted before any firmware data was written (or failed while the mouse was still in normal mode). The mouse should still be usable — check the connection and try again.",
        "更新在写入固件数据前已中止（或失败发生在鼠标仍处于正常工作模式时）。鼠标应仍可正常使用——请检查连接后重试。",
    ),
    ("firmware.retry", "Retry", "重试"),
    ("firmware.close", "Close", "关闭"),
    ("firmware.flash_target", "Updating firmware to V{version}", "正在更新固件到 V{version}"),
    ("firmware.phase.preparing", "Preparing…", "准备中…"),
    ("firmware.phase.entering_bootloader", "Entering bootloader…", "正在进入 Bootloader…"),
    ("firmware.phase.waiting_bootloader", "Waiting for bootloader…", "正在等待 Bootloader…"),
    ("firmware.phase.erasing", "Erasing flash…", "正在擦除闪存…"),
    ("firmware.phase.writing", "Writing firmware…", "正在写入固件…"),
    ("firmware.phase.verifying", "Verifying blocks…", "正在校验固件块…"),
    ("firmware.phase.final_checksum", "Verifying image checksum…", "正在校验完整镜像…"),
    ("firmware.phase.committing", "Committing firmware…", "正在提交固件…"),
    ("firmware.phase.waiting_device", "Waiting for the mouse…", "正在等待鼠标重新连接…"),
    ("firmware.phase.verifying_firmware", "Checking new firmware version…", "正在校验新固件版本…"),
    ("firmware.phase.factory_reset", "Initialising configuration…", "正在初始化配置…"),
    ("firmware.phase.done", "Done", "完成"),
    ("firmware.phase.failed", "Failed", "失败"),
    (
        "firmware.block_progress",
        "Block {block} / {total} ({percent}%)",
        "第 {block} / {total} 块（{percent}%）",
    ),
    ("firmware.disabled", "Firmware updates are disabled in this build", "此构建未启用固件更新功能"),
    ("firmware.build_hint", "Build with `--features firmware-updater` to enable this page.", "使用 `--features firmware-updater` 构建以启用此页面。"),
    ("firmware.check_failed", "Update check failed: {error}", "检查更新失败：{error}"),
    ("firmware.page_hint", "Firmware updates only start after you explicitly confirm. The firmware image is extracted from the official Endgame Gear updater and verified before flashing.", "只有在您明确确认后才会开始固件更新。固件镜像从 Endgame Gear 官方更新工具中提取，并在写入前完成校验。"),
    ("firmware.safety", "Firmware updates are risky. Only use the official download source.", "固件更新有风险，请仅使用官方下载源。"),
    ("firmware.offline", "Could not reach the update server", "无法连接更新服务器"),
    ("firmware.unknown_version", "Unknown", "未知"),
    ("firmware.source", "Source", "固件来源"),
    ("firmware.source_official", "Official Endgame Gear updater", "Endgame Gear 官方更新工具"),
    ("firmware.enter_bootloader_warning", "The mouse will temporarily disconnect and re-appear in bootloader mode.", "鼠标将暂时断开，并以 Bootloader 模式重新出现。"),
    // ----- settings ------------------------------------------------------
    ("settings.title", "Settings", "设置"),
    ("settings.appearance", "Appearance", "外观"),
    ("settings.theme", "Theme", "主题"),
    ("settings.theme_desc", "Follow the system theme, or force light / dark.", "跟随系统主题，或强制使用浅色 / 深色。"),
    ("settings.theme.system", "Follow system", "跟随系统"),
    ("settings.theme.light", "Light", "浅色"),
    ("settings.theme.dark", "Dark", "深色"),
    ("settings.language", "Language", "语言"),
    ("settings.language_desc", "Interface language. The window is rebuilt immediately.", "界面语言，更改后将立即重建窗口。"),
    ("settings.language.system", "Follow system", "跟随系统"),
    ("settings.language.en", "English", "English"),
    ("settings.language.zh", "简体中文", "简体中文"),
    ("settings.behavior", "Behaviour", "行为"),
    ("settings.apply_on_switch", "Apply profile immediately on switch", "切换方案时立即写入鼠标"),
    ("settings.apply_on_switch_desc", "Write the selected profile to the mouse as soon as it is chosen, for one-click switching.", "选择配置方案后立即写入鼠标，实现一键切换。"),
    ("settings.poll_interval", "Device scan interval", "设备检测间隔"),
    ("settings.poll_interval_desc", "How often OpenGear looks for the mouse, in milliseconds.", "检测鼠标连接状态的间隔（毫秒）。"),
    ("settings.device", "Device &amp; diagnostics", "设备与诊断"),
    ("settings.udev_rule", "Access rule", "权限规则"),
    ("settings.udev_hint", "If the mouse cannot be accessed, install the bundled udev rule:", "如果无法访问鼠标，请安装随附的 udev 规则："),
    ("settings.copy_command", "Copy command", "复制命令"),
    ("settings.copied", "Copied to clipboard", "已复制到剪贴板"),
    ("settings.open_config_dir", "Open config folder", "打开配置目录"),
    ("settings.saved", "Settings saved", "设置已保存"),
    ("settings.su_section", "Software update", "软件更新"),
    (
        "settings.su_desc",
        "Check GitHub Releases for a newer OpenGear build. Downloads are verified with SHA-256 before installation; only the official release repository is contacted.",
        "从 GitHub Releases 检查 OpenGear 新版本。下载内容在安装前会校验 SHA-256，并且只访问官方发布仓库。",
    ),
    ("settings.su_current", "Installed version", "当前版本"),
    ("settings.su_status", "Status", "状态"),
    ("settings.su_prompt", "Check for a newer version when you want one.", "需要时手动检查新版本。"),
    ("settings.su_check", "Check for updates", "检查更新"),
    ("settings.su_checking", "Checking GitHub…", "正在检查 GitHub…"),
    ("settings.su_up_to_date", "You are running the newest published version.", "当前已是最新发布版本。"),
    (
        "settings.su_no_release",
        "The GitHub repository has no published release yet.",
        "GitHub 仓库中还没有已发布的版本。",
    ),
    ("settings.su_available", "Version {version} is available.", "发现新版本 {version}。"),
    ("settings.su_check_failed", "Update check failed: {error}", "检查更新失败：{error}"),
    ("settings.su_download", "Download & install", "下载并安装"),
    (
        "settings.su_downloading",
        "Downloading, verifying and installing the update…",
        "正在下载、校验并安装更新…",
    ),
    (
        "settings.su_progress",
        "{done} KiB of {total} KiB",
        "{done} KiB / {total} KiB",
    ),
    ("settings.su_notes", "Release notes", "更新说明"),
    ("settings.su_published", "Published {date}", "发布于 {date}"),
    (
        "settings.su_installed",
        "Version {version} was installed. Restart OpenGear to use it.",
        "版本 {version} 已安装，重启 OpenGear 后生效。",
    ),
    (
        "settings.su_manual_saved",
        "The verified update was saved. Install it with the command below.",
        "已验证的更新已保存，请使用下面的命令安装。",
    ),
    ("settings.su_manual_cmd", "Install command", "安装命令"),
    ("settings.su_restart", "Restart now", "立即重启"),
    ("settings.su_install_failed", "Update installation failed: {error}", "安装更新失败：{error}"),
    ("settings.su_restart_failed", "Could not restart OpenGear: {error}", "无法重启 OpenGear：{error}"),
    ("settings.su_failed", "Update error: {error}", "更新错误：{error}"),
    ("settings.su_repo", "Release repository", "发布仓库"),
    ("settings.su_copy_cmd", "Copy install command", "复制安装命令"),
    ("settings.su_size", "Download size: {size} KiB", "下载大小：{size} KiB"),
    ("settings.su_open_release", "Open release page", "打开发布页面"),
    ("settings.about_section", "About", "关于"),
    ("settings.about_open", "About OpenGear", "关于 OpenGear"),
    ("settings.simulation", "Simulation mode", "模拟模式"),
    ("settings.simulation_desc", "Simulation mode is active — no real hardware is accessed.", "当前处于模拟模式 — 不会访问真实硬件。"),
    ("settings.config_dir", "Configuration folder", "配置目录"),
    ("settings.version", "Version", "版本"),
    ("settings.license", "License", "许可证"),
    ("settings.udev_install", "Install command", "安装命令"),
    (
        "settings.udev_hint_long",
        "Run the command below in a terminal (as administrator) to grant your user access to the mouse configuration interface.",
        "在终端中以管理员权限执行以下命令，授予当前用户访问鼠标配置接口的权限。",
    ),
    ("settings.open", "Open", "打开"),
    ("settings.copy", "Copy", "复制"),
    // ----- about ---------------------------------------------------------
    ("about.comments", "Open-source Linux configurator for the Endgame Gear OP1 8k v2 gaming mouse.", "开源的 Endgame Gear OP1 8k v2 Linux 配置工具。"),
    ("about.developer", "Developed by the OpenGear contributors", "由 OpenGear 贡献者开发"),
    ("about.license", "Released under the MIT license", "以 MIT 许可证发布"),
    ("about.credit", "Protocol reverse engineering and hardware research: EndGameGear 逆向工程项目。", "协议逆向与硬件研究来自 EndGameGear 逆向工程项目。"),
    ("about.close", "Close", "关闭"),
    // ----- common --------------------------------------------------------
    ("common.cancel", "Cancel", "取消"),
    ("common.save", "Save", "保存"),
    ("common.ok", "OK", "确定"),
    ("common.close", "Close", "关闭"),
    ("common.delete", "Delete", "删除"),
    ("common.rename", "Rename", "重命名"),
    ("common.duplicate", "Duplicate", "复制"),
    ("common.unknown", "Unknown", "未知"),
    ("common.loading", "Loading…", "正在读取…"),
    ("common.yes", "Yes", "是"),
    ("common.no", "No", "否"),
    ("common.never", "Never", "从未"),
    ("common.error", "Error", "错误"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_is_unique_and_non_empty() {
        let mut seen = std::collections::HashSet::new();
        for (key, en, zh) in STRINGS {
            assert!(seen.insert(*key), "duplicate i18n key {key}");
            assert!(!en.is_empty(), "empty english string for {key}");
            assert!(!zh.is_empty(), "empty chinese string for {key}");
        }
    }

    #[test]
    fn lookup_switches_language() {
        set_language(Lang::English);
        assert_eq!(t("nav.overview"), "Overview");
        set_language(Lang::Chinese);
        assert_eq!(t("nav.overview"), "概览");
        set_language(Lang::English);
    }

    /// Every literal translation key used in the source tree must exist in the
    /// table. This catches missing labels (including new UI code) in CI.
    #[test]
    fn all_literal_translation_keys_exist() {
        let source_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut missing: Vec<(String, String)> = Vec::new();
        visit_rust_files(&source_root, &mut |path, text| {
            if path.ends_with("i18n.rs") {
                return;
            }
            for marker in ["t(\"", "tf(\"", "i18n::t(\"", "i18n::tf(\""] {
                let mut start = 0usize;
                while let Some(relative) = text[start..].find(marker) {
                    let absolute = start + relative;
                    // Skip identifiers that merely end in `t(` (`.expect(`, `format!(` …).
                    let previous = text[..absolute].chars().next_back();
                    let is_call = match previous {
                        Some(character) => {
                            !character.is_alphanumeric() && character != '_' && character != '.'
                        }
                        None => true,
                    };
                    let key_start = absolute + marker.len();
                    if is_call {
                        if let Some(end) = text[key_start..].find('"') {
                            let key = &text[key_start..key_start + end];
                            if !key.is_empty() && !key.contains('{') && lookup(key).is_none() {
                                missing.push((path.clone(), key.to_string()));
                            }
                        }
                    }
                    start = absolute + marker.len();
                }
            }
        });
        missing.sort();
        missing.dedup();
        assert!(
            missing.is_empty(),
            "translation keys used in source but missing from the catalog: {missing:?}"
        );
    }

    fn visit_rust_files(dir: &std::path::Path, visit: &mut impl FnMut(String, String)) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                visit_rust_files(&path, visit);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    visit(path.display().to_string(), text);
                }
            }
        }
    }

    #[test]
    fn placeholder_formatting() {
        set_language(Lang::Chinese);
        assert_eq!(tf("perf.degrees", &[("n", "12")]), "12°");
        assert_eq!(
            tf("device.hw_event_polling", &[("hz", "4000")]),
            "硬件已切换轮询率到 4000 Hz"
        );
        set_language(Lang::English);
    }
}
