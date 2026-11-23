# AuraShell Phase 0 — Windows 11 x64 实体机 Go/No-Go 验证手册

从 GitHub Actions (`Build Windows 11 Phase 0 Spikes`) 下载 `aurashell-phase0-win11-x64.zip` 并解压到 Windows 11 x64 实体机（建议解压至纯 ASCII 路径，如 `C:\AuraShell-Test\`）。

> **安全提示**：如任何时候原生任务栏未自动恢复，直接双击运行同目录下的 **`aurashell-recover.exe`**，或在任务管理器重启 **`explorer.exe`** 即可 100% 恢复原生桌面（本套件不写入持久化注册表）。

---

## 一、 Spike 2（最高视觉风险，优先验证）：Dock 背景模糊 + 放大 + 点击穿透

在 Windows Terminal 中进入解压目录，依次对比 **路线 A** 与 **路线 B**：

### 1. 路线 A（推荐：`Windows.UI.Composition` 单窗口 HostBackdrop + 合成器胶囊裁剪）
```powershell
.\spike-02-dock.exe --route a
```
**验收项（逐项记录 Go / No-Go）**：
- [ ] 屏幕底部是否出现真实背景模糊的圆角胶囊，且点击其他窗口使 Dock 失焦时**不会退化成纯色**？
- [ ] 鼠标划过 7 个色块图标时，图标呈抛物线放大、胶囊宽度平滑撑开，且背景模糊**无 resize 滞后/边缘溢出/黑边**？
- [ ] 将浏览器或终端窗口移到 Dock 正上方后，点击透明区域（胶囊左右和上方空白处）是否 **100% 点击穿透**到下层窗口？
- [ ] 记录控制台每 3 秒打印的刷新频率（`cadence`）、`WorkingSet` 和 `PrivateCommit` 基线。

### 2. 系统“关闭透明效果”降级验证
```powershell
.\spike-02-dock.exe --route a --force-solid-fallback
```
- [ ] 是否平滑呈现高对比度纯色圆角胶囊，无闪烁或透明异常？

### 3. 路线 B（对照组：DWM Acrylic + `WM_NCACTIVATE(TRUE)` + HWND Resize）
```powershell
.\spike-02-dock.exe --route b
```
- [ ] 悬停拉伸时对比路线 A，观察是否存在 DWM 背景滞后/边缘闪烁，确认最终选型（预期路线 A 胜出）。

---

## 二、 Spike 1：任务栏隐藏 + `SPI_SETWORKAREA` 抗覆盖 + 托盘代理 + 多屏 AppBar + Watchdog

### 1. 正常通过独立 Watchdog 启动（验证进程树隔离 + 心跳 + 工作区）
```powershell
.\aurashell-watchdog.exe --launch .\spike-01-shell.exe
```
**验收项**：
- [ ] 控制台是否准确打印所有显示器（含混合 DPI，如 100% + 150%）的物理坐标与 AppBar 分配区域？
- [ ] 将普通窗口最大化，顶部是否精准避让 32dp 菜单栏，底部是否已完整释放原生任务栏占位？
- [ ] 观察 1 分钟内切换窗口/锁屏/插拔副屏，`SPI_SETWORKAREA` 是否稳定防覆盖且**无死循环闪烁**（观察 `workarea_reapplies` 计数）？
- [ ] 托盘代理测试：打开/退出 Discord、Steam、微信或切换输入法，观察日志是否打印 `TrayProxy: NIM_ADD / NIM_DELETE`；点一下顶部菜单栏并按 **`O`** 键验证原生托盘溢出区兜底是否可用。
- [ ] **Explorer 重启测试**：在任务管理器手动重启 `Windows 资源管理器`，观察日志是否收到 `TaskbarCreated` 并自动重新隐藏任务栏、刷新托盘句柄？

### 2. 强杀崩溃自愈测试
- 在任务管理器直接“结束任务”杀掉 `spike-01-shell.exe`。
- [ ] `aurashell-watchdog.exe` 是否在 **`< 500ms`** 内自动恢复原生任务栏与工作区？

### 3. 主线程假死（Deadlock）心跳自愈测试
```powershell
.\aurashell-watchdog.exe --launch .\spike-01-shell.exe --args "--simulate-freeze-after-secs 6"
```
- [ ] 6 秒后 `spike-01-shell.exe` 刻意死锁，Watchdog 是否在 ~3 秒心跳超时后强杀僵死进程并在 `< 500ms` 内恢复原生任务栏与工作区？

---

## 三、 Spike 3：`winvd` 跨进程虚拟桌面与 State Journal 回滚（Win11 24H2 / 25H2）

### 1. 检测当前 Windows 11 Build 的私有 COM 兼容性
```powershell
.\spike-03-spaces.exe list
```
- [ ] 是否成功列出所有虚拟桌面及当前前台窗口？（若报 COM 失败，请记录 `winver` 完整 Build 号，例如 `26100.xxxx`。）

### 2. 跨进程全屏独立桌面完整闭环
```powershell
.\spike-03-spaces.exe demo --wait-secs 5
```
在 5 秒倒计时内点击任意第三方应用（如记事本、VS Code、Edge、资源管理器）：
- [ ] 是否成功新建虚拟桌面 -> 移动该第三方窗口 -> 切换至新桌面 -> 最大化展示（且**未破坏其标题栏/边框**）？
- [ ] 切回控制台按 `Enter` 后，窗口是否恢复并移回原桌面、临时桌面是否干净销毁？

### 3. 崩溃残留回滚（State Journal Replay）验证
```powershell
.\spike-03-spaces.exe demo --wait-secs 5 --simulate-crash-before-cleanup
# 模拟崩溃退出后，执行 COM 状态日志回放：
.\spike-03-spaces.exe recover-journal
```
- [ ] `recover-journal` 是否自动把孤立窗口移回 Desktop 0、取消所有 `PinWindow` 并清理残留虚拟桌面？

---

## 四、 请将以下实测结果反馈给下一阶段
1. 你的 Windows 11 Build 版本号（运行 `winver` 查看，如 `24H2 26100.xxxx`）与显示器数量/缩放比。
2. Spike 2：路线 A vs 路线 B 的视觉与点击穿透结论、控制台打印的 `WorkingSet` / `PrivateCommit`。
3. Spike 1：`SPI_SETWORKAREA` 是否稳定抗住 Explorer 覆盖？托盘代理 4 时序与 Watchdog 恢复耗时（ms）。
4. Spike 3：`winvd` 是否一次跑通，以及是否存在任何报错日志。
