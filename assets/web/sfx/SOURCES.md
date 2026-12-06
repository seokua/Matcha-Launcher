# 界面音效与主页音乐

常规采样存放在 `ui/`，声音面板的原创「软木轻敲」采样在 `sound-menu/on.wav`、`sound-menu/off.wav`。文件清单和音量、速率在 `src/lib/sound/manifest.ts`；缺失或无法解码时使用 `sfx.svelte.ts` 的合成音。

展开、收起、游戏启动、下载和完成提示直接合成，不保存额外采样。游戏启动音在用户确认启动后播放。

主页音乐是用户提供的《如果你的脑子停下来，就听这首音乐，停下思绪，彻底放松…》前 16 分钟，使用 FFmpeg 转为 96 kbps Opus（受限 VBR），保存在 `assets/runtime/music/home-relax.ogg`，由桌面资源清单单独分发。保留完整时长和双声道。

## 替换采样

可以覆盖同名文件，或下载 Kenney 的 CC0 素材后导入。压缩包先解压，再在仓库根目录运行：

```powershell
bun run sfx:import -- "C:\Users\你\Downloads"
```

导入器保留实际格式；播放支持 WAV、OGG、MP3 和 FLAC。更新采样后重新构建桌面版，并记录新增资源的来源与许可。

| 使用位置 | 当前文件 | Kenney 可选素材 |
|---|---|---|
| 悬停 | `ui/hover.wav` | Interface Sounds `tick_001` |
| 点击 | `ui/click.wav` | UI Audio `click3` |
| 切页 | `ui/tab.wav` | UI Audio `switch7` |
| 开启 | `ui/toggle-on.wav` | Interface Sounds `toggle_001` |
| 关闭 | `ui/toggle-off.wav` | Interface Sounds `toggle_002` |
| 错误 | `ui/error.wav` | Interface Sounds `error_006` |

来源：[Kenney UI Audio](https://kenney.nl/assets/ui-audio)、[Kenney Interface Sounds](https://kenney.nl/assets/interface-sounds)，均为 CC0。
